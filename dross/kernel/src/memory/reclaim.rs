//! Reclaim: under memory pressure the kernel takes pages that programs haven't touched for a while out of memory, into
//! the compressed store (`store`), and a touch brings each back. Compressed memory, as Linux's zram/zswap: there is no
//! disk behind it, so it only ever takes anonymous pages (a program's heap, stacks and writable data), and they come
//! back in microseconds.
//!
//! Which pages. Only memory a single mapping holds and nothing else does: native memory (`Kind::Pages`) whose one
//! reference is the mapping, and page arrays (`Kind::SharedPages`: Linux memory, fork copies) whose views are all mapped
//! in one space without overlapping, each page's frame held by that one array and shared with no fork. A handle, a
//! second mapping, a DMA mapping, a park on a word in it or a kernel copy in progress is another reference, and
//! reclaim leaves that memory alone: memory a device may reach is never taken, and only the one mapping's page table
//! entry ever needs to go. A process with interrupts, I/O ports, a DMA domain or a mapping of device memory or the
//! display (drivers, the window server) keeps all its pages: the input path never waits for a page to come back.
//!
//! How cold. Reclaim has no use of the hardware's accessed bits (not every architecture keeps them), so it unmaps to
//! see: an aging pass, every `PASS_NS` while free memory is below `Marks::age`, takes away each eligible page's
//! translation, and a page still without one at the next pass hasn't been touched since. A touch in between costs a
//! fault that maps it again, nothing more (the frame stays). Each pass the page stays untouched adds one to its age
//! (`memory::AGE`, at most 3).
//!
//! When. Below `Marks::low` free, reclaim stores pages until free memory is back above `Marks::high`: first those of
//! processes that haven't run for `IDLE_NS`, at age 1 or more, then others' at age 3. That work is done a few pages at
//! a time from the idle loop (`idle_point`), so it runs only while nothing else wants the CPU. A thread that needs
//! memory while less than `Marks::min` is free, in a fault or a large allocation, stores pages itself first
//! (`reserve`), taking pages of age 1 and up from every process, for at most `DIRECT_NS`.
//!
//! Storing a page. Its translation is already gone (it aged unmapped), so under the space's lock reclaim marks it
//! EVICTING, and then, with no lock, copies it, compresses it, puts the block in the store and swaps the page's state
//! to STORED, freeing the frame. A touch meanwhile takes the frame back (`restore`), and reclaim drops its copy. A page
//! of zeroes takes no room in the store; one that doesn't compress to four fifths of a page stays where it is, marked
//! so that it isn't tried again before it is touched.
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;

use super::{ADDRESS, AGE, AGE_SHIFT, COW, DENSE, EVICTING, INHERITED, Kind, Memory, PAGE, STORED, sharers, store};
use crate::mem;

/// The `reclaim-stress` soak: passes every few milliseconds, storing whatever free memory says.
const STRESS: bool = cfg!(feature = "reclaim-stress");
/// How often aging passes start while free memory is below `Marks::age`, and below `Marks::low`.
const PASS_NS: u64 = if STRESS { 20_000_000 } else { 5_000_000_000 };
const PRESSED_PASS_NS: u64 = if STRESS { 20_000_000 } else { 1_000_000_000 };
/// A process that hasn't run for this long is idle: its pages go first.
const IDLE_NS: u64 = if STRESS { 100_000_000 } else { 10_000_000_000 };
/// The age a page needs to be stored: an idle process's, a busy one's, and anyone's when a thread is short.
const IDLE_AGE: u8 = 1;
const BUSY_AGE: u8 = 3;
const DIRECT_AGE: u8 = 1;
/// Pages one step looks at, and stores at most: what a step costs with interrupts off.
const STEP_PAGES: usize = 256;
const STEP_STORES: usize = 4;
/// How long a thread short of memory spends storing pages before it gives up (`reserve`).
const DIRECT_NS: u64 = 100_000_000;

