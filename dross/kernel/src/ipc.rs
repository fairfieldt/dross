//! Channels and notifications.
//!
//! A channel is a pair of ends; each end reads the messages the other writes (bytes and handles, which move
//! with the message). Writes never block (a full queue is an error); reads block until a message, the peer
//! closing, or a deadline. A notification is a word of bits: signalling ORs bits in, waiting takes them all. A
//! server waits on one notification that its channels (`bind`) and interrupts signal.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{CHANNEL_DEPTH, Error};
use spin::Mutex;

use crate::object::{Entry, Object};
use crate::sched::{WaitCell, WaitError};
#[cfg(feature = "audit-test")]
use crate::sched;

pub struct Notification {
    _charge: crate::account::Charge,
    bits: WaitCell<u64>,
    pub signals: Arc<crate::events::Signals>,
}

impl Notification {
    pub fn new() -> Result<Notification, Error> {
        let charge = crate::account::current().reserve(4096)?;
        Ok(Notification {
            _charge: charge,
            bits: WaitCell::try_new(0)?,
            signals: crate::events::Signals::new(0),
        })
    }

    /// Kernel-only nonblocking drain for an owner's private IRQ notification.
    /// The caller separately ACKs only its actual bound source after draining.
    pub(crate) fn take_pending_bits(&self)->u64{
        self.bits.with(|bits|{self.signals.set(dross_abi::event::PENDING,0);core::mem::take(bits)})
    }
    pub fn pending_bits(&self) -> u64 {
        self.bits.with(|bits| *bits)
    }
    pub fn pending(&self) -> bool {
        self.bits.with(|bits| *bits != 0)
    }

    pub fn signal(&self, bits: u64) {
        if bits != 0 {
            self.bits.update(|b| {
                *b |= bits;
                self.signals
                    .set(dross_abi::event::PENDING, dross_abi::event::PENDING);
            });
        }
    }

    /// For poll on a notification fd: POLLIN while bits are pending.
    pub fn poll(&self, me: &alloc::sync::Arc<dyn crate::sched::Waiter>) -> u16 {
        self.bits.poll(me, |b| if *b != 0 { 1 } else { 0 })
    }

    pub fn unpoll(&self, me: &alloc::sync::Arc<dyn crate::sched::Waiter>) {
        self.bits.unregister(me);
    }

