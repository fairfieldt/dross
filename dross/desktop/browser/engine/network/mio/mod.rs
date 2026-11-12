//! Dross selector: capability subscriptions, bounded kernel queues and private
//! channel wakers. Socket registrations are rearmed after WouldBlock, rather
//! than repeatedly reporting a permanently writable level.
use crate::{Interest, Registry, Token};
use dross_rt::{
    Error, Handle,
    abi::{self, event as signals},
    owned::{Channel, EventQueue},
    sys,
};
use std::os::dross::net::SocketExt;
use std::{
    collections::BTreeMap,
    fmt, io,
    sync::atomic::{AtomicUsize, Ordering},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};

pub type Event = abi::event::Event;
pub type Events = Vec<Event>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}
fn error(error: Error) -> io::Error {
    use io::ErrorKind::*;
    match error {
        Error::ShouldWait => WouldBlock,
        Error::TimedOut => TimedOut,
        Error::AccessDenied => PermissionDenied,
        Error::InvalidArgs => InvalidInput,
        Error::NotSupported => Unsupported,
        Error::NotFound => NotFound,
        Error::NoMemory | Error::NoResources => OutOfMemory,
        Error::PeerClosed => BrokenPipe,
        _ => Other,
    }
    .into()
}
fn deadline(timeout: Option<Duration>) -> u64 {
    timeout.map_or(u64::MAX, |duration| {
        sys::clock()
            .saturating_add(duration.as_nanos().min(u64::MAX as u128 - 1) as u64)
            .min(u64::MAX - 1)
    })
}
struct Shared {
    queue: EventQueue,
    id: usize,
    wakers: Mutex<BTreeMap<u64, Weak<Wake>>>,
}
impl Shared {
    fn raw(&self) -> Handle {
        self.queue.as_handle().as_raw()
    }
}
static NEXT_SELECTOR: AtomicUsize = AtomicUsize::new(1);
pub struct Selector {
    shared: Arc<Shared>,
}
impl fmt::Debug for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Selector")
            .field("id", &self.shared.id)
            .finish()
    }
}
impl Selector {
    pub fn new() -> io::Result<Self> {
        let queue = EventQueue::create(abi::EVENT_LIMIT).map_err(error)?;
        let id = NEXT_SELECTOR
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        Ok(Self {
            shared: Arc::new(Shared {
                queue,
                id,
                wakers: Mutex::new(BTreeMap::new()),
            }),
        })
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            shared: self.shared.clone(),
        })
    }
    pub fn select(&self, events: &mut Events, timeout: Option<Duration>) -> io::Result<()> {
        events.clear();
        let capacity = events.capacity().min(abi::EVENT_BATCH_LIMIT);
        if capacity == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let end = deadline(timeout);
        let mut batch = [Event::default(); abi::EVENT_BATCH_LIMIT];
        loop {
            let count = match sys::event_wait(self.shared.raw(), &[], &mut batch[..capacity], end) {
                Ok(count) => count,
                Err(Error::TimedOut) => return Ok(()),
                Err(failure) => return Err(error(failure)),
            };
            for event in &batch[..count] {
                if event.observed & signals::CANCELLED != 0 {
                    continue;
                }
                let wake = lock(&self.shared.wakers)
                    .get(&event.subscription)
                    .and_then(Weak::upgrade);
                if let Some(wake) = wake {
                    // Bound work even if another thread continuously wakes us.
                    // A full sender queue is already a pending wake.
                    for _ in 0..abi::CHANNEL_DEPTH {
                        match sys::channel_read(
                            wake.receiver.as_handle().as_raw(),
                            &mut [],
                            &mut [],
                            0,
                        ) {
                            Ok(_) => {}
                            Err(Error::ShouldWait | Error::TimedOut) => break,
                            Err(failure) => return Err(error(failure)),
                        }
                    }
                    match sys::subscription_rearm(self.shared.raw(), event.subscription) {
                        Ok(()) | Err(Error::Busy) => {}
                        Err(failure) => return Err(error(failure)),
                    }
                }
                events.push(*event);
            }
            if !events.is_empty() || end <= sys::clock() {
                return Ok(());
            }
        }
    }
}