/// Free memory, set from the machine's RAM once the first program runs (`start`).
struct Marks {
    /// Aging passes run below this.
    age: AtomicU64,
    /// Storing starts below `low` and stops above `high`; a thread wanting memory stores pages itself below `min`.
    low: AtomicU64,
    high: AtomicU64,
    min: AtomicU64,
}
static MARKS: Marks = Marks {
    age: AtomicU64::new(0),
    low: AtomicU64::new(0),
    high: AtomicU64::new(0),
    min: AtomicU64::new(0),
};
static RUNNING: AtomicBool = AtomicBool::new(false);

/// For the first program: free memory is what it will be, and reclaim may start.
pub(crate) fn start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.load(Ordering::Relaxed) || STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let total = mem::total_bytes();
    let mib = |n: u64| n << 20;
    let low = (total / 16).clamp(mib(4), mib(64));
    MARKS.age.store((total / 3).min(mib(256)).max(low * 2), Ordering::Relaxed);
    MARKS.low.store(low, Ordering::Relaxed);
    MARKS.high.store(low + low / 2, Ordering::Relaxed);
    MARKS.min.store((low / 2).max(mib(4)).min(low), Ordering::Relaxed);
    if STRESS {
        // Always aging and storing; threads store their own pages now and then (`reserve`).
        MARKS.age.store(u64::MAX, Ordering::Relaxed);
        MARKS.low.store(u64::MAX, Ordering::Relaxed);
        MARKS.high.store(u64::MAX, Ordering::Relaxed);
        MARKS.min.store(0, Ordering::Relaxed);
        crate::println!("reclaim: stress: storing all the time");
    }
    SCRATCH.lock().get_or_insert_with(scratch);
    RUNNING.store(true, Ordering::Release);
    crate::println!(
        "reclaim: aging below {} KiB free, storing below {} KiB until {} KiB, threads store their own below {} KiB",
        MARKS.age.load(Ordering::Relaxed) >> 10,
        MARKS.low.load(Ordering::Relaxed) >> 10,
        MARKS.high.load(Ordering::Relaxed) >> 10,
        MARKS.min.load(Ordering::Relaxed) >> 10
    );
}

/// What a step works through: a pass over every process's eligible pages, by pid and address.
struct Pass {
    /// The process being visited and where in its space; pid 0 between passes.
    pid: u32,
    at: u64,
    /// This pass ages pages (rather than only storing ones already old).
    aging: bool,
    /// Pages it stored, and when the next pass may start.
    stored: u64,
    next_ns: u64,
    /// Nothing more to store until the next aging pass: the last pass that stored found nothing.
    stalled: bool,
    /// Storing: free memory went below `Marks::low` and hasn't been back above `Marks::high` since.
    storing: bool,
}
static PASS: Mutex<Pass> =
    Mutex::new(Pass { pid: 0, at: 0, aging: false, stored: 0, next_ns: 0, stalled: false, storing: false });

/// Whether free memory says to store pages, as of `free`: from below `Marks::low` until above `Marks::high`.
fn storing(pass: &mut Pass, free: u64) -> bool {
    if free < MARKS.low.load(Ordering::Relaxed) {
        pass.storing = true;
    } else if free >= MARKS.high.load(Ordering::Relaxed) {
        pass.storing = false;
    }
    pass.storing
}
/// One step at a time, on any CPU.
static STEPPING: AtomicBool = AtomicBool::new(false);

/// A copy of the page being stored, its block and the compressor's table: kept, so a step allocates nothing. The
/// block has room for a whole page, so that what pages compress to is known even where the store won't take it.
struct Scratch {
    page: [u8; PAGE as usize],
    block: [u8; PAGE as usize],
    table: pagecomp::Table,
}
static SCRATCH: Mutex<Option<Box<Scratch>>> = Mutex::new(None);

