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
}
struct NativeWatch {
    /// Sources not yet taken by the monitor.
    sources: Vec<Weak<Signals>>,
    running: bool,
    /// The running monitor's event queue: a post wakes it to look at its sources again.
    queue: Option<dross_rt::Handle>,
}
static NATIVE_WATCH: Mutex<NativeWatch> = Mutex::new(NativeWatch {
    sources: Vec::new(),
    running: false,
    queue: None,
});
/// Whether the monitor has said it polls a source it can't subscribe to.
static POLL_LOGGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The key of a post that only wakes the monitor.
const POKE: u64 = 0;
/// What a channel can signal; a notification signals PENDING.
const CHANNEL_BITS: u64 =
    dross_abi::event::READABLE | dross_abi::event::WRITABLE | dross_abi::event::PEER_CLOSED | dross_abi::event::USER;
/// A source's key in the monitor: its address, odd so it is never POKE. Its subscription's events carry it too.
fn source_key(source: &Signals) -> u64 {
    source as *const Signals as u64 | 1
}
/// Wakes the monitor to look again at one source (its new waiter may want a signal the subscription leaves out).
fn poke(watch: &NativeWatch, key: u64) {
    if let Some(queue) = watch.queue {
        // A full queue already holds a wake for the monitor, which then looks at every source.
        if sys::event_post(queue, key, 0).is_err() {
            FULL_LOOK.store(true, Ordering::Release);
        }
    }
}
/// A poke couldn't be posted: the monitor's next pass looks at every source.
static FULL_LOOK: AtomicBool = AtomicBool::new(false);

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
            // A new waiter may want a signal the monitor's subscription leaves out: it looks again.
            poke(&NATIVE_WATCH.lock(), source_key(self));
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
            if !start {
                poke(&watch, source_key(self));
            }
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
/// One native source the monitor subscribes to, by the signals it does not have yet.
struct Watched {
    source: Weak<Signals>,
    key: u64,
    subscription: Option<u64>,
    mask: u64,
    /// The subscription delivered its event and needs arming again.
    fired: bool,
    /// What the object can signal, once a subscription has succeeded.
    supported: u64,
    /// Not yet looked at, or it couldn't be subscribed and is polled: looked at on every pass.
    pending: bool,
}
impl Watched {
    fn cancel(&mut self, queue: dross_rt::Handle) {
        if let Some(subscription) = self.subscription.take() {
            let _ = sys::subscription_cancel(queue, subscription);
        }
    }
    /// Subscribes to the signals `bits` lacks; a level subscription fires at once if one has
    /// meanwhile arrived. False if it can't, and the monitor must poll this source.
    fn arm(&mut self, queue: dross_rt::Handle, source: &Signals, bits: u64) -> bool {
        let wanted = |supported: u64| supported & !bits;
        if let Some(subscription) = self.subscription {
            if wanted(self.supported) == self.mask {
                if !self.fired {
                    return true;
                }
                match sys::subscription_rearm(queue, subscription) {
                    Ok(()) => {
                        self.fired = false;
                        return true;
                    }
                    // Still queued: the next wait returns it.
                    Err(Error::Busy) => return true,
                    Err(_) => {}
                }
            }
            self.cancel(queue);
        }
        // The temporary capability reference is dropped before the monitor sleeps.
        let Some(handle) = source.native.as_ref().and_then(Weak::upgrade).and_then(|cap| cap.handle().ok()) else {
            return false;
        };
        let kinds: &[u64] = if self.supported != 0 { &[self.supported] } else { &[CHANNEL_BITS, dross_abi::event::PENDING] };
        let mut refused = None;
        for &supported in kinds {
            let mask = wanted(supported);
            if mask == 0 {
                continue;
            }
            match sys::object_subscribe(queue, handle, mask, self.key) {
                Ok(subscription) => {
                    (self.subscription, self.mask, self.fired, self.supported) = (Some(subscription), mask, false, supported);
                    return true;
                }
                Err(error) => refused = Some((error, mask)),
            }
        }
        // Polled every millisecond from here: say so once, since it keeps unixd awake.
        if !POLL_LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
            crate::println!("unixd: polling a native source every 1 ms: subscription {refused:?}, signals {bits:#x}");
        }
        false
    }
}
/// Waits on every watched native source at once through kernel subscriptions, and refreshes a
/// source when one fires, so an idle unixd sleeps instead of polling. A source it cannot
/// subscribe to is polled every millisecond, as all were before.
fn native_monitor() {
    let Ok(queue) = sys::event_queue_create(EVENT_QUEUE_LIMIT) else {
        abandon_native_watch();
        return;
    };
    NATIVE_WATCH.lock().queue = Some(queue);
    let mut watched: Vec<Watched> = Vec::new();
    let mut events = [Event::default(); 16];
    // Keys of the sources a subscription event or a poke named since the last pass: only those, new sources and
    // polled ones are looked at, so one waiter doesn't cost a query of every source.
    let mut named: Vec<u64> = Vec::new();
    loop {
        let mut poll = false;
        {
            let mut watch = NATIVE_WATCH.lock();
            if watched.try_reserve(watch.sources.len()).is_ok() {
                for weak in watch.sources.drain(..) {
                    let key = weak.upgrade().map_or(POKE + 1, |s| source_key(&s));
                    watched.push(Watched { source: weak, key, subscription: None, mask: 0, fired: false, supported: 0, pending: true });
                }
            } else {
                poll = true;
            }
        }
        let everything = FULL_LOOK.swap(false, Ordering::AcqRel);
        watched.retain_mut(|w| {
            if !(everything || w.pending || w.fired || named.contains(&w.key)) {
                return true;
            }
            let Some(source) = w.source.upgrade() else {
                w.cancel(queue);
                return false;
            };
            source.refresh();
            if !source.retain_watch() {
                w.cancel(queue);
                return false;
            }
            let bits = source.inner.lock().bits;
            w.pending = !w.arm(queue, &source, bits);
            poll |= w.pending;
            true
        });
        named.clear();
        {
            let mut watch = NATIVE_WATCH.lock();
            if watched.is_empty() && watch.sources.is_empty() {
                watch.running = false;
                watch.queue = None;
                break;
            }
        }
        let deadline = if poll { sys::after_ms(1) } else { dross_rt::FOREVER };
        if let Ok(count) = sys::event_wait(queue, &[], &mut events, deadline) {
            for event in &events[..count] {
                if let Some(w) = watched.iter_mut().find(|w| w.subscription == Some(event.subscription)) {
                    w.fired = true;
                } else if event.key != POKE && named.try_reserve(1).is_ok() {
                    named.push(event.key);
                } else {
                    FULL_LOOK.store(true, Ordering::Release);
                }
            }
        }
    }
    let _ = sys::close(queue);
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
