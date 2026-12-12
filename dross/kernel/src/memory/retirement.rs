//! Retirement of exclusively owned ordinary frame arrays. Publication is O(1)
//! and allocation-free; only explicit lock-free kernel safe points drain it.
//! This adds no translation invalidation or device-quiescence authority: the
//! last Memory reference must already be unreachable under those old rules.
use crate::account::Charge;
use alloc::{boxed::Box, vec::Vec};
use core::{alloc::Layout, ptr, sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering}};
use dross_abi::Error;
use spin::Mutex;

const SLOTS_PER_BATCH: usize = 256;
struct Node {
    next: AtomicPtr<Node>,
    /// Page states (`memory::resident`): a frame each, or a page reclaim stored.
    frames: Vec<core::sync::atomic::AtomicU64>,
    sequence: u64,
    initial_slots: usize,
    charge: Option<Charge>,
    metadata: Option<Charge>,
}
/// Reserved before any owned frame is acquired. No failure cleanup needs to
/// allocate a queue entry. Empty reserves may be destroyed normally.
pub(super) struct Reserve(Box<Node>);
impl Reserve {
    pub(super) fn new() -> Result<Self, Error> {
        // SAFETY: the fixed nonzero layout is a Box allocation. Null is handled
        // before initialization; the matching Box owns its original layout.
        let raw = unsafe { alloc::alloc::alloc(Layout::new::<Node>()) as *mut Node };
        let raw = if raw.is_null() && pending() {
            // A failed fixed-header allocation must not report false OOM while
            // old owned frames can be synchronously reclaimed. No window here.
            pressure_finish();
            unsafe { alloc::alloc::alloc(Layout::new::<Node>()) as *mut Node }
        } else { raw };
        if raw.is_null() { return Err(Error::NoMemory); }
        unsafe {
            raw.write(Node { next: AtomicPtr::new(ptr::null_mut()), frames: Vec::new(), sequence: 0, initial_slots: 0, charge: None, metadata: None });
            Ok(Self(Box::from_raw(raw)))
        }
    }
    pub(super) fn retire(mut self, frames: Vec<core::sync::atomic::AtomicU64>, charge: Option<Charge>, metadata: Option<Charge>) {
        self.0.frames = frames;
        self.0.charge = charge;
        self.0.metadata = metadata;
        // Before the first return-to-user boundary preserve boot/audit cleanup.
        // No actuator epoch can be owned by a user before this one-way phase.
        if !READY.load(Ordering::Acquire) {
            for state in self.0.frames.drain(..) { super::reclaim::release(state.into_inner()); }
            drop(self.0.frames);
            drop(self.0.metadata);
            drop(self.0.charge);
            return;
        }
        let slots = self.0.frames.len();
        self.0.initial_slots = slots;
        let bytes = self.0.charge.as_ref().map_or(0, Charge::amount)
            + self.0.metadata.as_ref().map_or(0, Charge::amount);
        let mut queue = QUEUE.lock();
        queue.next_sequence = queue.next_sequence.checked_add(1).expect("retirement sequence exhausted");
        self.0.sequence = queue.next_sequence;
        if slots >= 16_384 {
            LARGE_START.store(crate::time::now_ns(), Ordering::Release);
            LARGE_END.store(0, Ordering::Release);
            LARGE_SLOTS.store(slots as u64, Ordering::Release);
            LARGE_FREED.store(0,Ordering::Release);
            LARGE_SEQUENCE.store(self.0.sequence, Ordering::Release);
        }
        let raw = Box::into_raw(self.0);
        unsafe {
            if queue.last.is_null() { queue.first = raw; }
            else { (*queue.last).next.store(raw, Ordering::Relaxed); }
        }
        queue.last = raw;
        PENDING_NODES.fetch_add(1, Ordering::Release);
        PENDING_SLOTS.fetch_add(slots as u64, Ordering::Release);
        PENDING_CHARGE.fetch_add(bytes, Ordering::Release);
        ENQUEUED.fetch_add(1, Ordering::Relaxed);
    }
}
struct Queue { first: *mut Node, last: *mut Node, next_sequence: u64 }
// SAFETY: QUEUE owns every linked Box exclusively. Its lock transfers a node
// to one reaper; no pointer is exposed to a caller and no borrowed node escapes.
unsafe impl Send for Queue {}
static QUEUE: Mutex<Queue> = Mutex::new(Queue { first: ptr::null_mut(), last: ptr::null_mut(), next_sequence: 0 });
static READY: AtomicBool = AtomicBool::new(false);
static COMPLETED_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static COLLECTING: AtomicBool = AtomicBool::new(false);
static PENDING_NODES: AtomicU64 = AtomicU64::new(0);
static PENDING_SLOTS: AtomicU64 = AtomicU64::new(0);
static PENDING_CHARGE: AtomicU64 = AtomicU64::new(0);
static ENQUEUED: AtomicU64 = AtomicU64::new(0);
static COMPLETED: AtomicU64 = AtomicU64::new(0);
static FREED: AtomicU64 = AtomicU64::new(0);
static SCANNED: AtomicU64 = AtomicU64::new(0);
static BATCHES: AtomicU64 = AtomicU64::new(0);
static MAX_BATCH: AtomicU64 = AtomicU64::new(0);
static MAX_FINALIZE: AtomicU64 = AtomicU64::new(0);
static LARGE_START: AtomicU64 = AtomicU64::new(0);
static LARGE_END: AtomicU64 = AtomicU64::new(0);
static LARGE_SLOTS: AtomicU64 = AtomicU64::new(0);
static LARGE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static LARGE_FREED: AtomicU64 = AtomicU64::new(0);
static PRESSURE_CALLS: AtomicU64 = AtomicU64::new(0);
static MAX_PRESSURE: AtomicU64 = AtomicU64::new(0);
static IDLE_FREED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Default)]
pub(crate) struct Stats {
    pub pending_nodes: u64, pub pending_slots: u64, pub pending_charge: u64,
    pub enqueued: u64, pub completed: u64, pub freed: u64, pub scanned: u64,
    pub batches: u64, pub max_batch_ns: u64, pub max_finalize_ns: u64,
    pub large_start_ns:u64,pub large_end_ns:u64,pub large_slots:u64,pub large_sequence:u64,pub large_freed:u64,pub pressure_calls:u64,pub max_pressure_ns:u64,pub idle_freed:u64,
}
/// Sequential observations, not a transactional snapshot or an admitted bound.
pub(crate) fn stats() -> Stats {
    Stats { pending_nodes: PENDING_NODES.load(Ordering::Acquire), pending_slots: PENDING_SLOTS.load(Ordering::Acquire),
        pending_charge: PENDING_CHARGE.load(Ordering::Acquire), enqueued: ENQUEUED.load(Ordering::Acquire),
        completed: COMPLETED.load(Ordering::Acquire), freed: FREED.load(Ordering::Acquire), scanned: SCANNED.load(Ordering::Acquire),
        batches: BATCHES.load(Ordering::Acquire), max_batch_ns: MAX_BATCH.load(Ordering::Acquire), max_finalize_ns: MAX_FINALIZE.load(Ordering::Acquire),
        large_start_ns:LARGE_START.load(Ordering::Acquire),large_end_ns:LARGE_END.load(Ordering::Acquire),large_slots:LARGE_SLOTS.load(Ordering::Acquire),large_sequence:LARGE_SEQUENCE.load(Ordering::Acquire),large_freed:LARGE_FREED.load(Ordering::Acquire),pressure_calls:PRESSURE_CALLS.load(Ordering::Acquire),max_pressure_ns:MAX_PRESSURE.load(Ordering::Acquire),idle_freed:IDLE_FREED.load(Ordering::Acquire) }
}
pub(crate) fn pending() -> bool { PENDING_NODES.load(Ordering::Acquire) != 0 }