/// Made once, on the heap (no kernel stack has room for it), when reclaim starts rather than when memory is short.
fn scratch() -> Box<Scratch> {
    let mut fresh = Box::<Scratch>::new_uninit();
    // SAFETY: all of it is plain bytes and words, any value valid, zeroed here.
    unsafe {
        core::ptr::write_bytes(fresh.as_mut_ptr(), 0, 1);
        fresh.assume_init()
    }
}

/// A page marked EVICTING in a step, to store once the space's lock is gone. Dropped unstored, it is as it was.
pub(crate) struct Victim {
    /// Holds the page's state word in place (never read: it is there to be dropped last).
    _memory: Arc<Memory>,
    state: *const AtomicU64,
    marked: u64,
}
impl Victim {
    fn state(&self) -> &AtomicU64 {
        // SAFETY: the victim's memory holds the word in place.
        unsafe { &*self.state }
    }
}
impl Drop for Victim {
    fn drop(&mut self) {
        // Unless it was stored, or taken back already.
        let _ = self.state().compare_exchange(self.marked, self.marked & ADDRESS, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// Counters, for the vitals line and the self-tests.
pub(crate) struct Stats {
    /// Pages stored now, and of those, pages of zeroes.
    pub stored: AtomicU64,
    pub zeroes: AtomicU64,
    /// Since boot: pages stored, restored, taken back while being stored, left for not compressing, unmapped to age.
    pub evicted: AtomicU64,
    pub restored: AtomicU64,
    pub taken_back: AtomicU64,
    pub incompressible: AtomicU64,
    pub unmapped: AtomicU64,
    /// Touches of pages unmapped to age: mapped again with no restore.
    pub remapped: AtomicU64,
    pub passes: AtomicU64,
    /// Time compressing and the pages it took (zero pages included); time restoring.
    pub compress_ns: AtomicU64,
    pub compressed: AtomicU64,
    pub restore_ns: AtomicU64,
    /// The longest step (interrupts off), and threads' own storing: how often and how long.
    pub step_max_ns: AtomicU64,
    pub direct: AtomicU64,
    pub direct_ns: AtomicU64,
}
pub(crate) static STATS: Stats = Stats {
    stored: AtomicU64::new(0),
    zeroes: AtomicU64::new(0),
    evicted: AtomicU64::new(0),
    restored: AtomicU64::new(0),
    taken_back: AtomicU64::new(0),
    incompressible: AtomicU64::new(0),
    unmapped: AtomicU64::new(0),
    remapped: AtomicU64::new(0),
    passes: AtomicU64::new(0),
    compress_ns: AtomicU64::new(0),
    compressed: AtomicU64::new(0),
    restore_ns: AtomicU64::new(0),
    step_max_ns: AtomicU64::new(0),
    direct: AtomicU64::new(0),
    direct_ns: AtomicU64::new(0),
};

/// What pages compressed to, by eighths of a page (the last: not under a page), zero pages not counted.
pub(crate) static SIZES: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];

/// Restore times in quarter-octave buckets: bucket 4b+f holds times of 2^b ns times 1, 1.25, 1.5 or 1.75.
const BUCKETS: usize = 128;
static RESTORE_TIMES: [AtomicU32; BUCKETS] = [const { AtomicU32::new(0) }; BUCKETS];

fn bucket(ns: u64) -> usize {
    let ns = ns.max(4);
    let b = 63 - ns.leading_zeros() as usize;
    (b * 4 + ((ns >> (b - 2)) & 3) as usize).min(BUCKETS - 1)
}
fn bucket_ns(bucket: usize) -> u64 {
    (4 + (bucket % 4) as u64) << (bucket / 4) >> 2
}
/// The restore time below which `per_mille` of restores took: a bucket's lower bound (within 25%).
pub(crate) fn restore_percentile(per_mille: u64) -> u64 {
    let total: u64 = RESTORE_TIMES.iter().map(|c| c.load(Ordering::Relaxed) as u64).sum();
    let want = (total * per_mille).div_ceil(1000).max(1);
    let mut seen = 0;
    for (i, c) in RESTORE_TIMES.iter().enumerate() {
        seen += c.load(Ordering::Relaxed) as u64;
        if seen >= want {
            return bucket_ns(i);
        }
    }
    0
}

/// Brings a page reclaim holds back into a frame and returns its frame; any other state is returned as it is (its
/// frame, or 0 for a page never touched). Never waits, so a caller may hold a spin lock.
///
/// A page being stored is taken back (its frame never left). A stored one is decompressed into a fresh frame, which
/// the page keeps if it is still stored: a restore that loses to another one frees its copy. No restore races a new
/// store of the same page: whoever restores holds the memory (a reference or the only mapping's lock), and reclaim
/// takes pages only from memory nothing else holds.
pub(crate) fn restore(state: &AtomicU64) -> Result<u64, Error> {
    loop {
        let now = state.load(Ordering::Acquire);
        if now & EVICTING != 0 {
            if state.compare_exchange(now, now & ADDRESS, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                STATS.taken_back.fetch_add(1, Ordering::Relaxed);
                return Ok(now & ADDRESS);
            }
            continue;
        }
        if now & STORED == 0 {
            return Ok(now & ADDRESS);
        }
        let started = crate::time::now_ns();
        let handle = now >> 12;
        let fresh = super::allocate(1, PAGE, u64::MAX).ok_or(Error::NoMemory)?;
        if handle == 0 {
            mem::zero_phys(fresh, 1);
        } else {
            // SAFETY: a fresh frame of ours, in the direct map.
            store::get(handle, unsafe { &mut *(mem::virt(fresh) as *mut [u8; PAGE as usize]) });
        }
        if state.compare_exchange(now, fresh, Ordering::AcqRel, Ordering::Acquire).is_err() {
            mem::free_phys(fresh, 1);
            continue;
        }
        forget(now);
        let took = crate::time::now_ns().saturating_sub(started);
        STATS.restored.fetch_add(1, Ordering::Relaxed);
        STATS.restore_ns.fetch_add(took, Ordering::Relaxed);
        RESTORE_TIMES[bucket(took)].fetch_add(1, Ordering::Relaxed);
        return Ok(fresh);
    }
}

/// A STORED state no page holds any more: its place in the store goes.
pub(crate) fn forget(state: u64) {
    debug_assert!(state & STORED != 0);
    let handle = state >> 12;
    if handle != 0 {
        store::free(handle);
    } else {
        STATS.zeroes.fetch_sub(1, Ordering::Relaxed);
    }
    STATS.stored.fetch_sub(1, Ordering::Relaxed);
}

/// A dropped `Pages` page's state: its frame goes back, or its place in the store.
pub(super) fn release(state: u64) {
    if state & STORED != 0 {
        forget(state);
    } else {
        mem::free_phys(state & ADDRESS, 1);
    }
}

/// What a step does with a page it looks at (`AddressSpace::reclaim_step`).
pub(crate) enum Visit {
    Leave,
    /// Touched since it was last unmapped: unmap it again (the caller removes its translation).
    Unmap,
    /// Marked EVICTING: store it.
    Store(Victim),
}

impl Memory {
    /// For reclaim, with the only mapping's address-space lock held: whether this memory is of a kind reclaim may
    /// take pages from, and if it is a page array's view, the array and how many views of it there are.
    pub(crate) fn reclaim_kind(&self) -> Option<Option<(usize, usize)>> {
        match &self.kind {
            Kind::Pages(_) => Some(None),
            Kind::SharedPages(pages) => {
                // Views that overlap would map a page twice; only the views' own count says none does.
                if pages.array.coverage.lock().values().any(|&views| views > 1) {
                    return None;
                }
                Some(Some((Arc::as_ptr(&pages.array) as usize, Arc::strong_count(&pages.array))))
            }
            _ => None,
        }
    }

    /// For a step through a mapping: if page `i` and those after it to the returned index have nothing reclaim could
    /// take (a page array's chunk never touched), that index.
    pub(crate) fn reclaim_skip(&self, i: usize) -> Option<usize> {
        let Kind::SharedPages(pages) = &self.kind else { return None };
        let at = pages.start + i;
        pages.array.chunk(at).is_none().then(|| (at / super::CHUNK + 1) * super::CHUNK - pages.start)
    }

    /// For the census: whether reclaim holds page `i`, stored or being stored, and if so whether it is a page of
    /// zeroes (stored as nothing).
    pub(crate) fn reclaim_stored(&self, i: usize) -> Option<bool> {
        let state = match &self.kind {
            Kind::Slice(source, offset) => return source.reclaim_stored(i + (*offset / PAGE) as usize),
            Kind::Pages(frames) => frames.get(i)?.load(Ordering::Relaxed),
            Kind::SharedPages(pages) => pages.page(i)?.state().load(Ordering::Relaxed),
            _ => return None,
        };
        (state & (STORED | EVICTING) != 0).then_some(state & STORED != 0 && state & ADDRESS == 0)
    }

    /// Page `i`'s state word, if reclaim may take that page: any page of native memory, and a page array's page
    /// whose frame no other array holds.
    fn reclaim_state(&self, i: usize) -> Option<&AtomicU64> {
        match &self.kind {
            Kind::Pages(frames) => Some(&frames[i]),
            Kind::SharedPages(pages) => pages.page(i).filter(|page| page.alone()).map(|page| page.state()),
            _ => None,
        }
    }

    /// One page of an eligible mapping, `used` if its translation is there, in a pass that `aging` or not and that
    /// stores pages from age `store` (0: none). The caller holds the only mapping's lock, so `this` is the only
    /// reference to this memory.
    pub(crate) fn reclaim_visit(this: &Arc<Memory>, i: usize, used: bool, aging: bool, store: u8) -> Visit {
        let Some(state) = this.reclaim_state(i) else { return Visit::Leave };
        let now = state.load(Ordering::Acquire);
        if now & (STORED | EVICTING | INHERITED) != 0 || now & ADDRESS == 0 {
            return Visit::Leave;
        }
        // Shared with a fork's copy: both map it.
        if now & COW != 0 && sharers(now & ADDRESS, false).is_some_and(|count| count.load(Ordering::Acquire) != 0) {
            return Visit::Leave;
        }
        // From here a page may have no frame: faults, kernel copies and forks of it look first (`is_paged`).
        if !this.reclaimed.load(Ordering::Relaxed) {
            this.reclaimed.store(true, Ordering::Release);
        }
        if used {
            if !aging {
                return Visit::Leave;
            }
            // Touched, so it may compress now.
            let _ = state.compare_exchange(now, now & !(AGE | DENSE), Ordering::AcqRel, Ordering::Relaxed);
            STATS.unmapped.fetch_add(1, Ordering::Relaxed);
            return Visit::Unmap;
        }
        let age = ((now & AGE) >> AGE_SHIFT) as u8 + aging as u8;
        if store != 0 && age >= store && now & DENSE == 0 {
            // A COW mark with no other holder left is this page's alone, as `make_private` finds.
            let marked = (now & ADDRESS) | EVICTING;
            if state.compare_exchange(now, marked, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                return Visit::Store(Victim { _memory: this.clone(), state, marked });
            }
            return Visit::Leave;
        }
        if aging {
            let aged = (now & !AGE) | (age.min(3) as u64) << AGE_SHIFT;
            let _ = state.compare_exchange(now, aged, Ordering::AcqRel, Ordering::Relaxed);
        }
        Visit::Leave
    }
}

/// What storing one victim came to.
enum Stored {
    Yes,
    /// Back as it was: it didn't compress, the store was full, or it was touched.
    No,
}

/// Stores a victim: copies it, compresses it, and swaps its state to STORED unless it was taken back meanwhile.
fn store_victim(victim: Victim, scratch: &mut Scratch) -> Stored {
    let started = crate::time::now_ns();
    let phys = victim.marked & ADDRESS;
    // A copy, as the frame may be taken back and written while it is compressed: the copy is then dropped.
    // SAFETY: a frame the page still holds (it is only freed below), in the direct map.
    unsafe { core::ptr::copy_nonoverlapping(mem::virt(phys) as *const u8, scratch.page.as_mut_ptr(), PAGE as usize) };
    let zero = pagecomp::is_zero(&scratch.page);
    let block = if zero { Some(0) } else { pagecomp::compress(&scratch.page, &mut scratch.table, &mut scratch.block) };
    STATS.compressed.fetch_add(1, Ordering::Relaxed);
    STATS.compress_ns.fetch_add(crate::time::now_ns().saturating_sub(started), Ordering::Relaxed);
    if !zero {
        SIZES[block.map_or(8, |n| n * 8 / PAGE as usize)].fetch_add(1, Ordering::Relaxed);
    }
    let handle = match block {
        Some(0) => 0,
        // The store is full: dropped, the victim is as it was.
        Some(length) if length <= store::MOST => match store::put(&scratch.block[..length]) {
            Some(handle) => handle,
            None => return Stored::No,
        },
        // It would save too little: marked, so that it isn't tried again before it's touched.
        _ => {
            STATS.incompressible.fetch_add(1, Ordering::Relaxed);
            let _ = victim.state().compare_exchange(victim.marked, phys | DENSE, Ordering::AcqRel, Ordering::Relaxed);
            return Stored::No;
        }
    };
    let stored = STORED | handle << 12;
    if victim.state().compare_exchange(victim.marked, stored, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // Taken back by a touch.
        if handle != 0 {
            store::free(handle);
        }
        return Stored::No;
    }
    mem::free_phys(phys, 1);
    STATS.stored.fetch_add(1, Ordering::Relaxed);
    STATS.evicted.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        STATS.zeroes.fetch_add(1, Ordering::Relaxed);
    }
    drop(victim);
    Stored::Yes
}

/// Stores a step's victims; how many it stored.
fn store_all(victims: Vec<Victim>) -> u64 {
    if victims.is_empty() {
        return 0;
    }
    let mut guard = SCRATCH.lock();
    let scratch = guard.get_or_insert_with(scratch);
    victims.into_iter().map(|victim| store_victim(victim, scratch)).filter(|s| matches!(s, Stored::Yes)).count() as u64
}

/// For the self-tests (`AddressSpace::audit_reclaim`): stores victims as a step would.
#[cfg(feature = "audit-test")]
pub(crate) fn audit_store(victims: Vec<Victim>) -> u64 {
    store_all(victims)
}

/// Whether a process keeps all its pages: one that has a device's interrupts, I/O ports or DMA domain, or maps device
/// memory or the display (`AddressSpace::reclaim_step` finds those).
fn holds_device(p: &crate::process::Process) -> bool {
    p.ioports.lock().is_some()
        || p.handles.lock().entries().any(|entry| {
            matches!(entry.object, crate::object::Object::Interrupt(_) | crate::object::Object::Domain(_))
        })
}

/// How urgently a step wants pages.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    /// Aging only, or storing below `low` from the idle loop.
    Idle,
    /// A thread short of memory.
    Direct,
}