struct Registration {
    shared: Arc<Shared>,
    read: Option<u64>,
    write: Option<u64>,
    token: Token,
    interests: Interest,
}
impl Registration {
    fn new<T: SocketExt>(
        selector: &Selector,
        source: &T,
        token: Token,
        interests: Interest,
    ) -> io::Result<Self> {
        if interests.is_aio() || interests.is_lio() || interests.is_priority() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let mut registration = Self {
            shared: selector.shared.clone(),
            read: None,
            write: None,
            token,
            interests,
        };
        let terminal = signals::SOCKET_ERROR | signals::SOCKET_HANGUP | signals::PEER_CLOSED;
        if interests.is_readable() {
            registration.read = Some(source.subscribe_readiness(
                registration.shared.raw().0,
                signals::SOCKET_READABLE | terminal,
                token.0 as u64,
            )?);
        }
        if interests.is_writable() {
            registration.write = Some(source.subscribe_readiness(
                registration.shared.raw().0,
                signals::SOCKET_WRITABLE | terminal,
                token.0 as u64,
            )?);
        }
        Ok(registration)
    }
    fn rearm(&self) -> io::Result<()> {
        for id in [self.read, self.write].into_iter().flatten() {
            match sys::subscription_rearm(self.shared.raw(), id) {
                Ok(()) | Err(Error::Busy) => {} // already armed or queued
                Err(failure) => return Err(error(failure)),
            }
        }
        Ok(())
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        for id in [self.read, self.write].into_iter().flatten() {
            let _ = sys::subscription_cancel(self.shared.raw(), id);
        }
    }
}
pub struct IoSourceState {
    registration: Mutex<Option<Registration>>,
}
impl IoSourceState {
    pub fn new() -> Self {
        Self {
            registration: Mutex::new(None),
        }
    }
    pub fn do_io<T, F, R>(&self, operation: F, source: &T) -> io::Result<R>
    where
        F: FnOnce(&T) -> io::Result<R>,
    {
        let result = operation(source);
        if result
            .as_ref()
            .is_err_and(|failure| failure.kind() == io::ErrorKind::WouldBlock)
        {
            if let Some(registration) = lock(&self.registration).as_ref() {
                registration.rearm()?;
            }
        }
        result
    }
    pub fn register<T: SocketExt>(
        &mut self,
        registry: &Registry,
        token: Token,
        interests: Interest,
        source: &T,
    ) -> io::Result<()> {
        let mut slot = lock(&self.registration);
        if slot.is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        *slot = Some(Registration::new(
            registry.selector(),
            source,
            token,
            interests,
        )?);
        Ok(())
    }
    pub fn reregister<T: SocketExt>(
        &mut self,
        registry: &Registry,
        token: Token,
        interests: Interest,
        source: &T,
    ) -> io::Result<()> {
        let mut slot = lock(&self.registration);
        let current = slot.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if !Arc::ptr_eq(&current.shared, &registry.selector().shared) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if current.token == token && current.interests == interests {
            return current.rearm();
        }
        // Construct first. On allocation/authority failure, Drop cancels the
        // partial replacement and the old registration remains unchanged.
        let replacement = Registration::new(registry.selector(), source, token, interests)?;
        *slot = Some(replacement);
        Ok(())
    }
    pub fn deregister(&mut self, registry: &Registry) -> io::Result<()> {
        let mut slot = lock(&self.registration);
        let current = slot.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if !Arc::ptr_eq(&current.shared, &registry.selector().shared) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        slot.take();
        Ok(())
    }
}

struct Wake {
    sender: Channel,
    receiver: Channel,
    shared: Arc<Shared>,
    subscription: u64,
}
impl Drop for Wake {
    fn drop(&mut self) {
        let _ = sys::subscription_cancel(self.shared.raw(), self.subscription);
        lock(&self.shared.wakers).remove(&self.subscription);
    }
}
pub struct Waker {
    wake: Arc<Wake>,
}
impl fmt::Debug for Waker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Waker")
            .field("subscription", &self.wake.subscription)
            .finish()
    }
}
impl Waker {
    pub fn new(selector: &Selector, token: Token) -> io::Result<Self> {
        let (sender, receiver) = Channel::pair().map_err(error)?;
        let subscription = sys::object_subscribe(
            selector.shared.raw(),
            receiver.as_handle().as_raw(),
            signals::READABLE | signals::PEER_CLOSED,
            token.0 as u64,
        )
        .map_err(error)?;
        let wake = Arc::new(Wake {
            sender,
            receiver,
            shared: selector.shared.clone(),
            subscription,
        });
        lock(&selector.shared.wakers).insert(subscription, Arc::downgrade(&wake));
        Ok(Self { wake })
    }
    pub fn wake(&self) -> io::Result<()> {
        match sys::channel_write(self.wake.sender.as_handle().as_raw(), &[], &[]) {
            Ok(()) | Err(Error::ShouldWait) => Ok(()),
            Err(failure) => Err(error(failure)),
        }
    }
}

pub mod event {
    use super::{Event, Token, fmt, signals};
    pub fn token(event: &Event) -> Token {
        Token(event.key as usize)
    }
    pub fn is_readable(event: &Event) -> bool {
        event.observed & (signals::SOCKET_READABLE | signals::READABLE) != 0
    }
    pub fn is_writable(event: &Event) -> bool {
        event.observed & signals::SOCKET_WRITABLE != 0
    }
    pub fn is_error(event: &Event) -> bool {
        event.observed & signals::SOCKET_ERROR != 0
    }
    pub fn is_read_closed(event: &Event) -> bool {
        event.observed & (signals::SOCKET_HANGUP | signals::PEER_CLOSED) != 0
    }
    pub fn is_write_closed(event: &Event) -> bool {
        is_read_closed(event)
    }
    pub fn is_priority(_: &Event) -> bool {
        false
    }
    pub fn is_aio(_: &Event) -> bool {
        false
    }
    pub fn is_lio(_: &Event) -> bool {
        false
    }
    pub fn debug_details(f: &mut fmt::Formatter<'_>, event: &Event) -> fmt::Result {
        fmt::Debug::fmt(event, f)
    }
}
pub mod tcp {
    use std::{
        io,
        net::{SocketAddr, TcpListener, TcpStream},
    };
    pub fn accept(listener: &TcpListener) -> io::Result<(TcpStream, SocketAddr)> {
        let (stream, address) = listener.accept()?;
        stream.set_nonblocking(true)?;
        Ok((stream, address))
    }
}
pub mod udp {
    use std::{
        io,
        net::{SocketAddr, UdpSocket},
    };
    pub fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
        let socket = UdpSocket::bind(address)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    }
    pub fn only_v6(_: &UdpSocket) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