/// One fixed batch, called only at the existing no-lock safe points. At most256
/// ordinary frame slots, and one node finalization. No queue lock
/// covers frame allocator/heap/charge destruction. Finalization is timed,
/// not assumed constant: other audited heap/IPC costs still need qualification.
fn reap_batch() -> u64 {
    if !pending() || COLLECTING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() { return 0; }
    struct Guard;
    impl Drop for Guard { fn drop(&mut self) { COLLECTING.store(false, Ordering::Release); } }
    let guard = Guard;
    let start = crate::time::now_ns();
    let raw = {
        let mut queue = QUEUE.lock();
        let raw = queue.first;
        if !raw.is_null() {
            unsafe { queue.first = (*raw).next.load(Ordering::Relaxed); (*raw).next.store(ptr::null_mut(), Ordering::Relaxed); }
            if queue.first.is_null() { queue.last = ptr::null_mut(); }
        }
        raw
    };
    if raw.is_null() { return 0; }
    // SAFETY: the queue transferred sole ownership of this original Box.
    let mut node = unsafe { Box::from_raw(raw) };
    let mut scanned = 0;
    let mut freed = 0;
    while scanned < SLOTS_PER_BATCH {
        let state = node.frames.pop();
        let Some(state) = state else { break; };
        // Pages has no absent-slot sentinel: even physical address0, if owned,
        // follows the same release rule as the original eager frame vector.
        // A page reclaim stored gives back its place in the store instead.
        super::reclaim::release(state.into_inner());
        freed += 1;
        scanned += 1;
    }
    PENDING_SLOTS.fetch_sub(scanned as u64, Ordering::AcqRel);
    SCANNED.fetch_add(scanned as u64, Ordering::Relaxed);
    FREED.fetch_add(freed, Ordering::Relaxed);
    if node.initial_slots>=16_384 && LARGE_SEQUENCE.load(Ordering::Acquire)==node.sequence { LARGE_FREED.store((node.initial_slots-node.frames.len())as u64,Ordering::Release); }
    let empty = node.frames.is_empty();
    if empty {
        let bytes = node.charge.as_ref().map_or(0, Charge::amount) + node.metadata.as_ref().map_or(0, Charge::amount);
        let finalize = crate::time::now_ns();
        // Pages have no pager/lease or child-Memory metadata. Keep the charge
        // until the complete frame-vector destruction has finished.
        let sequence = node.sequence;
        let large = node.initial_slots >= 16_384;
        drop(core::mem::take(&mut node.frames));
        drop(node.metadata.take());
        drop(node.charge.take());
        drop(node);
        MAX_FINALIZE.fetch_max(crate::time::now_ns().saturating_sub(finalize), Ordering::Relaxed);
        PENDING_CHARGE.fetch_sub(bytes, Ordering::AcqRel);
        PENDING_NODES.fetch_sub(1, Ordering::AcqRel);
        COMPLETED.fetch_add(1, Ordering::Release);
        COMPLETED_SEQUENCE.store(sequence, Ordering::Release);
        if large && LARGE_SEQUENCE.load(Ordering::Acquire)==sequence { LARGE_END.store(crate::time::now_ns(), Ordering::Release); }
    } else {
        let raw = Box::into_raw(node);
        let mut queue = QUEUE.lock();
        // The oldest unfinished node retains FIFO priority. Appenders can only
        // add behind it; this publication performs no cleanup or allocation.
        unsafe { (*raw).next.store(queue.first, Ordering::Relaxed); }
        queue.first = raw;
        if queue.last.is_null() { queue.last = raw; }
    }
    BATCHES.fetch_add(1, Ordering::Relaxed);
    MAX_BATCH.fetch_max(crate::time::now_ns().saturating_sub(start), Ordering::Relaxed);
    drop(guard);
    #[cfg(feature="memory-retirement-fixture")] super::fixture::publish();
    freed
}
/// No caller lock may span this point. Never call from Drop, allocation failure,
/// the frame allocator or arbitrary low-memory reclaim. Queue metadata/backing
/// remains owned across a preemption, just like other existing safe-point work.
pub(crate) fn safe_point() {
    if !pending() { return; }
    reap_batch();
    crate::sched::preemption_window();
}