/// One step: a few hundred pages of one process looked at, a few stored. None if another CPU is stepping; else
/// whether there may be more to do now.
fn step(need: Need) -> Option<bool> {
    if STEPPING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return None;
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            STEPPING.store(false, Ordering::Release);
        }
    }
    let _done = Done;
    let started = crate::time::now_ns();
    let free = mem::free_bytes_relaxed();
    let mut pass = PASS.lock();
    let storing = storing(&mut pass, free) || need == Need::Direct;
    if pass.pid == 0 {
        // Between passes: start one if it's time to age, or if storing and the last pass found something.
        let aging = free < MARKS.age.load(Ordering::Relaxed) && started >= pass.next_ns;
        if !aging && !(storing && (!pass.stalled || need == Need::Direct)) {
            return Some(false);
        }
        pass.aging = aging;
        pass.stored = 0;
        if aging {
            pass.next_ns = started + if free < MARKS.low.load(Ordering::Relaxed) { PRESSED_PASS_NS } else { PASS_NS };
            STATS.passes.fetch_add(1, Ordering::Relaxed);
        }
    }
    let (pid, at, aging) = (pass.pid, pass.at, pass.aging);
    drop(pass);
    let Some(process) = crate::process::next_for_reclaim(pid.saturating_sub((at != 0) as u32)) else {
        // The pass is over.
        let mut pass = PASS.lock();
        pass.stalled = storing && pass.stored == 0;
        pass.pid = 0;
        pass.at = 0;
        return Some(false);
    };
    let mut at = if process.pid() == pid { at } else { 0 };
    let now = crate::time::now_ns();
    // Its own CPU time since the last look says whether it has run.
    let ticks = process.cpu_ticks();
    if process.reclaim_ticks.swap(ticks, Ordering::Relaxed) != ticks || process.reclaim_idle_since.load(Ordering::Relaxed) == 0 {
        process.reclaim_idle_since.store(now, Ordering::Relaxed);
    }
    let idle = now.saturating_sub(process.reclaim_idle_since.load(Ordering::Relaxed)) >= IDLE_NS;
    let age = match (need, idle) {
        (_, true) => IDLE_AGE,
        (Need::Direct, false) => DIRECT_AGE,
        (Need::Idle, false) => BUSY_AGE,
    };
    let mut victims = Vec::new();
    let finished = if holds_device(&process) {
        true
    } else {
        victims.try_reserve_exact(STEP_STORES).ok().and_then(|_| {
            process.aspace.reclaim_step(&mut at, STEP_PAGES, aging, if storing { age } else { 0 }, STEP_STORES, &mut victims)
        }).unwrap_or(true)
    };
    let stored = store_all(victims);
    let mut pass = PASS.lock();
    pass.stored += stored;
    if finished {
        pass.pid = process.pid();
        pass.at = 0;
    } else {
        pass.pid = process.pid();
        pass.at = at.max(1);
    }
    drop(pass);
    drop(process);
    STATS.step_max_ns.fetch_max(crate::time::now_ns().saturating_sub(started), Ordering::Relaxed);
    Some(true)
}

