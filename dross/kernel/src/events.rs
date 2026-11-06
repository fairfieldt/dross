//! One-shot object readiness. Lock order: source -> handle life -> subscription -> queue.
//! Queue slots reserve packet capacity at registration; delivery never grows packet storage.
use crate::sched::WaitCell;
use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use dross_abi::{EVENT_BATCH_LIMIT, EVENT_LIMIT, EVENT_QUEUE_LIMIT, Error, event::Event};
use spin::Mutex;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

// Boot audits run before clients; no injection state exists in production.
#[cfg(feature = "audit-test")]
static FAIL_STEP: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(-1);
fn prepare_step(step: isize) -> Result<(), Error> {
    #[cfg(feature = "audit-test")]
    if FAIL_STEP.load(Ordering::Relaxed) == step {
        return Err(Error::NoMemory);
    }
    let _ = step;
    Ok(())
}

pub struct Signals {
    inner: Mutex<SignalState>,
}
struct SignalState {
    bits: u64,
    observers: Vec<Weak<Subscription>>,
}
impl Signals {
    pub fn bits(&self) -> u64 {
        self.inner.lock().bits
    }
    pub fn new(bits: u64) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SignalState {
                bits,
                observers: Vec::new(),
            }),
        })
    }
    pub fn set(&self, mask: u64, bits: u64) {
        let mut state = self.inner.lock();
        state.bits = (state.bits & !mask) | (bits & mask);
        let observed = state.bits;
        state.observers.retain(|weak| {
            let Some(sub) = weak.upgrade() else {
                return false;
            };
            !sub.deliver(observed)
        });
    }
}

/// Logical source ownership is separate from temporary kernel references.
/// Entry clones preserve identity during transfer; HANDLE_DUP creates a new lease.
pub struct HandleLease {
    pub identity: Arc<HandleLife>,
}
pub struct HandleLife {
    owners: AtomicUsize,
    closed: AtomicBool,
    observers: Mutex<Vec<Weak<Subscription>>>,
}
impl HandleLease {
    pub fn new() -> Self {
        Self {
            identity: Arc::new(HandleLife {
                owners: AtomicUsize::new(1),
                closed: AtomicBool::new(false),
                observers: Mutex::new(Vec::new()),
            }),
        }
    }
}
impl Clone for HandleLease {
    fn clone(&self) -> Self {
        self.identity.owners.fetch_add(1, Ordering::Relaxed);
        Self {
            identity: self.identity.clone(),
        }
    }
}
impl Drop for HandleLease {
    fn drop(&mut self) {
        if self.identity.owners.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.identity.close();
        }
    }
}
impl HandleLife {
    fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // Never acquire a source lock while holding the handle observer lock.
        let observers = core::mem::take(&mut *self.observers.lock());
        for weak in observers {
            if let Some(sub) = weak.upgrade() {
                sub.source_closed();
            }
        }
    }
}