/// The first user entry follows kernel boot/audits. This is an internal one-way
/// lifecycle phase, not a runtime option or a caller-controlled selector.
pub(crate) fn start_runtime() {
    if !READY.load(Ordering::Relaxed) { READY.store(true, Ordering::Release); }
}

fn target() -> u64 { QUEUE.lock().next_sequence }
/// Last-release work through a fixed FIFO watermark. Later producers append
/// strictly higher IDs and cannot extend this completion barrier. Pages node
/// finalization cannot create more Memory nodes: only Vec/Charge/Box fields.
/// All caller locks must be dropped before this entry and its interrupt windows.
pub(crate) fn finish() {
    // Own publication precedes this call; a completed node drops its charge
    // before clearing pending. Unrelated later producers need no barrier here.
    if !pending() { return; }
    let target = target();
    while COMPLETED_SEQUENCE.load(Ordering::Acquire) < target {
        reap_batch();
        crate::sched::preemption_window();
    }
}
/// Preserve allocator/account pressure retry semantics when the caller cannot
/// open a window. This deliberately retains the old unbounded masked-pressure
/// gap; it is not a low-latency path or native deadline admission.
pub(super) fn pressure_finish() {
    let target = target();
    if COMPLETED_SEQUENCE.load(Ordering::Acquire) >= target { return; }
    let start = crate::time::now_ns();
    PRESSURE_CALLS.fetch_add(1, Ordering::Relaxed);
    while COMPLETED_SEQUENCE.load(Ordering::Acquire) < target { reap_batch(); }
    MAX_PRESSURE.fetch_max(crate::time::now_ns().saturating_sub(start), Ordering::Relaxed);
}

/// The actual idle-loop entry is distinct from after-switch reclamation so the
/// CPU fixture can prove backlog progresses without a completing user syscall.
pub(crate) fn idle_point() {
    if !pending() { return; }
    let freed=reap_batch();
    IDLE_FREED.fetch_add(freed,Ordering::Relaxed);
    #[cfg(feature="memory-retirement-fixture")] super::fixture::publish();
    crate::sched::preemption_window();
}