/// From the idle loop: one step, if reclaim has work now.
pub(crate) fn idle_point() {
    if RUNNING.load(Ordering::Acquire) && pending() {
        step(Need::Idle);
    }
}

/// Whether reclaim has work for the idle loop now: a pass under way, one due, or pages to store.
pub(crate) fn pending() -> bool {
    if !RUNNING.load(Ordering::Acquire) {
        return false;
    }
    let free = mem::free_bytes_relaxed();
    let Some(mut pass) = PASS.try_lock() else { return true };
    pass.pid != 0
        || free < MARKS.age.load(Ordering::Relaxed) && crate::time::now_ns() >= pass.next_ns
        || storing(&mut pass, free) && !pass.stalled
}

/// When the idle loop should wake for the next aging pass, if one will be due.
pub(crate) fn due() -> Option<u64> {
    if !RUNNING.load(Ordering::Acquire) || mem::free_bytes_relaxed() >= MARKS.age.load(Ordering::Relaxed) {
        return None;
    }
    PASS.try_lock().map(|pass| pass.next_ns)
}

/// Before a thread takes `bytes` of memory: if that would leave less than `Marks::min` free, it stores pages first,
/// for at most `DIRECT_NS`. The caller holds no spin lock: this takes interrupts between steps.
pub(crate) fn reserve(bytes: u64) {
    if !RUNNING.load(Ordering::Acquire) {
        return;
    }
    if STRESS {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        if CALLS.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
            STATS.direct.fetch_add(1, Ordering::Relaxed);
            step(Need::Direct);
        }
        return;
    }
    let want = MARKS.min.load(Ordering::Relaxed).saturating_add(bytes);
    if mem::free_bytes_relaxed() >= want {
        return;
    }
    let started = crate::time::now_ns();
    STATS.direct.fetch_add(1, Ordering::Relaxed);
    let (mut ends, mut aged) = (0, false);
    while mem::free_bytes_relaxed() < want && crate::time::now_ns().saturating_sub(started) < DIRECT_NS {
        match step(Need::Direct) {
            // Another CPU is stepping.
            None => {}
            // A pass ended (or none could start). If it found nothing old enough, one aging pass now finds what
            // hasn't been touched since the last; after that there is nothing to take.
            Some(false) => {
                ends += 1;
                let mut pass = PASS.lock();
                if pass.stalled || ends > 2 {
                    if aged || ends > 4 {
                        break;
                    }
                    aged = true;
                    pass.next_ns = 0;
                    pass.stalled = false;
                }
            }
            Some(true) => {}
        }
        crate::sched::preemption_window();
    }
    STATS.direct_ns.fetch_add(crate::time::now_ns().saturating_sub(started), Ordering::Relaxed);
}