struct SubState {
    active: bool,
    queued: bool,
    closed: bool,
}
pub struct Subscription {
    id: u64,
    key: u64,
    mask: u64,
    source: Weak<Signals>,
    life: Weak<HandleLife>,
    queue: Weak<EventQueue>,
    state: Mutex<SubState>,
}
impl Subscription {
    /// Called with the source lock held. True removes the observer from the source.
    fn deliver(&self, observed: u64) -> bool {
        let mut state = self.state.lock();
        if !state.active {
            return true;
        }
        if observed & self.mask == 0 {
            return false;
        }
        state.active = false;
        if let Some(queue) = self.queue.upgrade() {
            state.queued = true;
            queue.inner.update(|q| {
                // Each live registration reserves exactly one possible packet.
                assert!(q.ready.len() < q.slots.len());
                q.ready.push_back(Event {
                    subscription: self.id,
                    key: self.key,
                    observed,
                });
            });
        }
        true
    }
    fn source_closed(&self) {
        let source = self.source.upgrade();
        let mut source = source.as_ref().map(|s| s.inner.lock());
        let mut state = self.state.lock();
        state.active = false;
        state.closed = true;
        if let Some(source) = &mut source {
            source
                .observers
                .retain(|w| w.upgrade().is_some_and(|s| s.id != self.id));
        }
        // A packet already queued remains a valid observation of this identity.
    }
    fn detach(&self) {
        let source = self.source.upgrade();
        let mut source = source.as_ref().map(|s| s.inner.lock());
        let mut state = self.state.lock();
        state.active = false;
        state.closed = true;
        if let Some(source) = &mut source {
            source
                .observers
                .retain(|w| w.upgrade().is_some_and(|s| s.id != self.id));
        }
        if let Some(queue) = self.queue.upgrade() {
            let queued = state.queued;
            queue.inner.with(|q| {
                if queued {
                    q.ready.retain(|e| e.subscription != self.id);
                }
                let index = (self.id & SLOT_MASK) as usize;
                if q.slots[index].take().is_some() {
                    q.free.push(index as u16);
                }
            });
        }
        state.queued = false;
    }
}

