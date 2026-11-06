//! Native channels and notifications, with capability ownership retained on failed sends.
use crate::{
    events::Signals,
    object::{Cap, Entry, Object},
    sched::{WaitError, Waiter},
};
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, event, rights};
use dross_rt::{Handle, sys};
pub struct Notification {
    cap: Arc<Cap>,
    pub signals: Arc<Signals>,
}
impl Notification {
    pub fn new() -> Result<Self, Error> {
        let cap = Cap::adopt(sys::notify_create()?)?;
        let signals = Signals::native(Arc::downgrade(&cap));
        Ok(Self { cap, signals })
    }
    pub fn from_cap(cap: Arc<Cap>) -> Arc<Self> {
        let signals = Signals::native(Arc::downgrade(&cap));
        Arc::new(Self { cap, signals })
    }
    pub fn cap(&self) -> Arc<Cap> {
        self.cap.clone()
    }
    pub fn handle(&self) -> Result<Handle, Error> {
        self.cap.handle()
    }
    pub fn signal(&self, bits: u64) {
        if let Ok(h) = self.handle() {
            let _ = sys::notify_signal(h, bits);
        }
        self.signals.refresh();
    }
    pub fn wait(&self, deadline: u64) -> Result<u64, WaitError> {
        let h = self.handle().map_err(|_| WaitError::Killed)?;
        let _sleeping = crate::sched::sleeping();
        let r = sys::notify_wait(h, deadline).map_err(|e| {
            if e == Error::TimedOut {
                WaitError::TimedOut
            } else {
                WaitError::Killed
            }
        });
        self.signals.refresh();
        r
    }
    pub fn poll(&self, waiter: &Arc<dyn Waiter>) -> u16 {
        self.signals.poll(
            waiter,
            |bits| if bits & event::PENDING != 0 { 1 } else { 0 },
        )
    }
    pub fn unpoll(&self, waiter: &Arc<dyn Waiter>) {
        self.signals.unregister(waiter)
    }
}
pub struct Message {
    pub bytes: Vec<u8>,
    pub handles: Vec<Entry>,
}
impl Message {
    pub fn new(bytes: Vec<u8>, handles: Vec<Entry>) -> Self {
        Self { bytes, handles }
    }
}
#[derive(Debug)]
pub enum ReadError {
    Wait(WaitError),
    PeerClosed,
    TooSmall(usize, usize),
}
pub struct ChannelEnd {
    cap: Arc<Cap>,
    signals: Arc<Signals>,
}
impl ChannelEnd {
    pub fn from_cap(cap: Arc<Cap>) -> Arc<Self> {
        let signals = Signals::native(Arc::downgrade(&cap));
        Arc::new(Self { cap, signals })
    }
    pub fn adopt(handle: Handle) -> Result<Arc<Self>, Error> {
        Ok(Self::from_cap(Cap::adopt(handle)?))
    }
    pub fn cap(&self) -> Arc<Cap> {
        self.cap.clone()
    }
    pub fn handle(&self) -> Result<Handle, Error> {
        self.cap.handle()
    }
    pub fn signals(&self) -> Arc<Signals> {
        self.signals.clone()
    }
    pub fn try_pair() -> Result<(Arc<Self>, Arc<Self>), Error> {
        let (a, b) = sys::channel_create()?;
        let left = match Self::adopt(a) {
            Ok(v) => v,
            Err(e) => {
                let _ = sys::close(b);
                return Err(e);
            }
        };
        Ok((left, Self::adopt(b)?))
    }
    pub fn pair() -> (Arc<Self>, Arc<Self>) {
        Self::try_pair().expect("native channel pair")
    }
    pub fn readiness(&self) -> u16 {
        let bits = self
            .handle()
            .and_then(Cap::query)
            .map_or(event::PEER_CLOSED, |i| i.aux0);
        let closed = bits & event::PEER_CLOSED != 0;
        (if bits & event::READABLE != 0 || closed {
            1
        } else {
            0
        }) | (if bits & event::WRITABLE != 0 { 4 } else { 0 })
            | (if closed { 16 } else { 0 })
    }
    pub fn bind(&self, n: Arc<Notification>, bits: u64) {
        if let (Ok(h), Ok(n)) = (self.handle(), n.handle()) {
            let _ = sys::channel_bind(h, n, bits);
        }
    }
    pub fn signal_peer(&self, mask: u64, bits: u64) -> Result<(), Error> {
        sys::channel_signal_peer(self.handle()?, mask, bits)
    }
    pub fn write(&self, message: Message) -> Result<(), (Error, Message)> {
        let mut prepared: Vec<(Arc<Cap>, Handle, bool)> = Vec::new();
        let rollback = |prepared: &mut Vec<(Arc<Cap>, Handle, bool)>| {
            for (cap, h, duplicated) in prepared.drain(..) {
                if duplicated {
                    let _ = sys::close(h);
                } else {
                    cap.restore(h)
                }
            }
        };
        for entry in &message.handles {
            let cap = entry.object.cap();
            let duplicated = cap.info.rights & rights::DUPLICATE != 0;
            if !duplicated && !entry.object.unique() {
                rollback(&mut prepared);
                return Err((Error::AccessDenied, message));
            }
            match cap.take(entry.rights) {
                Ok(h) => prepared.push((cap, h, duplicated)),
                Err(error) => {
                    rollback(&mut prepared);
                    return Err((error, message));
                }
            }
        }
        let raw = prepared.iter().map(|p| p.1).collect::<Vec<_>>();
        let result = self
            .handle()
            .and_then(|h| sys::channel_write(h, &message.bytes, &raw));
        if let Err(error) = result {
            rollback(&mut prepared);
            return Err((error, message));
        }
        self.signals.refresh();
        Ok(())
    }
    pub fn read(
        &self,
        max_bytes: usize,
        max_handles: usize,
        deadline: u64,
    ) -> Result<Message, ReadError> {
        self.read_inner(max_bytes, max_handles, deadline, true, true)
    }
    pub fn read_transaction(
        &self,
        max_bytes: usize,
        max_handles: usize,
        deadline: u64,
    ) -> Result<Message, ReadError> {
        self.read_inner(max_bytes, max_handles, deadline, false, true)
    }
    pub fn read_reply(
        &self,
        max_bytes: usize,
        max_handles: usize,
        deadline: u64,
    ) -> Result<Message, ReadError> {
        self.read_inner(max_bytes, max_handles, deadline, false, false)
    }
    fn read_inner(
        &self,
        max_bytes: usize,
        max_handles: usize,
        deadline: u64,
        interruptible: bool,
        killable: bool,
    ) -> Result<Message, ReadError> {
        let h = self.handle().map_err(|_| ReadError::PeerClosed)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(max_bytes)
            .map_err(|_| ReadError::Wait(WaitError::Killed))?;
        bytes.resize(max_bytes, 0);
        let mut handles = alloc::vec![Handle(0);max_handles];
        loop {
            let guest = crate::sched::try_current();
            if guest.as_ref().is_some_and(|t| {
                (killable && t.killed())
                    || (interruptible
                        && t.process
                            .as_ref()
                            .is_some_and(|p| crate::linux::unix::interrupted(p)))
            }) {
                return Err(ReadError::Wait(WaitError::Killed));
            }
            let slice = if guest.is_some() {
                deadline.min(crate::time::now_ns().saturating_add(1_000_000))
            } else {
                deadline
            };
            let result = {
                let _sleeping = crate::sched::sleeping();
                sys::channel_read(h, &mut bytes, &mut handles, slice)
            };
            match result {
                Ok((n, nh)) => {
                    bytes.truncate(n);
                    let mut entries = Vec::new();
                    let mut raw = handles[..nh].iter().copied();
                    while let Some(handle) = raw.next() {
                        match Object::adopt(handle) {
                            Ok(object) => entries.push(Entry::new(object)),
                            Err(_) => {
                                for handle in raw {
                                    let _ = sys::close(handle);
                                }
                                return Err(ReadError::Wait(WaitError::Killed));
                            }
                        }
                    }
                    self.signals.refresh();
                    return Ok(Message::new(bytes, entries));
                }
                Err(Error::TimedOut) if crate::time::now_ns() < deadline => continue,
                Err(Error::TimedOut) => return Err(ReadError::Wait(WaitError::TimedOut)),
                Err(Error::PeerClosed) => return Err(ReadError::PeerClosed),
                Err(Error::BufferTooSmall) => {
                    return Err(ReadError::TooSmall(max_bytes + 1, max_handles + 1));
                }
                Err(_) => return Err(ReadError::Wait(WaitError::Killed)),
            }
        }
    }
}
static COLLECTION: AtomicBool = AtomicBool::new(false);
pub fn request_collection() {
    COLLECTION.store(true, Ordering::Release);
}
pub fn collect_cycles() -> usize {
    crate::mem::system_handle()
        .and_then(|h| sys::channel_collect(h).ok())
        .unwrap_or(0) as usize
}
pub fn reap_deferred() {
    if COLLECTION.swap(false, Ordering::AcqRel) {
        collect_cycles();
    }
}