/// The vitals line's reclaim part, when reclaim has done anything.
pub(crate) fn vitals(emit: &mut dyn FnMut(core::fmt::Arguments)) {
    let s = &STATS;
    let (evicted, restored) = (s.evicted.load(Ordering::Relaxed), s.restored.load(Ordering::Relaxed));
    if evicted == 0 && s.unmapped.load(Ordering::Relaxed) == 0 {
        return;
    }
    let (blocks, slot_bytes, frames) = store::stats();
    let compressed = s.compressed.load(Ordering::Relaxed);
    let rate = |pages: u64, ns: u64| if ns == 0 { 0 } else { pages * PAGE * 1000 / ns };
    let mut sizes = [0u32; 9];
    for (size, counter) in sizes.iter_mut().zip(&SIZES) {
        *size = counter.load(Ordering::Relaxed);
    }
    emit(format_args!(
        "reclaim: {} KiB of pages stored ({} of zeroes, {} blocks in {} KiB of slots, {} KiB of frames); stored {}, restored {} (p50 {} us, p99 {} us), taken back {}, not compressing {}; unmapped to age {}, mapped again {}; {} passes; compressing {} MB/s, restoring {} MB/s; longest step {} us; threads storing their own {} times, {} ms; compressed to eighths of a page {:?}",
        s.stored.load(Ordering::Relaxed) * PAGE >> 10,
        s.zeroes.load(Ordering::Relaxed),
        blocks,
        slot_bytes >> 10,
        frames >> 10,
        evicted,
        restored,
        restore_percentile(500) / 1000,
        restore_percentile(990) / 1000,
        s.taken_back.load(Ordering::Relaxed),
        s.incompressible.load(Ordering::Relaxed),
        s.unmapped.load(Ordering::Relaxed),
        s.remapped.load(Ordering::Relaxed),
        s.passes.load(Ordering::Relaxed),
        rate(compressed, s.compress_ns.load(Ordering::Relaxed)),
        rate(restored, s.restore_ns.load(Ordering::Relaxed)),
        s.step_max_ns.load(Ordering::Relaxed) / 1000,
        s.direct.load(Ordering::Relaxed),
        s.direct_ns.load(Ordering::Relaxed) / 1_000_000,
        sizes,
    ));
}