    pub fn wait(&self, deadline_ticks: u64) -> Result<u64, WaitError> {
        self.bits.wait(deadline_ticks, |b| {
            if *b != 0 {
                self.signals.set(dross_abi::event::PENDING, 0);
                Some(core::mem::take(b))
            } else {
                None
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MessageOrigin {
    Ordinary,
    Forwarded,
    Borrowed,
}

pub struct Message {
    pub bytes: Vec<u8>,
    pub handles: Vec<Entry>,
    /// Shared by byte readers of the endpoint, including readers in other tasks.
    byte_offset: usize,
    _charge: Option<crate::account::Charge>,
    /// Written by the forwarding path; user messages can't set this.
    pub origin: MessageOrigin,
}
impl Message {
    pub fn new(bytes: Vec<u8>, handles: Vec<Entry>) -> Self {
        Self {
            bytes,
            handles,
            byte_offset: 0,
            _charge: None,
            origin: MessageOrigin::Ordinary,
        }
    }

    /// Fund a packet before handing it to a transport running in another task.
    pub fn funded(
        bytes: Vec<u8>,
        handles: Vec<Entry>,
        account: Arc<crate::account::Account>,
    ) -> Result<Self, Error> {
        let mut message = Self::new(bytes, handles);
        message.fund(account)?;
        Ok(message)
    }

    /// A forwarded call for the service: bytes and reply channel come from the kernel.
    pub fn forwarded(
        bytes: Vec<u8>,
        reply: Arc<ChannelEnd>,
        account: Arc<crate::account::Account>,
    ) -> Result<Self, Error> {
        let mut message = Self::funded(bytes, alloc::vec![Entry::new(Object::Channel(reply))], account)?;
        message.origin = MessageOrigin::Forwarded;
        Ok(message)
    }

    fn fund(&mut self, account: Arc<crate::account::Account>) -> Result<(), Error> {
        if self._charge.is_some() {
            return Ok(());
        }
        let bytes = self
            .handles
            .capacity()
            .checked_mul(core::mem::size_of::<Entry>() + 128)
            .and_then(|handles| handles.checked_add(self.bytes.capacity()))
            .and_then(|bytes| bytes.checked_add(core::mem::size_of::<Message>()))
            .ok_or(Error::NoMemory)?;
        self._charge = Some(account.reserve(bytes as u64)?);
        Ok(())
    }
}
// Queue ownership changes and tracing share this lock. It is never held while
// sleeping or while dropping queued capabilities, whose destructors can recurse.
static GRAPH: Mutex<()> = Mutex::new(());
static PAIRS: Mutex<Vec<Weak<Pair>>> = Mutex::new(Vec::new());

struct Side {
    queue: VecDeque<Message>,
    /// Messages taken from `queue`, ever, wrapping.
    read: u32,
    bound: Option<(Arc<Notification>, u64)>,
}

struct Pair {
    ends: Mutex<[Weak<ChannelEnd>; 2]>,
    _charge: crate::account::Charge,
    /// Messages waiting for end i.
    sides: [WaitCell<Side>; 2],
    closed: [AtomicBool; 2],
    signals: [Arc<crate::events::Signals>; 2],
    /// On a forwarded call's reply pair, the caller stopped behind it.
    caller: Option<Arc<crate::process::Process>>,
    accepted: AtomicBool,
}

pub struct ChannelEnd {
    pair: Arc<Pair>,
    side: usize,
    /// References to this end that aren't handles in a process's table: in queued messages, memory objects (leases
    /// and pagers) and processes' supervisor links. Only while there are some can closing a handle to it leave it
    /// where only a cycle reaches it.
    held: core::sync::atomic::AtomicU32,
}

pub enum ReadError {
    Wait(WaitError),
    PeerClosed,
    /// Message bytes and handle count of the waiting message.
    TooSmall(usize, usize),
}

pub enum ByteReadError {
    Wait(WaitError),
    Operation(Error),
}

/// Counts the channel ends in `m` as held (`count` true) or no longer held by a queue.
fn queued(m: &Message, count: bool) {
    for entry in &m.handles {
        if let Object::Channel(end) = &entry.object {
            if count { end.hold() } else { end.release() }
        }
    }
}

impl ChannelEnd {
    fn new(pair: Arc<Pair>, side: usize) -> Self {
        Self { pair, side, held: core::sync::atomic::AtomicU32::new(0) }
    }
    /// Something other than a handle now keeps this end (see `held`); `release` when it stops.
    pub fn hold(&self) {
        self.held.fetch_add(1, Ordering::Relaxed);
    }
    pub fn release(&self) {
        self.held.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn try_pair() -> Result<(Arc<ChannelEnd>, Arc<ChannelEnd>), Error> {
        Self::try_pair_in(crate::account::current())
    }
    pub fn try_pair_in(
        account: Arc<crate::account::Account>,
    ) -> Result<(Arc<ChannelEnd>, Arc<ChannelEnd>), Error> {
        let charge = account.reserve(1024)?;
        // Reserve both receive wait lists before publishing either endpoint or
        // changing the registry. Failure releases the first list and the charge.
        let side = || WaitCell::try_new(Side { queue: VecDeque::new(), read: 0, bound: None });
        let sides = [side()?, side()?];
        let _graph = GRAPH.lock();
        let mut registry = PAIRS.lock();
        registry.retain(|p| p.strong_count() != 0);
        registry.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let pair = Arc::new(Pair {
            ends: Mutex::new([Weak::new(), Weak::new()]),
            _charge: charge,
            sides,
            closed: [AtomicBool::new(false), AtomicBool::new(false)],
            signals: [
                crate::events::Signals::new(dross_abi::event::WRITABLE),
                crate::events::Signals::new(dross_abi::event::WRITABLE),
            ],
            caller: None,
            accepted: AtomicBool::new(false),
        });
        let a = Arc::new(ChannelEnd::new(pair.clone(), 0));
        let b = Arc::new(ChannelEnd::new(pair.clone(), 1));
        *pair.ends.lock() = [Arc::downgrade(&a), Arc::downgrade(&b)];
        registry.push(Arc::downgrade(&pair));
        Ok((a, b))
    }
    /// A forwarded call's reply pair. The collector need not know it: the caller's
    /// end stays on the caller's kernel stack, and only that end writes to the
    /// other, with no channels or composed memory, so no cycle can pass through.
    pub fn try_call_pair(
        account: Arc<crate::account::Account>,
        caller: Arc<crate::process::Process>,
    ) -> Result<(Arc<ChannelEnd>, Arc<ChannelEnd>), Error> {
        let charge = account.reserve(1024)?;
        let side = || WaitCell::try_new(Side { queue: VecDeque::new(), read: 0, bound: None });
        let pair = Arc::new(Pair {
            ends: Mutex::new([Weak::new(), Weak::new()]),
            _charge: charge,
            sides: [side()?, side()?],
            closed: [AtomicBool::new(false), AtomicBool::new(false)],
            signals: [
                crate::events::Signals::new(dross_abi::event::WRITABLE),
                crate::events::Signals::new(dross_abi::event::WRITABLE),
            ],
            caller: Some(caller),
            accepted: AtomicBool::new(false),
        });
        let a = Arc::new(ChannelEnd::new(pair.clone(), 0));
        let b = Arc::new(ChannelEnd::new(pair, 1));
        Ok((a, b))
    }
    /// The caller stopped behind this reply channel, while it is.
    pub fn caller(&self) -> Result<&Arc<crate::process::Process>, Error> {
        let caller = self.pair.caller.as_ref().ok_or(Error::WrongType)?;
        if self.peer_closed() {
            return Err(Error::PeerClosed);
        }
        Ok(caller)
    }
    pub fn accepted(&self) -> bool {
        self.pair.accepted.load(Ordering::Acquire)
    }
    pub fn accept(&self) {
        self.pair.accepted.store(true, Ordering::Release);
    }
    pub fn pair() -> (Arc<ChannelEnd>, Arc<ChannelEnd>) {
        Self::try_pair().expect("boot channel allocation")
    }

    /// Sets bits on the other end's signals: what `event::USER` is for.
    pub fn signal_peer(&self, mask: u64, bits: u64) -> Result<(), Error> {
        if self.pair.closed[self.peer()].load(Ordering::Acquire) {
            return Err(Error::PeerClosed);
        }
        self.pair.signals[self.peer()].set(mask, bits);
        Ok(())
    }
    /// How many messages the other end has read, ever, and how many this end has written that it hasn't.
    pub fn progress(&self) -> (u32, usize) {
        self.pair.sides[self.peer()].update_one(|s| (s.read, s.queue.len()))
    }
    pub fn signals(&self) -> Arc<crate::events::Signals> {
        self.pair.signals[self.side].clone()
    }

    fn peer(&self) -> usize {
        1 - self.side
    }

    /// Whether the other end has gone.
    pub fn peer_closed(&self) -> bool {
        self.pair.closed[self.peer()].load(Ordering::Acquire)
    }

    pub fn write(&self, mut m: Message) -> Result<(), (Error, Message)> {
        if let Err(error) = m.fund(crate::account::current()) {
            return Err((error, m));
        }
        let moved = m.origin != MessageOrigin::Forwarded && m.handles.iter().any(traced);
        let graph = self.pair.caller.is_none().then(|| GRAPH.lock());
        let mut m = Some(m);
        let bound = self.pair.sides[self.peer()].update_one(|s| {
            // Serialize the close check with draining this queue in Drop. Otherwise a
            // writer can enqueue handles after the last reader has drained it.
            if self.pair.closed[self.peer()].load(Ordering::Acquire) {
                return Err(Error::PeerClosed);
            }
            if s.queue.len() >= CHANNEL_DEPTH {
                return Err(Error::ShouldWait);
            }
            s.queue.try_reserve(1).map_err(|_| Error::NoMemory)?;
            queued(m.as_ref().unwrap(), true);
            s.queue.push_back(m.take().unwrap());
            self.pair.signals[self.peer()]
                .set(dross_abi::event::READABLE, dross_abi::event::READABLE);
            if s.queue.len() == CHANNEL_DEPTH {
                self.pair.signals[self.side].set(dross_abi::event::WRITABLE, 0);
            }
            Ok(s.bound.clone())
        });
        drop(graph);
        match bound {
            Ok(Some((n, bits))) => n.signal(bits),
            Ok(None) => {}
            Err(e) => return Err((e, m.unwrap())),
        }
        if moved {
            EDGES_CHANGED.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Takes the next message if it fits in `max_bytes` and `max_handles`.
    pub fn read(
        &self,
        max_bytes: usize,
        max_handles: usize,
        deadline_ticks: u64,
    ) -> Result<Message, ReadError> {
        let closed = &self.pair.closed[self.peer()];
        let cell = &self.pair.sides[self.side];
        // A write wakes one reader, which may leave more than it takes.
        let mut more = false;
        let take = |s: &mut Side| match s.queue.front() {
            Some(m) if m.bytes.len() - m.byte_offset > max_bytes || m.handles.len() > max_handles => {
                more = true;
                Some(Err(ReadError::TooSmall(m.bytes.len() - m.byte_offset, m.handles.len())))
            }
            Some(_) => {
                let mut message = s.queue.pop_front().unwrap();
                queued(&message, false);
                if message.byte_offset != 0 {
                    message.bytes.drain(..message.byte_offset);
                    message.byte_offset = 0;
                }
                s.read = s.read.wrapping_add(1);
                if s.queue.is_empty() {
                    s.queue = VecDeque::new();
                    self.pair.signals[self.side].set(dross_abi::event::READABLE, 0);
                } else {
                    more = true;
                }
                if !self.pair.closed[self.peer()].load(Ordering::Acquire) {
                    self.pair.signals[self.peer()]
                        .set(dross_abi::event::WRITABLE, dross_abi::event::WRITABLE);
                }
                Some(Ok(message))
            }
            None if closed.load(Ordering::Acquire) => Some(Err(ReadError::PeerClosed)),
            None => None,
        };
        let r = if self.pair.caller.is_some() {
            cell.wait(deadline_ticks, take)
        } else {
            cell.wait_serialized(deadline_ticks, true, &GRAPH, take)
        };
        if more {
            cell.update_one(|_| ());
        }
        match r {
            Ok(r) => r,
            Err(e) => Err(ReadError::Wait(e)),
        }
    }

    /// Puts back what `read` or `read_bytes` took when the reader couldn't take delivery (another thread unmapped
    /// its buffer), as the next thing this end reads. `whole`: it ended a message, which then counted as read.
    pub fn unread(&self, m: Message, whole: bool) {
        let graph = self.pair.caller.is_none().then(|| GRAPH.lock());
        let mut m = Some(m);
        self.pair.sides[self.side].update_one(|s| {
            if s.queue.try_reserve(1).is_ok() {
                queued(m.as_ref().unwrap(), true);
                s.queue.push_front(m.take().unwrap());
                if whole {
                    s.read = s.read.wrapping_sub(1);
                }
                self.pair.signals[self.side].set(dross_abi::event::READABLE, dross_abi::event::READABLE);
            }
        });
        drop(graph);
        // Without memory even for that, it goes as it would have.
        drop(m);
    }

    /// Read one prefix without losing the rest of a data message. The cursor is
    /// kernel-owned: cloned readers cannot strand bytes in a task-local buffer.
    /// Also says whether the prefix ended its message.
    pub fn read_bytes(&self, maximum: usize, deadline_ticks: u64) -> Result<(Message, bool), ByteReadError> {
        let cell = &self.pair.sides[self.side];
        let mut more = false;
        let mut consumed = None;
        let take = |s: &mut Side| {
            let Some(front) = s.queue.front_mut() else {
                return self.peer_closed().then_some(Err(ByteReadError::Operation(Error::PeerClosed)));
            };
            if !front.handles.is_empty() {
                more = true;
                return Some(Err(ByteReadError::Operation(Error::WrongType)));
            }
            let count = maximum.min(front.bytes.len() - front.byte_offset);
            let mut chunk = Message::new(Vec::new(), Vec::new());
            if chunk.bytes.try_reserve_exact(count).is_err() {
                more = true;
                return Some(Err(ByteReadError::Operation(Error::NoMemory)));
            }
            if let Err(error) = chunk.fund(crate::account::current()) {
                more = true;
                return Some(Err(ByteReadError::Operation(error)));
            }
            chunk.bytes.extend_from_slice(&front.bytes[front.byte_offset..front.byte_offset + count]);
            front.byte_offset += count;
            if front.byte_offset == front.bytes.len() {
                // Release sender storage outside the queue/ownership locks.
                consumed = s.queue.pop_front();
                s.read = s.read.wrapping_add(1);
                if !self.peer_closed() {
                    self.pair.signals[self.peer()].set(dross_abi::event::WRITABLE, dross_abi::event::WRITABLE);
                }
            }
            more = !s.queue.is_empty();
            if !more {
                s.queue = VecDeque::new();
                self.pair.signals[self.side].set(dross_abi::event::READABLE, 0);
            }
            Some(Ok((chunk, consumed.is_some())))
        };
        let result = if self.pair.caller.is_some() {
            cell.wait(deadline_ticks, take)
        } else {
            cell.wait_serialized(deadline_ticks, true, &GRAPH, take)
        };
        drop(consumed);
        if more { cell.update_one(|_| ()); }
        result.map_err(ByteReadError::Wait)?
    }

    /// Signals `bits` on `n` whenever a message arrives at this end or the peer closes (now too, if one waits).
    pub fn bind(&self, n: Arc<Notification>, bits: u64) {
        let pending = self.pair.sides[self.side].with(|s| {
            s.bound = Some((n.clone(), bits));
            !s.queue.is_empty()
        });
        if pending || self.pair.closed[self.peer()].load(Ordering::Acquire) {
            n.signal(bits);
        }
    }
}

impl Drop for ChannelEnd {
    fn drop(&mut self) {
        // Messages still queued here go (with their handles) outside the lock.
        let graph = self.pair.caller.is_none().then(|| GRAPH.lock());
        let (left, own_binding) = self.pair.sides[self.side].with(|s| {
            self.pair.closed[self.side].store(true, Ordering::Release);
            self.pair.signals[self.peer()].set(
                dross_abi::event::PEER_CLOSED | dross_abi::event::WRITABLE,
                dross_abi::event::PEER_CLOSED,
            );
            // Nothing can reach this end now, and the peer may stay open for a long time.
            let left = core::mem::take(&mut s.queue);
            left.iter().for_each(|m| queued(m, false));
            (left, s.bound.take())
        });
        drop(own_binding);
        drop(graph);
        if left.iter().any(|m| m.handles.iter().any(traced)) {
            request_collection();
        }
        drop(left);
        let bound = self.pair.sides[self.peer()].update(|s| s.bound.clone());
        if let Some((n, bits)) = bound {
            n.signal(bits);
        }
    }
}

/// Trace queued native channel capabilities. A reference outside channel queues
/// (including an in-flight operation) roots an endpoint. Only that endpoint's
/// receive queue is reachable; holding its peer cannot recover a self-queued end.
/// Scratch allocation failure leaves all queues intact.
static COLLECTION_REQUESTED: AtomicBool = AtomicBool::new(false);
static COLLECTING: AtomicBool = AtomicBool::new(false);
/// A message queued a capability the collector follows since the last close.
static EDGES_CHANGED: AtomicBool = AtomicBool::new(false);
fn traced(entry: &Entry) -> bool {
    match &entry.object {
        Object::Channel(_) | Object::Process(_) => true,
        Object::Memory(memory) => memory.has_children(),
        _ => false,
    }
}
/// When the oldest unserved request was made, and when the last collection began (ns; 0 for none).
static REQUESTED_AT: AtomicU64 = AtomicU64::new(0);
static LAST_COLLECTION: AtomicU64 = AtomicU64::new(0);
/// Updated as each collection ends, for closes waiting for it.
static COLLECTION_DONE: WaitCell<()> = WaitCell::new(());
/// Requests are served together, by an idle CPU, at most once in this long: a trace locks every channel in the
/// system, and a program that keeps asking for one must not be able to keep them locked.
const COLLECT_INTERVAL_NS: u64 = 10_000_000;
/// Unless no CPU has gone idle for this long since the request: then the next return to user mode serves it.
const STARVED_NS: u64 = 100_000_000;
/// Something dropped references a cycle could have run through: a collection is due.
pub fn request_collection() {
    let _ = REQUESTED_AT.compare_exchange(0, crate::time::now_ns().max(1), Ordering::AcqRel, Ordering::Relaxed);
    COLLECTION_REQUESTED.store(true, Ordering::Release);
}
/// When a requested collection may run (ns), if one is wanted and none is running.
pub fn collection_due() -> Option<u64> {
    if !COLLECTION_REQUESTED.load(Ordering::Acquire) || COLLECTING.load(Ordering::Acquire) {
        return None;
    }
    Some(LAST_COLLECTION.load(Ordering::Relaxed).saturating_add(COLLECT_INTERVAL_NS))
}
/// For an idle CPU: collects if a collection is due now.
pub fn collect_idle() -> usize {
    match collection_due() {
        Some(due) if crate::time::now_ns() >= due => collect_cycles(),
        _ => 0,
    }
}
/// Every cycle passes through a queued channel or composed memory, and only the
/// loss of an outside reference can orphan one. A trace visits every channel in
/// the system, too much for the closes that cannot do either: results/unixd-perf-20261105.
/// The request is served before the closing system call returns.
pub fn closing(entry: &Entry) {
    let orphans = match &entry.object {
        // A dup closed beside its twin doesn't qualify: only an end something else keeps can be left to a cycle.
        Object::Channel(end) => end.held.load(Ordering::Relaxed) != 0,
        Object::Memory(memory) => memory.has_children(),
        // One that never ran can hold handles (and a supervisor) leading back to it.
        Object::Process(process) => Arc::strong_count(process) == 1 || process.unstarted(),
        Object::Thread(thread) => Arc::strong_count(thread) == 1,
        Object::Execution(_)
        | Object::Charge(_)
        | Object::Notification(_)
        | Object::Account(_)
        | Object::Resource(_) => false,
        _ => true,
    };
    if EDGES_CHANGED.swap(false, Ordering::AcqRel) || orphans {
        request_collection();
    }
}
/// For the way back to user mode: collects only a request no idle CPU has served for `STARVED_NS`.
pub fn reap_deferred() -> usize {
    let Some(due) = collection_due() else { return 0 };
    let now = crate::time::now_ns();
    let asked = REQUESTED_AT.load(Ordering::Relaxed);
    if now >= due && asked != 0 && now.saturating_sub(asked) >= STARVED_NS { collect_cycles() } else { 0 }
}
pub fn collect_cycles() -> usize {
    try_collect_cycles().map_or(0, |(count, _)| count)
}
/// A collection holds every channel it found until it ends, so closing the last handle during one leaves the channel to
/// its end: until then the peer sees no close, and what it charged stays charged. Whoever closed one can go on to look
/// at either (a program's next system call, on the machines this was seen on: results/selfhost-perf/selftest-loop), so
/// the close waits. Reply channels of forwarded calls are in no collection. The caller holds no lock.
pub fn closed(was_collected_channel: bool) {
    if !was_collected_channel {
        return;
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    // Killed: then the thread is leaving anyway.
    let _ = COLLECTION_DONE.wait(u64::MAX, |_| (!COLLECTING.load(Ordering::SeqCst)).then_some(()));
}
/// Whether a collection could hold this handle's channel.
pub fn collected(entry: &Entry) -> bool {
    matches!(&entry.object, Object::Channel(end) if end.pair.caller.is_none())
}
/// As `collect_cycles`, after any collection already running, which may not have seen what the caller just did, and
/// again if the graph was busy, so that one trace begun after this call has finished when it returns.
pub fn collect_cycles_settled() -> usize {
    let mut total = 0;
    loop {
        match try_collect_cycles() {
            Some((count, true)) => return total + count,
            Some((count, false)) => {
                total += count;
                // The graph lock is held only briefly.
                if crate::sched::sleep_ns(20_000).is_err() {
                    return total;
                }
            }
            None => {
                if COLLECTION_DONE.wait(u64::MAX, |_| (!COLLECTING.load(Ordering::SeqCst)).then_some(())).is_err() {
                    return total;
                }
            }
        }
    }
}
/// How many messages it reclaimed and whether the last pass traced; None if another CPU is collecting.
fn try_collect_cycles() -> Option<(usize, bool)> {
    COLLECTION_REQUESTED.store(true, Ordering::Release);
    if COLLECTING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }
    LAST_COLLECTION.store(crate::time::now_ns(), Ordering::Relaxed);
    let mut count = 0;
    let mut traced = false;
    for _ in 0..2 {
        REQUESTED_AT.store(0, Ordering::Relaxed);
        COLLECTION_REQUESTED.store(false, Ordering::Release);
        traced = false;
        count += collect_once(&mut traced);
        if !COLLECTION_REQUESTED.load(Ordering::Acquire) {
            break;
        }
    }
    COLLECTING.store(false, Ordering::Release);
    COLLECTION_DONE.wake_all_and_reclaim();
    Some((count, traced))
}
fn collect_once(traced: &mut bool) -> usize {
    struct Node {
        pair: Arc<Pair>,
        ends: [Option<Arc<ChannelEnd>>; 2],
        incoming: [usize; 2],
        marked: [bool; 2],
    }
    struct MemoryNode {
        memory: Arc<crate::memory::Memory>,
        incoming: usize,
        marked: bool,
    }
    // Collector scratch is bounded. On overflow, keep all queues intact.
    const MAX_MEMORIES: usize = 4096;
    const MAX_MEMORY_EDGES: usize = 65536;
    fn memory_id(
        memories: &mut Vec<MemoryNode>,
        pointers: &mut Vec<(usize, usize)>,
        memory: &Arc<crate::memory::Memory>,
    ) -> Result<usize, ()> {
        let pointer = Arc::as_ptr(memory) as usize;
        let position = match pointers.binary_search_by_key(&pointer, |&(p, _)| p) {
            Ok(position) => return Ok(pointers[position].1),
            Err(position) => position,
        };
        if memories.len() == MAX_MEMORIES {
            return Err(());
        }
        memories.try_reserve(1).map_err(|_| ())?;
        pointers.try_reserve(1).map_err(|_| ())?;
        let id = memories.len();
        pointers.insert(position, (pointer, id));
        memories.push(MemoryNode {
            memory: memory.clone(),
            incoming: 0,
            marked: false,
        });
        Ok(id)
    }
    // Snapshots outlive GRAPH even on allocation failure: dropping a Memory
    // can close one of its lease/pager channels and acquire GRAPH again.
    let mut nodes: Vec<Node> = Vec::new();
    let mut memories: Vec<MemoryNode> = Vec::new();
    let mut drained: Vec<VecDeque<Message>> = Vec::new();
    let Some(graph) = GRAPH.try_lock() else {
        request_collection();
        return 0;
    };
    *traced = true;
    {
        let mut registry = PAIRS.lock();
        registry.retain(|p| p.strong_count() != 0);
        if nodes.try_reserve_exact(registry.len()).is_err() {
            return 0;
        }
        for weak in registry.iter() {
            if let Some(pair) = weak.upgrade() {
                let ends = {
                    let ends = pair.ends.lock();
                    [ends[0].upgrade(), ends[1].upgrade()]
                };
                nodes.push(Node {
                    pair,
                    ends,
                    incoming: [0; 2],
                    marked: [false; 2],
                });
            }
        }
    }
    // Processes without a thread can only be reached through handles. Each whose handle table and supervisor
    // link are free is frozen (both locks held) until the trace ends, so that what it holds is an edge like a
    // queued handle; a busy one counts as reached from outside. Locks are only tried: writers take them before
    // GRAPH.
    let mut processes: Vec<Arc<crate::process::Process>> = Vec::new();
    if crate::process::Process::threadless(&mut processes).is_err() {
        return 0;
    }
    processes.sort_unstable_by_key(|p| Arc::as_ptr(p) as usize);
    let mut frozen = Vec::new();
    let mut process_marked = Vec::new();
    let mut process_incoming = Vec::new();
    if frozen.try_reserve_exact(processes.len()).is_err()
        || process_marked.try_reserve_exact(processes.len()).is_err()
        || process_incoming.try_reserve_exact(processes.len()).is_err()
    {
        return 0;
    }
    for process in &processes {
        let locks = match (process.handles.try_lock(), process.supervisor.try_lock()) {
            (Some(handles), Some(supervisor)) => Some((handles, supervisor)),
            _ => None,
        };
        // Not frozen: a root, so never cleared, and what it holds is never counted.
        process_marked.push(locks.is_none());
        process_incoming.push(0usize);
        frozen.push(locks);
    }
    let find_process = |process: &Arc<crate::process::Process>| {
        processes
            .binary_search_by_key(&(Arc::as_ptr(process) as usize), |p| Arc::as_ptr(p) as usize)
            .ok()
            .filter(|&i| frozen[i].is_some())
    };
    let mut pointers = Vec::new();
    let mut memory_pointers = Vec::new();
    let mut work = Vec::new();
    if pointers.try_reserve_exact(nodes.len() * 2).is_err()
        || drained.try_reserve_exact(nodes.len() * 2).is_err()
    {
        return 0;
    }
    for (index, node) in nodes.iter().enumerate() {
        for side in 0..2 {
            if let Some(end) = &node.ends[side] {
                pointers.push((Arc::as_ptr(end) as usize, index * 2 + side));
            }
        }
    }
    pointers.sort_unstable_by_key(|&(pointer, _)| pointer);
    let find = |end: &Arc<ChannelEnd>| {
        pointers
            .binary_search_by_key(&(Arc::as_ptr(end) as usize), |&(pointer, _)| pointer)
            .ok()
            .map(|i| pointers[i].1)
    };
    let failed = core::cell::Cell::new(false);
    let edges = core::cell::Cell::new(0usize);
    let edge = || {
        let count = edges.get() + 1;
        edges.set(count);
        if count > MAX_MEMORY_EDGES {
            failed.set(true);
            false
        } else {
            true
        }
    };
    for index in 0..nodes.len() {
        for side in 0..2 {
            let pair = nodes[index].pair.clone();
            pair.sides[side].with(|state| {
                for message in &state.queue {
                    for entry in &message.handles {
                        match &entry.object {
                            Object::Channel(end) => {
                                if let Some(id) = find(end) {
                                    nodes[id / 2].incoming[id % 2] += 1;
                                }
                            }
                            Object::Memory(memory) if edge() => {
                                match memory_id(&mut memories, &mut memory_pointers, memory) {
                                    Ok(id) => memories[id].incoming += 1,
                                    Err(()) => failed.set(true),
                                }
                            }
                            Object::Process(process) => {
                                if let Some(id) = find_process(process) {
                                    process_incoming[id] += 1;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });
            if failed.get() {
                return 0;
            }
        }
    }
    // What frozen processes hold: their handles and supervisor channel.
    for index in 0..processes.len() {
        let Some((handles, supervisor)) = &frozen[index] else { continue };
        for entry in handles.entries() {
            match &entry.object {
                Object::Channel(end) => {
                    if let Some(id) = find(end) {
                        nodes[id / 2].incoming[id % 2] += 1;
                    }
                }
                Object::Memory(memory) if edge() => match memory_id(&mut memories, &mut memory_pointers, memory) {
                    Ok(id) => memories[id].incoming += 1,
                    Err(()) => failed.set(true),
                },
                Object::Process(process) => {
                    if let Some(id) = find_process(process) {
                        process_incoming[id] += 1;
                    }
                }
                _ => {}
            }
        }
        if let Some(link) = supervisor.as_ref() {
            if let Some(id) = find(&link.endpoint) {
                nodes[id / 2].incoming[id % 2] += 1;
            }
        }
        if failed.get() {
            return 0;
        }
    }
    // Count each immutable Memory edge once, regardless of duplicate paths.
    // External mappings/handles remain roots through their extra strong refs.
    let mut index = 0;
    while index < memories.len() {
        let source = memories[index].memory.clone();
        source.visit_children(
            |memory| {
                if edge() {
                    match memory_id(&mut memories, &mut memory_pointers, memory) {
                        Ok(id) => memories[id].incoming += 1,
                        Err(()) => failed.set(true),
                    }
                }
            },
            |end| {
                if edge() {
                    if let Some(id) = find(end) {
                        nodes[id / 2].incoming[id % 2] += 1;
                    }
                }
            },
        );
        drop(source);
        if failed.get() {
            return 0;
        }
        index += 1;
    }
    let find_memory = |memory: &Arc<crate::memory::Memory>| {
        let position = memory_pointers
            .binary_search_by_key(&(Arc::as_ptr(memory) as usize), |&(pointer, _)| pointer)
            .unwrap();
        memory_pointers[position].1
    };
    let channel_count = nodes.len() * 2;
    let process_base = channel_count + memories.len();
    let mut released = Vec::new();
    if work
        .try_reserve_exact(process_base + processes.len())
        .is_err()
        || released.try_reserve_exact(processes.len()).is_err()
    {
        return 0;
    }
    for (index, node) in nodes.iter_mut().enumerate() {
        for side in 0..2 {
            if node.ends[side]
                .as_ref()
                .is_some_and(|end| Arc::strong_count(end) > node.incoming[side] + 1)
            {
                node.marked[side] = true;
                work.push(index * 2 + side);
            }
        }
    }
    for (index, node) in memories.iter_mut().enumerate() {
        if Arc::strong_count(&node.memory) > node.incoming + 1 {
            node.marked = true;
            work.push(channel_count + index);
        }
    }
    for index in 0..processes.len() {
        if frozen[index].is_some() && Arc::strong_count(&processes[index]) > process_incoming[index] + 1 {
            process_marked[index] = true;
            work.push(process_base + index);
        }
    }
    while let Some(id) = work.pop() {
        if id >= process_base {
            let (handles, supervisor) = frozen[id - process_base].as_ref().unwrap();
            for object in handles.entries().map(|e| &e.object) {
                match object {
                    Object::Channel(end) => {
                        if let Some(next) = find(end) {
                            if !nodes[next / 2].marked[next % 2] {
                                nodes[next / 2].marked[next % 2] = true;
                                work.push(next);
                            }
                        }
                    }
                    Object::Memory(memory) => {
                        let next = find_memory(memory);
                        if !memories[next].marked {
                            memories[next].marked = true;
                            work.push(channel_count + next);
                        }
                    }
                    Object::Process(process) => {
                        if let Some(next) = find_process(process) {
                            if !process_marked[next] {
                                process_marked[next] = true;
                                work.push(process_base + next);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some(next) = supervisor.as_ref().and_then(|link| find(&link.endpoint)) {
                if !nodes[next / 2].marked[next % 2] {
                    nodes[next / 2].marked[next % 2] = true;
                    work.push(next);
                }
            }
        } else if id < channel_count {
            let pair = nodes[id / 2].pair.clone();
            pair.sides[id % 2].with(|state| {
                for message in &state.queue {
                    for entry in &message.handles {
                        match &entry.object {
                            Object::Channel(end) => {
                                if let Some(next) = find(end) {
                                    if !nodes[next / 2].marked[next % 2] {
                                        nodes[next / 2].marked[next % 2] = true;
                                        work.push(next);
                                    }
                                }
                            }
                            Object::Memory(memory) => {
                                let next = find_memory(memory);
                                if !memories[next].marked {
                                    memories[next].marked = true;
                                    work.push(channel_count + next);
                                }
                            }
                            Object::Process(process) => {
                                if let Some(next) = find_process(process) {
                                    if !process_marked[next] {
                                        process_marked[next] = true;
                                        work.push(process_base + next);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            });
        } else {
            let source = memories[id - channel_count].memory.clone();
            let pending = core::cell::RefCell::new(&mut work);
            source.visit_children(
                |memory| {
                    let next = find_memory(memory);
                    if !memories[next].marked {
                        memories[next].marked = true;
                        pending.borrow_mut().push(channel_count + next);
                    }
                },
                |end| {
                    if let Some(next) = find(end) {
                        if !nodes[next / 2].marked[next % 2] {
                            nodes[next / 2].marked[next % 2] = true;
                            pending.borrow_mut().push(next);
                        }
                    }
                },
            );
        }
    }
    let mut count = 0;
    for node in &nodes {
        for side in 0..2 {
            if !node.marked[side] {
                let queue = node.pair.sides[side].with(|state| core::mem::take(&mut state.queue));
                queue.iter().for_each(|m| queued(m, false));
                if !queue.is_empty() {
                    count += queue.len();
                    drained.push(queue);
                    node.pair.signals[side].set(dross_abi::event::READABLE, 0);
                    if !node.pair.closed[side].load(Ordering::Acquire) {
                        node.pair.signals[1 - side]
                            .set(dross_abi::event::WRITABLE, dross_abi::event::WRITABLE);
                    }
                }
            }
        }
    }
    // Nothing reached a frozen process that isn't marked, and nothing can reach it now: what it holds goes.
    for (index, locks) in frozen.iter_mut().enumerate() {
        if let Some((handles, supervisor)) = locks.as_mut().filter(|_| !process_marked[index]) {
            if handles.entries().next().is_some() || supervisor.is_some() {
                count += 1;
                let supervisor = supervisor.take();
                if let Some(link) = &supervisor {
                    link.endpoint.release();
                }
                released.push((handles.clear(), supervisor));
            }
        }
    }
    drop(frozen);
    drop(graph);
    drop(drained);
    drop(released);
    drop(memories);
    drop(nodes);
    drop(processes);
    {
        let mut registry = PAIRS.lock();
        registry.retain(|p| p.strong_count() != 0);
        if registry.is_empty() {
            *registry = Vec::new();
        } else if registry.capacity() > 64 && registry.capacity() > registry.len() * 4 {
            let mut compact = Vec::new();
            if compact.try_reserve_exact(registry.len()).is_ok() {
                compact.extend(registry.iter().cloned());
                *registry = compact;
            }
        }
    }
    count
}

/// A static collector cell must not retain storage after its last wake, even
/// when the first contended close happens after a workload's warmup.
#[cfg(feature = "audit-test")]
pub fn audit_collection_wait_storage() {
    struct WakeCount(core::sync::atomic::AtomicUsize);
    impl sched::Waiter for WakeCount {
        fn notify(self: Arc<Self>) { self.0.fetch_add(1, Ordering::Relaxed); }
    }
    collect_cycles();
    let count = Arc::new(WakeCount(core::sync::atomic::AtomicUsize::new(0)));
    let waiter: Arc<dyn sched::Waiter> = count.clone();
    let before = crate::heap::stats().1;
    for registrations in [1, 5, 17] {
        for _ in 0..registrations {
            assert_eq!(COLLECTION_DONE.poll(&waiter, |_| 0), 0);
        }
        collect_cycles();
        assert_eq!(count.0.swap(0, Ordering::Relaxed), registrations);
        assert_eq!(crate::heap::stats().1, before);
        // A killed/timeout caller can unregister before collection ends.
        for _ in 0..registrations {
            assert_eq!(COLLECTION_DONE.poll(&waiter, |_| 0), 0);
        }
        COLLECTION_DONE.unregister(&waiter);
        collect_cycles();
        assert_eq!(count.0.load(Ordering::Relaxed), 0);
        assert_eq!(crate::heap::stats().1, before);
    }
    crate::println!("ipc: collector wait storage reclaimed after wake and cancellation");
}

#[cfg(feature = "audit-test")]
fn audit_wait_storage() {
    struct WakeCount(core::sync::atomic::AtomicUsize);
    impl sched::Waiter for WakeCount {
        fn notify(self: Arc<Self>) { self.0.fetch_add(1, Ordering::Relaxed); }
    }
    let account = crate::account::current();
    let used = account.stats()[0];
    let heap_used = || crate::heap::stats().1;
    let pair_account = crate::account::Account::new(1024);
    // Failure of either receive-list reservation cannot publish a partial pair
    // or retain its charge, first list, or registry capacity.
    for fail_after in 0..2 {
        let heap_before = heap_used();
        let registry_before = { let pairs = PAIRS.lock(); (pairs.len(), pairs.capacity()) };
        sched::audit_fail_waiter_reservation(fail_after);
        let result = ChannelEnd::try_pair_in(pair_account.clone());
        sched::audit_fail_waiter_reservation(-1);
        assert!(matches!(result, Err(Error::NoMemory)));
        assert_eq!(pair_account.stats()[0], 0);
        assert_eq!(heap_used(), heap_before);
        assert_eq!({ let pairs = PAIRS.lock(); (pairs.len(), pairs.capacity()) }, registry_before);
    }
    let heap_before = heap_used();
    sched::audit_fail_waiter_reservation(0);
    let result = Notification::new();
    sched::audit_fail_waiter_reservation(-1);
    assert!(matches!(result, Err(Error::NoMemory)));
    assert_eq!(account.stats()[0], used);
    assert_eq!(heap_used(), heap_before);

    let count = Arc::new(WakeCount(core::sync::atomic::AtomicUsize::new(0)));
    let waiter: Arc<dyn sched::Waiter> = count.clone();
    {
        let heap_before = heap_used();
        let notification = Notification::new().unwrap();
        // The 4096-byte owner reservation covers the actual dynamic storage,
        // plus its outer object and Arc header when placed in a capability.
        assert!(heap_used() - heap_before + core::mem::size_of::<Notification>() as u64 + 16 <= 4096);
        let owner_heap = heap_used();
        for _ in 0..8 {
            assert_eq!(notification.poll(&waiter), 0);
            notification.unpoll(&waiter);
            assert_eq!(heap_used(), owner_heap);
            assert_eq!(notification.poll(&waiter), 0);
            notification.signal(1);
            assert_eq!(notification.wait(0), Ok(1));
            assert_eq!(heap_used(), owner_heap);
        }
    }
    assert_eq!(account.stats()[0], used);
    {
        let heap_before = heap_used();
        let registry_before = PAIRS.lock().capacity();
        let (left, right) = ChannelEnd::try_pair_in(pair_account.clone()).unwrap();
        let registry_bytes = (PAIRS.lock().capacity() - registry_before) * core::mem::size_of::<Weak<Pair>>();
        // Registry growth is shared metadata; all pair-owned allocations,
        // including both preallocated receive lists, fit the existing charge.
        assert!(heap_used() - heap_before - registry_bytes as u64 <= 1024);
        assert_eq!(pair_account.stats()[0], 1024);
        let owner_heap = heap_used();
        for (sender, receiver) in [(&left, &right), (&right, &left)] {
            for _ in 0..8 {
                // Reply queued before a read: no waiter registration occurs.
                sender.write(Message::new(Vec::new(), Vec::new())).unwrap_or_else(|_| panic!("queue ready reply"));
                drop(receiver.read(0, 0, 0).unwrap_or_else(|_| panic!("read reply")));
                assert_eq!(heap_used(), owner_heap);
                // Read registered before a reply: exercise the same receive
                // WaitCell list and delivery wakeup as a blocked CAPTURE read.
                assert_eq!(receiver.pair.sides[receiver.side].poll(&waiter, |_| 0), 0);
                sender.write(Message::new(Vec::new(), Vec::new())).unwrap_or_else(|_| panic!("queue waited reply"));
                drop(receiver.read(0, 0, 0).unwrap_or_else(|_| panic!("read reply")));
                assert_eq!(heap_used(), owner_heap);
                // A timeout/cancellation must retain exactly the same footprint.
                assert_eq!(receiver.pair.sides[receiver.side].poll(&waiter, |_| 0), 0);
                receiver.pair.sides[receiver.side].unregister(&waiter);
                assert_eq!(heap_used(), owner_heap);
            }
        }
    }
    collect_cycles();
    assert_eq!(pair_account.stats()[0], 0);
    assert_eq!(account.stats()[0], used);
    assert_eq!(count.0.load(Ordering::Relaxed), 24);
    crate::println!("ipc: owner-funded waiter allocation failures and wait-history footprints passed");
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    audit_collection_wait_storage();
    audit_wait_storage();
    use crate::memory::Memory;
    let account = crate::account::current();
    let baseline = account.stats()[0];
    let sponsor = crate::account::Account::new(4096);
    {
        let funded = Message::funded(alloc::vec![0; 32], Vec::new(), sponsor.clone()).unwrap();
        assert_eq!(
            sponsor.stats()[0],
            (core::mem::size_of::<Message>() + funded.bytes.capacity()) as u64
        );
    }
    assert_eq!(sponsor.stats()[0], 0);
    let denied = crate::account::Account::new(0);
    assert!(Message::funded(Vec::new(), Vec::new(), denied.clone()).is_err());
    assert_eq!(denied.stats()[0], 0);
    // A queued Memory owns its receiver through a lease. Wrapping the Memory
    // in both Slice and View must not hide this otherwise orphaned cycle.
    let (receiver, sender) = ChannelEnd::try_pair().unwrap();
    let weak_receiver = Arc::downgrade(&receiver);
    let backing = Arc::new(Memory::module(0, 4096));
    let leased = Arc::new(Memory::composed(alloc::vec![backing], Some(receiver.clone())).unwrap());
    let slice = Arc::new(Memory::sliced(leased, 0, 4096).unwrap());
    let memory = Arc::new(Memory::composed(alloc::vec![slice], None).unwrap());
    let weak_memory = Arc::downgrade(&memory);
    sender
        .write(Message::new(
            Vec::new(),
            alloc::vec![Entry::new(Object::Memory(memory))],
        ))
        .unwrap_or_else(|_| panic!("queue lease cycle"));
    drop(receiver);
    drop(sender);
    assert!(collect_cycles() >= 1);
    assert!(weak_receiver.upgrade().is_none());
    assert!(weak_memory.upgrade().is_none());

    // An externally held Memory is a real root, even when the same object
    // occurs repeatedly in queues and as a View child.
    let (receiver, sender) = ChannelEnd::try_pair().unwrap();
    let weak_receiver = Arc::downgrade(&receiver);
    let backing = Arc::new(Memory::module(0, 4096));
    let memory = Arc::new(Memory::composed(alloc::vec![backing], Some(receiver.clone())).unwrap());
    let view =
        Arc::new(Memory::composed(alloc::vec![memory.clone(), memory.clone()], None).unwrap());
    sender
        .write(Message::new(
            Vec::new(),
            alloc::vec![
                Entry::new(Object::Memory(memory.clone())),
                Entry::new(Object::Memory(view))
            ],
        ))
        .unwrap_or_else(|_| panic!("queue rooted lease"));
    drop(receiver);
    drop(sender);
    collect_cycles();
    let root = weak_receiver
        .upgrade()
        .expect("external memory roots receiver");
    assert_eq!(
        root.pair.sides[root.side].with(|state| state.queue.len()),
        1
    );
    drop(root);
    drop(memory);
    assert!(collect_cycles() >= 1);
    assert!(weak_receiver.upgrade().is_none());

    // Pager ownership is another Memory->Channel edge, with no resident frame
    // required to construct or reclaim this cycle.
    let (pager, sender) = ChannelEnd::try_pair().unwrap();
    let weak_pager = Arc::downgrade(&pager);
    let paged = Arc::new(Memory::paged(4096, pager.clone(), 7, crate::account::current()).unwrap());
    sender
        .write(Message::new(
            Vec::new(),
            alloc::vec![Entry::new(Object::Memory(paged))],
        ))
        .unwrap_or_else(|_| panic!("queue pager cycle"));
    drop(pager);
    drop(sender);
    assert!(collect_cycles() >= 1);
    assert!(weak_pager.upgrade().is_none());
    assert_eq!(account.stats()[0], baseline);
    crate::println!("ipc: memory lease/view/pager cycles and external roots passed");
}