/// A subscription's id is a counter and its slot, so finding one takes no search under the queue's lock.
const SLOT_BITS: u32 = EVENT_QUEUE_LIMIT.trailing_zeros();
const SLOT_MASK: u64 = (1 << SLOT_BITS) - 1;
struct QueueState {
    slots: Vec<Option<Arc<Subscription>>>,
    free: Vec<u16>,
    /// Events from `post` waiting, each holding one free slot.
    posted: usize,
    ready: VecDeque<Event>,
}
impl QueueState {
    fn find(&self, id: u64) -> Option<&Arc<Subscription>> {
        self.slots
            .get((id & SLOT_MASK) as usize)?
            .as_ref()
            .filter(|s| s.id == id)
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
        let mut ready = VecDeque::new();
        ready
            .try_reserve_exact(capacity)
            .map_err(|_| Error::NoMemory)?;
        let mut free = Vec::new();
        free.try_reserve_exact(capacity)
            .map_err(|_| Error::NoMemory)?;
        free.extend((0..capacity as u16).rev());
        Ok(Self {
            _charge: charge,
            inner: WaitCell::new(QueueState {
                slots,
                free,
                posted: 0,
                ready,
            }),
        })
    }
    pub fn subscribe(
        self: &Arc<Self>,
        source: Arc<Signals>,
        life: Arc<HandleLife>,
        mask: u64,
        key: u64,
    ) -> Result<u64, Error> {
        let mut signals = source.inner.lock();
        signals.observers.retain(|w| w.strong_count() != 0);
        let mut handles = life.observers.lock();
        handles.retain(|w| w.strong_count() != 0);
        if life.closed.load(Ordering::Acquire) {
            return Err(Error::PeerClosed);
        }
        if signals.observers.len() >= EVENT_LIMIT || handles.len() >= EVENT_LIMIT {
            return Err(Error::NoResources);
        }
        prepare_step(0)?;
        signals
            .observers
            .try_reserve(1)
            .map_err(|_| Error::NoMemory)?;
        prepare_step(1)?;
        handles.try_reserve(1).map_err(|_| Error::NoMemory)?;
        prepare_step(2)?;
        let sub = self.inner.with(|q| {
            if q.free.len() <= q.posted {
                return Err(Error::NoResources);
            }
            let count = NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                    id.checked_add(1).filter(|id| id >> (64 - SLOT_BITS) == 0)
                })
                .map_err(|_| Error::NoResources)?;
            let index = q.free.pop().unwrap();
            let id = count << SLOT_BITS | index as u64;
            let sub = Arc::new(Subscription {
                id,
                key,
                mask,
                source: Arc::downgrade(&source),
                life: Arc::downgrade(&life),
                queue: Arc::downgrade(self),
                state: Mutex::new(SubState {
                    active: true,
                    queued: false,
                    closed: false,
                }),
            });
            q.slots[index as usize] = Some(sub.clone());
            Ok::<_, Error>(sub)
        })?;
        handles.push(Arc::downgrade(&sub));
        if !sub.deliver(signals.bits) {
            signals.observers.push(Arc::downgrade(&sub));
        }
        Ok(sub.id)
    }
    fn get(&self, id: u64) -> Result<Arc<Subscription>, Error> {
        self.inner
            .with(|q| q.find(id).cloned().ok_or(Error::NotFound))
    }
    pub fn rearm(&self, id: u64) -> Result<(), Error> {
        let sub = self.get(id)?;
        // Temporary kernel references do not keep logical source ownership alive.
        let life = sub.life.upgrade().ok_or(Error::PeerClosed)?;
        let source = sub.source.upgrade().ok_or(Error::PeerClosed)?;
        let mut signals = source.inner.lock();
        {
            let mut state = sub.state.lock();
            if state.closed || life.closed.load(Ordering::Acquire) {
                return Err(Error::PeerClosed);
            }
            if state.queued {
                return Err(Error::Busy);
            }
            if state.active {
                return Err(Error::Busy);
            }
            signals.observers.retain(|w| w.strong_count() != 0);
            if signals.observers.len() >= EVENT_LIMIT {
                return Err(Error::NoResources);
            }
            prepare_step(3)?;
            signals
                .observers
                .try_reserve(1)
                .map_err(|_| Error::NoMemory)?;
            state.active = true;
        }
        if !sub.deliver(signals.bits) {
            signals.observers.push(Arc::downgrade(&sub));
        }
        drop(signals);
        drop(life);
        Ok(())
    }
    pub fn cancel(&self, id: u64) -> Result<(), Error> {
        self.get(id)?.detach();
        Ok(())
    }
    /// Copy under the queue lock before consuming, so an output fault loses no packet.
    pub fn wait(
        &self,
        deadline: u64,
        mut copy: impl FnMut(Event) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let result = self
            .inner
            .wait(deadline, |q| {
                let event = *q.ready.front()?;
                if let Err(e) = copy(event) {
                    return Some(Err(e));
                }
                q.ready.pop_front();
                if event.subscription == 0 {
                    q.posted -= 1;
                }
                Some(Ok(q.find(event.subscription).cloned()))
            })
            .map_err(|e| match e {
                crate::sched::WaitError::TimedOut => Error::TimedOut,
                crate::sched::WaitError::Killed => Error::PeerClosed,
            })??;
        if let Some(sub) = result {
            sub.state.lock().queued = false;
        }
        Ok(())
    }
    /// Takes every event waiting, up to `max`, waiting for the first until `deadline`. As with `wait`, one is gone only
    /// if `copy` takes it. Their registrations stay disarmed until `rearm` or `arm`.
    pub fn wait_batch(
        &self,
        deadline: u64,
        max: usize,
        mut copy: impl FnMut(&[Event]) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let max = max.min(EVENT_BATCH_LIMIT);
        let (count, taken) = self
            .inner
            .wait(deadline, |q| {
                let count = q.ready.len().min(max);
                if count == 0 {
                    return None;
                }
                let mut events = [Event::default(); EVENT_BATCH_LIMIT];
                for (event, ready) in events.iter_mut().zip(q.ready.iter()).take(count) {
                    *event = *ready;
                }
                if let Err(e) = copy(&events[..count]) {
                    return Some(Err(e));
                }
                let mut taken = [const { None }; EVENT_BATCH_LIMIT];
                for slot in taken.iter_mut().take(count) {
                    let event = q.ready.pop_front().unwrap();
                    if event.subscription == 0 {
                        q.posted -= 1;
                    }
                    *slot = q.find(event.subscription).cloned();
                }
                Some(Ok((count, taken)))
            })
            .map_err(|e| match e {
                crate::sched::WaitError::TimedOut => Error::TimedOut,
                crate::sched::WaitError::Killed => Error::PeerClosed,
            })??;
        let taken: [Option<Arc<Subscription>>; EVENT_BATCH_LIMIT] = taken;
        for sub in taken.iter().flatten() {
            sub.state.lock().queued = false;
        }
        Ok(count)
    }
    /// The key of a subscription, for reporting that it can't be armed.
    pub fn key_of(&self, id: u64) -> u64 {
        self.inner.with(|q| q.find(id).map_or(0, |s| s.key))
    }
    /// An event from the program itself, to wake or hand work to whoever waits on this queue.
    pub fn post(&self, key: u64, value: u64) -> Result<(), Error> {
        self.inner.update(|q| {
            if q.free.len() <= q.posted {
                return Err(Error::NoResources);
            }
            q.posted += 1;
            q.ready.push_back(Event {
                subscription: 0,
                key,
                observed: value,
            });
            Ok(())
        })
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_lifetimes() {
    use dross_abi::event::PENDING;
    for step in 0..3 {
        let source = Signals::new(0);
        let owner = HandleLease::new();
        let queue = Arc::new(EventQueue::new(1).unwrap());
        FAIL_STEP.store(step, Ordering::Relaxed);
        assert_eq!(
            queue.subscribe(source.clone(), owner.identity.clone(), PENDING, 9),
            Err(Error::NoMemory)
        );
        FAIL_STEP.store(-1, Ordering::Relaxed);
        assert!(source.inner.lock().observers.is_empty());
        assert!(owner.identity.observers.lock().is_empty());
        assert!(
            queue
                .inner
                .with(|q| q.ready.is_empty() && q.slots.iter().all(Option::is_none))
        );
        let id = queue
            .subscribe(source.clone(), owner.identity.clone(), PENDING, 9)
            .unwrap();
        source.set(PENDING, PENDING);
        queue
            .wait(0, |e| {
                assert_eq!(e.subscription, id);
                Ok(())
            })
            .unwrap();
        FAIL_STEP.store(3, Ordering::Relaxed);
        assert_eq!(queue.rearm(id), Err(Error::NoMemory));
        FAIL_STEP.store(-1, Ordering::Relaxed);
        assert!(queue.inner.with(|q| q.ready.is_empty()));
        assert!(source.inner.lock().observers.is_empty());
        queue.rearm(id).unwrap();
        queue
            .wait(0, |e| {
                assert_eq!(e.subscription, id);
                Ok(())
            })
            .unwrap();
        queue.cancel(id).unwrap();
        assert!(
            queue
                .inner
                .with(|q| q.ready.is_empty() && q.slots.iter().all(Option::is_none))
        );
    }
    crate::println!(
        "recovery: event subscribe preparation and rearm failures retry without publication"
    );
    let source = Signals::new(0);
    let queue = Arc::new(EventQueue::new(1).unwrap());
    let owner = HandleLease::new();
    let temporary = owner.identity.clone();
    let id = queue
        .subscribe(source.clone(), temporary.clone(), PENDING, 1)
        .unwrap();
    drop(owner);
    // Holding an internal Arc must not postpone source-handle cancellation.
    assert!(temporary.closed.load(Ordering::Acquire));
    source.set(PENDING, PENDING);
    assert!(queue.inner.with(|q| q.ready.is_empty()));
    assert_eq!(queue.rearm(id), Err(Error::PeerClosed));
    queue.cancel(id).unwrap();
    let owner = HandleLease::new();
    let id = queue
        .subscribe(source, owner.identity.clone(), PENDING, 2)
        .unwrap();
    drop(owner);
    assert_eq!(
        queue.inner.with(|q| q.ready.front().unwrap().subscription),
        id
    );
    queue.cancel(id).unwrap();
    crate::println!("events: source close cancels before temporary references drop");
}
