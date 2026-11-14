//! Userspace readiness sources and bounded one-shot epoll registrations.
//! Native sources are held weakly; observing readiness never keeps a peer alive.
use crate::{
    object::Cap,
    sched::{WaitCell, Waiter},
};
use alloc::{
    collections::VecDeque,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{EVENT_BATCH_LIMIT, EVENT_QUEUE_LIMIT, Error, event::Event};
use dross_rt::sys;
use crate::compat::lock::Mutex;

struct SignalState {
    bits: u64,
    waiters: Vec<Arc<dyn Waiter>>,
}
pub struct Signals {
    inner: Mutex<SignalState>,
    native: Option<Weak<Cap>>,
    myself: Weak<Signals>,
    watched: AtomicBool,
    /// DIAGNOSTIC: changes seen, and waiters notified.
    pub diag_counts: [AtomicU64; 2],
}
struct NativeWatch {
    sources: Vec<Weak<Signals>>,
    running: bool,
}
static NATIVE_WATCH: Mutex<NativeWatch> = Mutex::new(NativeWatch {
    sources: Vec::new(),
    running: false,
});

impl Signals {
    fn make(bits: u64, native: Option<Weak<Cap>>) -> Arc<Self> {
        Arc::new_cyclic(|myself| Self {
            inner: Mutex::new(SignalState {
                bits,
                waiters: Vec::new(),
            }),
            native,
            myself: myself.clone(),
            watched: AtomicBool::new(false),
            diag_counts: Default::default(),
        })
    }
    pub fn new(bits: u64) -> Arc<Self> {
        Self::make(bits, None)
    }
    pub fn native(cap: Weak<Cap>) -> Arc<Self> {
        let result = Self::make(0, Some(cap));
        result.refresh();
        result
    }
    fn native_bits(&self) -> u64 {
        // Drop the temporary capability reference before the monitor sleeps.
        self.native
            .as_ref()
            .and_then(Weak::upgrade)
            .and_then(|cap| {
                cap.handle()
                    .ok()
                    .and_then(|handle| Cap::query(handle).ok())
                    .map(|info| info.aux0)
            })
            .unwrap_or(dross_abi::event::PEER_CLOSED)
    }
    /// DIAGNOSTIC: the bits as last seen, how many wait on them, and whether the monitor watches them.
    pub fn diag(&self) -> (u64, u64, usize, bool) {
        let actual = self.native_bits();
        let state = self.inner.lock();
        (state.bits, actual, state.waiters.len(), self.watched.load(Ordering::Relaxed))
    }
    pub fn refresh(&self) {
        if self.native.is_some() {
            // Asked under the lock. Asked outside it, an answer could be recorded after a newer one (the monitor's,
            // say, after a reader's that had just emptied the channel), leaving the bits saying readable over an
            // empty channel; a message then arriving changed nothing, so no waiter was woken, and an edge-triggered
            // epoll (Go's) waited for good with data there: tailscaled's TUN reads stalled so
            // (results/net-tun-unixd/diag/stall-3).
            self.apply(u64::MAX, || self.native_bits());
        }
    }
    pub fn set(&self, mask: u64, bits: u64) {
        self.apply(mask, || bits);
    }
    fn apply(&self, mask: u64, bits: impl FnOnce() -> u64) {
        let waiters = {
            let mut state = self.inner.lock();
            let before = state.bits;
            state.bits = (before & !mask) | (bits() & mask);
            if state.bits == before {
                return;
            }
            core::mem::take(&mut state.waiters)
        };
        self.diag_counts[0].fetch_add(1, Ordering::Relaxed);
        self.diag_counts[1].fetch_add(waiters.len() as u64, Ordering::Relaxed);
        for waiter in waiters {
            waiter.notify();
        }
    }
    pub fn poll(&self, me: &Arc<dyn Waiter>, ready: impl FnOnce(u64) -> u16) -> u16 {
        self.refresh();
        let (result, wait) = {
            let mut state = self.inner.lock();
            let result = ready(state.bits);
            let wait = result == 0 || me.always();
            if wait
                && !state
                    .waiters
                    .iter()
                    .any(|w| core::ptr::addr_eq(Arc::as_ptr(w), Arc::as_ptr(me)))
            {
                state.waiters.push(me.clone());
            }
            (result, wait)
        };
        if wait && self.native.is_some() && !self.watch() {
            // Allocation failure must not strand a thread which already armed
            // its wait. It will retry after the scheduler gives others a turn.
            me.clone().notify();
        }
        result
    }
    pub fn unregister(&self, me: &Arc<dyn Waiter>) {
        self.inner
            .lock()
            .waiters
            .retain(|w| !core::ptr::addr_eq(Arc::as_ptr(w), Arc::as_ptr(me)));
    }
    fn watch(&self) -> bool {
        if self.watched.swap(true, Ordering::AcqRel) {
            return true;
        }
        let start = {
            let mut watch = NATIVE_WATCH.lock();
            if watch.sources.try_reserve(1).is_err() {
                self.watched.store(false, Ordering::Release);
                return false;
            }
            watch.sources.push(self.myself.clone());
            let start = !watch.running;
            watch.running = true;
            start
        };
        if start {
            match dross_rt::thread::spawn(u64::MAX, native_monitor) {
                Ok(thread) => {
                    let _ = sys::close(thread);
                }
                Err(_) => {
                    abandon_native_watch();
                    return false;
                }
            }
        }
        true
    }
    fn retain_watch(&self) -> bool {
        let state = self.inner.lock();
        if !state.waiters.is_empty() && self.native.as_ref().is_some_and(|c| c.strong_count() != 0)
        {
            true
        } else {
            self.watched.store(false, Ordering::Release);
            false
        }
    }
}
fn abandon_native_watch() {
    let sources = {
        let mut watch = NATIVE_WATCH.lock();
        watch.running = false;
        core::mem::take(&mut watch.sources)
    };
    for source in sources.into_iter().filter_map(|s| s.upgrade()) {
        let waiters = {
            let mut state = source.inner.lock();
            source.watched.store(false, Ordering::Release);
            core::mem::take(&mut state.waiters)
        };
        for waiter in waiters {
            waiter.notify();
        }
    }
}
fn native_monitor() {
    let Ok(pause) = sys::notify_create() else {
        abandon_native_watch();
        return;
    };
    loop {
        let sources = {
            let mut watch = NATIVE_WATCH.lock();
            core::mem::take(&mut watch.sources)
        };
        let mut keep = Vec::new();
        for weak in sources {
            let Some(source) = weak.upgrade() else {
                continue;
            };
            source.refresh();
            if source.retain_watch() {
                keep.push(weak);
            }
        }
        let done = {
            let mut watch = NATIVE_WATCH.lock();
            watch.sources.append(&mut keep);
            if watch.sources.is_empty() {
                watch.running = false;
                true
            } else {
                false
            }
        };
        if done {
            break;
        }
        // All sources and capabilities above are weak or dropped here. A single
        // monitor serves every active native source without one thread per fd.
        let _ = sys::notify_wait(pause, sys::after_ms(1));
    }
    let _ = sys::close(pause);
}

const SLOT_BITS: u32 = EVENT_QUEUE_LIMIT.trailing_zeros();
const SLOT_MASK: u64 = (1 << SLOT_BITS) - 1;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
struct SubState {
    active: bool,
    queued: bool,
    closed: bool,
}
pub struct Subscription {
    id: u64,
    key: u64,
    queue: Weak<EventQueue>,
    state: Mutex<SubState>,
}
impl Subscription {
    pub fn fire(&self) {
        let mut state = self.state.lock();
        if !state.active || state.closed {
            return;
        }
        let Some(queue) = self.queue.upgrade() else {
            return;
        };
        state.active = false;
        state.queued = true;
        queue.inner.update(|q| {
            // Each registration reserves one packet at entry creation.
            assert!(q.ready.len() < q.slots.len());
            q.ready.push_back(Event {
                subscription: self.id,
                key: self.key,
                observed: dross_abi::event::READABLE,
            });
        });
    }
    pub fn arm(&self) {
        let mut state = self.state.lock();
        state.active = !state.closed && !state.queued;
    }
    pub fn remove(&self) {
        let mut state = self.state.lock();
        state.active = false;
        state.closed = true;
        if let Some(queue) = self.queue.upgrade() {
            queue.inner.with(|q| {
                q.ready.retain(|event| event.subscription != self.id);
                let slot = (self.id & SLOT_MASK) as usize;
                if q.slots[slot].as_ref().is_some_and(|sub| sub.id == self.id) {
                    q.slots[slot] = None;
                    q.free.push(slot as u16);
                }
            });
        }
        state.queued = false;
    }
}
struct QueueState {
    slots: Vec<Option<Arc<Subscription>>>,
    free: Vec<u16>,
    ready: VecDeque<Event>,
}
impl QueueState {
    fn find(&self, id: u64) -> Option<&Arc<Subscription>> {
        self.slots
            .get((id & SLOT_MASK) as usize)?
            .as_ref()
            .filter(|sub| sub.id == id)
    }
}
pub struct EventQueue {
    _charge: crate::account::Charge,
    inner: WaitCell<QueueState>,
}
impl EventQueue {
    pub fn new(capacity: usize) -> Result<Self, Error> {
        if capacity == 0 || capacity > EVENT_QUEUE_LIMIT {
            return Err(Error::InvalidArgs);
        }
        let charge = crate::account::current().reserve(512 + capacity as u64 * 256)?;
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(capacity)
            .map_err(|_| Error::NoMemory)?;
        slots.resize_with(capacity, || None);
        let mut free = Vec::new();
        free.try_reserve_exact(capacity)
            .map_err(|_| Error::NoMemory)?;
        free.extend((0..capacity as u16).rev());
        let mut ready = VecDeque::new();
        ready
            .try_reserve_exact(capacity)
            .map_err(|_| Error::NoMemory)?;
        Ok(Self {
            _charge: charge,
            inner: WaitCell::new(QueueState { slots, free, ready }),
        })
    }
    pub fn entry(self: &Arc<Self>, key: u64) -> Result<Arc<Subscription>, Error> {
        self.inner.with(|q| {
            if q.free.is_empty() {
                return Err(Error::NoResources);
            }
            let count = NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                    id.checked_add(1).filter(|id| id >> (64 - SLOT_BITS) == 0)
                })
                .map_err(|_| Error::NoResources)?;
            let slot = q.free.pop().unwrap();
            let id = count << SLOT_BITS | slot as u64;
            let sub = Arc::new(Subscription {
                id,
                key,
                queue: Arc::downgrade(self),
                state: Mutex::new(SubState {
                    active: true,
                    queued: false,
                    closed: false,
                }),
            });
            q.slots[slot as usize] = Some(sub.clone());
            Ok(sub)
        })
    }
    pub fn wait_batch(
        &self,
        deadline: u64,
        max: usize,
        mut copy: impl FnMut(&[Event]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        if max == 0 {
            return Err(Error::InvalidArgs);
        }
        let max = max.min(EVENT_BATCH_LIMIT);
        let (count, taken) = self
            .inner
            .wait(deadline, |q| {
                let count = max.min(q.ready.len());
                if count == 0 {
                    return None;
                }
                let mut events = [Event::default(); EVENT_BATCH_LIMIT];
                for (out, event) in events.iter_mut().zip(q.ready.iter()).take(count) {
                    *out = *event;
                }
                if let Err(error) = copy(&events[..count]) {
                    return Some(Err(error));
                }
                let mut taken = [const { None }; EVENT_BATCH_LIMIT];
                for item in taken.iter_mut().take(count) {
                    let event = q.ready.pop_front().unwrap();
                    *item = q.find(event.subscription).cloned();
                }
                Some(Ok((count, taken)))
            })
            .map_err(|error| match error {
                crate::sched::WaitError::TimedOut => Error::TimedOut,
                _ => Error::PeerClosed,
            })??;
        for sub in taken.iter().flatten() {
            sub.state.lock().queued = false;
        }
        Ok(count)
    }
    pub fn poll_ready(&self, me: &Arc<dyn Waiter>) -> u16 {
        self.inner.poll(me, |q| u16::from(!q.ready.is_empty()))
    }
    pub fn unpoll(&self, me: &Arc<dyn Waiter>) {
        self.inner.unregister(me);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;
    struct Counter {
        calls: AtomicUsize,
        edge: bool,
    }
    impl Waiter for Counter {
        fn notify(self: Arc<Self>) {
            self.calls.fetch_add(1, Ordering::Relaxed);
        }
        fn always(&self) -> bool {
            self.edge
        }
    }
    #[test]
    fn source_changes_wake_registered_waiters_once() {
        let source = Signals::new(0);
        let counter = Arc::new(Counter {
            calls: AtomicUsize::new(0),
            edge: false,
        });
        let waiter: Arc<dyn Waiter> = counter.clone();
        assert_eq!(source.poll(&waiter, |bits| bits as u16), 0);
        source.set(1, 1);
        source.set(1, 1);
        assert_eq!(counter.calls.load(Ordering::Relaxed), 1);
        assert_eq!(source.poll(&waiter, |bits| bits as u16), 1);
        source.set(1, 0);
        assert_eq!(counter.calls.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn edge_waiters_observe_changes_and_unregister_cancels_them() {
        let source = Signals::new(1);
        let counter = Arc::new(Counter {
            calls: AtomicUsize::new(0),
            edge: true,
        });
        let waiter: Arc<dyn Waiter> = counter.clone();
        assert_eq!(source.poll(&waiter, |bits| bits as u16), 1);
        source.set(1, 0);
        assert_eq!(counter.calls.load(Ordering::Relaxed), 1);
        source.poll(&waiter, |bits| bits as u16);
        source.unregister(&waiter);
        source.set(1, 1);
        assert_eq!(counter.calls.load(Ordering::Relaxed), 1);
    }
}
