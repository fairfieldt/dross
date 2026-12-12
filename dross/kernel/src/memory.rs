//! Memory objects: frames a process can map and hand to devices. Native anonymous memory is pinned and zeroed when
//! created; Linux anonymous memory (`anonymous_paged_in`) is demand-zero, each page allocated and charged when first
//! touched. Device memory is a physical range outside RAM, mapped uncached.

use crate::account::{Account, Charge};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use dross_abi::Error;

use crate::mem;


#[path = "memory/retirement.rs"]
mod retirement;
#[path = "memory/store.rs"]
pub(crate) mod store;
#[path = "memory/reclaim.rs"]
pub(crate) mod reclaim;
#[cfg(feature="memory-retirement-fixture")]
#[path="memory/fixture.rs"]
pub(crate) mod fixture;
pub(crate) use retirement::{pending as retirement_pending, safe_point as retirement_safe_point, stats as retirement_stats, finish as retirement_finish, start_runtime as retirement_start_runtime, idle_point as retirement_idle_point};

const PAGE: u64 = 4096;
const MAX_VIEW_DEPTH: u8 = 16;
pub(crate) const VIEW_METADATA: u64 = 256;
/// Long allocations take interrupts every 2 MiB, about 200 us of zeroing.
const WINDOW_PAGES: usize = 512;
/// A fork owns its unpublished work; release every shared guard before this checkpoint.
pub(crate) const FORK_WINDOW_PAGES: usize = 256;
pub(crate) fn fork_checkpoint() -> Result<(), Error> {
    crate::sched::preemption_window();
    if crate::sched::current().killed() {
        Err(Error::PeerClosed)
    } else {
        Ok(())
    }
}

enum Kind {
    /// Owned frames, one per page: each a page's state (`resident`), as reclaim may store a page and a touch restore it.
    Pages(Vec<AtomicU64>),
    Slice(Arc<Memory>, u64),
    /// Linux anonymous ranges and fork copies: a range of a shared page array. Views of other ranges are O(1),
    /// and a page goes when no view covers it, so unmapping part of a range frees that part.
    SharedPages(PageRange),
    /// Owned contiguous frames.
    Contiguous(u64),
    /// Coherent, owned RAM used for scanout. User mappings claim display
    /// ownership but keep the allocator's normal write-back cache type.
    ScanoutRam(u64),
    /// Private pool frames with a single Normal-NC kernel alias, never ordinary allocator frames.
    DmaNoncached(u64),
    /// Root-validated reserved no-map firmware; read-only user Normal-NC, no kernel copying or DMA authority.
    FirmwareNoncached(u64),
    /// Immutable boot module frames, pinned for the machine lifetime.
    Module(u64),
    /// Owned frames holding a pinned firmware file copied in by MEM_SEAL_FIRMWARE: no writable alias exists or can
    /// be made, so it is trusted as a boot module is (`is_immutable`).
    Sealed(Vec<AtomicU64>),
    /// Firmware frames that the kernel does not own.
    Borrowed(u64),
    /// A device's registers or other non-RAM range.
    Device(u64),
    /// A file on a writable mount: the server's memory objects, end to end. The file keeps them alive.
    View(Vec<Arc<Memory>>),
    /// Frames that come from a pager as they are touched, and stay until the memory goes.
    Paged(Paged),
    /// The firmware's framebuffer: mapped with the caching the firmware's MTRRs give it (write-combining on the
    /// Mac Pro), and while mapped anywhere the kernel log stays off it (`fbcon::Claim`).
    Display(u64),
}

/// Memory filled on demand. A frame is published once, with its contents, so a nonzero entry never changes.
struct Paged {
    frames: Vec<core::sync::atomic::AtomicU64>,
    /// A bit per cluster: asked of the pager and not yet answered; and answered with a failure.
    requested: Vec<core::sync::atomic::AtomicU64>,
    failed: Vec<core::sync::atomic::AtomicU64>,
    pager: Arc<crate::ipc::ChannelEnd>,
    id: u64,
    /// Woken by every answer.
    answered: crate::sched::WaitCell<()>,
}
/// Frames not yet part of any memory: an entry is zeroed when it is used.
pub struct SupplyFrames(Vec<core::sync::atomic::AtomicU64>);
impl Drop for SupplyFrames {
    fn drop(&mut self) {
        for frame in &self.0 {
            let phys = frame.load(Ordering::Relaxed);
            if phys != 0 {
                mem::free_phys(phys, 1);
            }
        }
    }
}
const CLUSTER_PAGES: usize = (dross_abi::PAGER_CLUSTER / PAGE) as usize;
impl Paged {
    fn load(&self, page: usize) -> Result<(), Error> {
        let cluster = page / CLUSTER_PAGES;
        let (word, bit) = (cluster / 64, 1u64 << (cluster % 64));
        loop {
            if self.frames[page].load(Ordering::Acquire) != 0 {
                return Ok(());
            }
            if self.requested[word].fetch_or(bit, Ordering::AcqRel) & bit == 0 {
                self.failed[word].fetch_and(!bit, Ordering::AcqRel);
                let mut request = Vec::new();
                request.try_reserve_exact(16).map_err(|_| Error::NoMemory)?;
                request.extend_from_slice(&self.id.to_le_bytes());
                request.extend_from_slice(&(cluster as u64).to_le_bytes());
                if let Err((e, _)) = self
                    .pager
                    .write(crate::ipc::Message::new(request, Vec::new()))
                {
                    self.requested[word].fetch_and(!bit, Ordering::AcqRel);
                    if e != Error::ShouldWait {
                        return Err(e);
                    }
                    // The pager has plenty to do: ask again in a moment.
                    crate::sched::sleep_ns(1_000_000).map_err(|_| Error::PeerClosed)?;
                    continue;
                }
            }
            let deadline =
                crate::time::ticks_at_ns(crate::time::now_ns().saturating_add(1_000_000_000));
            let waited = self.answered.wait_uninterruptible(deadline, |_| {
                (self.frames[page].load(Ordering::Acquire) != 0
                    || self.failed[word].load(Ordering::Acquire) & bit != 0)
                    .then_some(())
            });
            match waited {
                Ok(()) if self.frames[page].load(Ordering::Acquire) != 0 => return Ok(()),
                Ok(()) => return Err(Error::PeerClosed),
                // A pager that has gone never answers.
                Err(crate::sched::WaitError::TimedOut) => {
                    if self.pager.peer_closed() {
                        return Err(Error::PeerClosed);
                    }
                }
                Err(_) => return Err(Error::PeerClosed),
            }
        }
    }
}
/// Fork's index of what it has copied: a resident page by its frame, a demand-zero page by its frame slot, so that
/// aliases of either stay aliases in the child.
pub struct PageCopies(
    alloc::collections::BTreeMap<PageKey, PageRef>,
    /// Demand-zero page arrays that more than one copied mapping covers: their untouched pages need slots of their
    /// own, so that the copies stay aliases. Others' untouched chunks stay without metadata in the child.
    alloc::collections::BTreeSet<usize>,
);
impl PageCopies {
    pub fn new() -> Self {
        Self(alloc::collections::BTreeMap::new(), alloc::collections::BTreeSet::new())
    }
    /// Before copying: the mappings to copy, each object once per mapping.
    pub fn note_mappings<'a>(&mut self, objects: impl Iterator<Item = &'a Memory>) -> Result<(), Error> {
        let mut seen = alloc::collections::BTreeSet::new();
        for memory in objects {
            memory.visit_arrays(&mut |array| {
                if !seen.insert(array) {
                    self.1.insert(array);
                }
            });
        }
        Ok(())
    }
}
impl Drop for PageCopies {
    fn drop(&mut self) {
        // This index belongs to fork preparation, which holds no address-space
        // lock. Its per-page references can be numerous even after copying ends.
        let mut done = 0;
        while let Some((_, page)) = self.0.pop_first() {
            drop(page);
            done += 1;
            if done % FORK_WINDOW_PAGES == 0 {
                crate::sched::preemption_window();
            }
        }
    }
}

/// What a page of memory is, for fork: a resident frame, or a demand-zero frame slot with no frame yet.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PageKey {
    Frame(u64),
    Zero(usize, u32),
    /// In a demand-zero chunk never touched, of an array only one copied mapping covers.
    Untouched,
}

/// A page's state beside its frame's page-aligned address, in a `FrameSet` frame or a `Pages` slot. INHERITED: a fork's
/// child got it from its parent and hasn't paid for it. COW: it may be shared, copy-on-write, with frames of other
/// processes: `sharers` says how many.
const INHERITED: u64 = 1;
const COW: u64 = 2;
/// Reclaim has stored the page's contents (`reclaim`): the address bits are its handle in the compressed store
/// (`store`), 0 for a page of zeroes, which takes no room there. It has no frame and keeps its charge; a touch restores
/// it into a fresh one (`reclaim::restore`). Never with INHERITED or COW.
const STORED: u64 = 4;
/// Reclaim is storing this resident frame: no translation reaches it now, and a touch takes it back, unstored.
const EVICTING: u64 = 8;
/// How many of reclaim's passes the page has stayed unmapped through (0 to 3).
const AGE_SHIFT: u32 = 4;
const AGE: u64 = 3 << AGE_SHIFT;
/// Reclaim found the page doesn't compress: it isn't tried again until it is touched.
const DENSE: u64 = 1 << 6;
const ADDRESS: u64 = !(PAGE - 1);

/// The frame a page's state holds: 0 for none, as for a page never touched, one stored, or one being stored.
fn resident(state: u64) -> u64 {
    if state & (STORED | EVICTING) != 0 { 0 } else { state & ADDRESS }
}
/// For each physical frame, how many frames besides one hold it, copy-on-write: a table of counts per GiB of physical
/// memory, made when a fork first shares a frame in it (512 KiB each) and kept. A frame leaves the count by being
/// freed or by being written, which gives the writer a copy; the last holder finds the count 0 and keeps the frame.
const SHARERS_GIB: usize = 1024;
const FRAMES_PER_GIB: usize = 1 << 18;
static SHARERS: [core::sync::atomic::AtomicPtr<core::sync::atomic::AtomicU16>; SHARERS_GIB] =
    [const { core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()) }; SHARERS_GIB];

/// `phys`'s count, made if `make` and missing; None past the table, or if it can't be made.
fn sharers(phys: u64, make: bool) -> Option<&'static core::sync::atomic::AtomicU16> {
    let frame = (phys / PAGE) as usize;
    let slot = SHARERS.get(frame / FRAMES_PER_GIB)?;
    let mut table = slot.load(Ordering::Acquire);
    if table.is_null() {
        if !make {
            return None;
        }
        let mut counts = Vec::new();
        counts.try_reserve_exact(FRAMES_PER_GIB).ok()?;
        counts.resize_with(FRAMES_PER_GIB, || core::sync::atomic::AtomicU16::new(0));
        let fresh = Box::into_raw(counts.into_boxed_slice()) as *mut core::sync::atomic::AtomicU16;
        table = match slot.compare_exchange(core::ptr::null_mut(), fresh, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => fresh,
            Err(theirs) => {
                // SAFETY: made above, published to no one.
                drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(fresh, FRAMES_PER_GIB)) });
                theirs
            }
        };
    }
    // SAFETY: a published table of FRAMES_PER_GIB counts, never freed.
    Some(unsafe { &*table.add(frame % FRAMES_PER_GIB) })
}

/// One holder of a frame marked COW is going: true if another holder keeps it.
fn release_shared(phys: u64) -> bool {
    sharers(phys, false).is_some_and(|count| count.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| c.checked_sub(1)).is_ok())
}

/// Frames allocated together, each freed when its last reference goes. A kernel heap object per page would make a
/// gigabyte a quarter of a million allocations in a first-fit list, with the heap lock held and interrupts off (15 s
/// on a Mac Pro, results/dross/stall-fix-20261103); references to these cost only counts. A demand-zero frame is 0
/// until the first touch allocates, zeroes and charges it; it never changes after that.
struct FrameSet {
    frames: Vec<Frame>,
    /// For the frames not yet freed (and, for demand-zero sets, the set's own metadata).
    charge: spin::Mutex<Charge>,
}

struct Frame {
    phys: AtomicU64,
    references: AtomicU32,
}

struct PageRef {
    set: Arc<FrameSet>,
    index: u32,
}

impl FrameSet {
    /// Takes ownership of `frames` and `charge`; the caller makes a reference to each frame with `page`.
    fn new_for_fork(
        frames: impl ExactSizeIterator<Item = u64>,
        charge: Charge,
    ) -> Result<Arc<Self>, Error> {
        let mut v = Vec::new();
        v.try_reserve_exact(frames.len())
            .map_err(|_| Error::NoMemory)?;
        for (index, phys) in frames.enumerate() {
            if index % FORK_WINDOW_PAGES == 0 {
                fork_checkpoint()?;
            }
            v.push(Frame {
                phys: AtomicU64::new(phys),
                references: AtomicU32::new(0),
            });
        }
        Ok(Arc::new(Self {
            frames: v,
            charge: spin::Mutex::new(charge),
        }))
    }

    /// `count` demand-zero frames, whose frames `charge`'s account pays for as they are touched.
    fn demand_zero(count: usize, charge: Charge) -> Result<Arc<Self>, Error> {
        let mut v = Vec::new();
        v.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
        v.resize_with(count, || Frame {
            phys: AtomicU64::new(0),
            references: AtomicU32::new(0),
        });
        Ok(Arc::new(Self {
            frames: v,
            charge: spin::Mutex::new(charge),
        }))
    }

    fn page(self: &Arc<Self>, index: usize) -> PageRef {
        self.frames[index]
            .references
            .fetch_add(1, Ordering::Relaxed);
        PageRef {
            set: self.clone(),
            index: index as u32,
        }
    }
}

impl PageRef {
    fn phys(&self) -> u64 {
        resident(self.set.frames[self.index as usize].phys.load(Ordering::Acquire))
    }
    /// Its state word, for reclaim.
    fn state(&self) -> &AtomicU64 {
        &self.set.frames[self.index as usize].phys
    }
    /// Whether the frame may be shared copy-on-write, so that a write must first make it private.
    fn cow(&self) -> bool {
        self.set.frames[self.index as usize].phys.load(Ordering::Acquire) & COW != 0
    }
    /// The frame's identity: stable when a copy-on-write break moves it to another physical frame.
    fn identity(&self) -> usize {
        &self.set.frames[self.index as usize] as *const Frame as usize
    }

    /// Whether no other reference holds this frame: no other page array reaches it.
    fn alone(&self) -> bool {
        self.set.frames[self.index as usize].references.load(Ordering::Acquire) == 1
    }

    /// Whether another frame shares this one's physical frame now.
    fn shared(&self) -> bool {
        let state = self.set.frames[self.index as usize].phys.load(Ordering::Acquire);
        state & COW != 0 && sharers(state & ADDRESS, false).is_some_and(|count| count.load(Ordering::Acquire) != 0)
    }

    /// For fork: shares the frame copy-on-write with a frame the caller makes from the address this returns. None if
    /// it has no frame yet, or another page array holds it too (an alias the copy must keep as one).
    fn share(&self) -> Option<u64> {
        let frame = &self.set.frames[self.index as usize];
        if frame.references.load(Ordering::Acquire) != 1 {
            return None;
        }
        loop {
            let state = frame.phys.load(Ordering::Acquire);
            let phys = resident(state);
            if phys == 0 {
                return None;
            }
            let count = sharers(phys, true)?;
            if count.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| c.checked_add(1)).is_err() {
                return None;
            }
            // Against a write making it private meanwhile, which changes the state.
            if frame.phys.compare_exchange(state, state | COW, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                return Some(phys);
            }
            count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Before a write: makes the frame this page's alone, copying it if another frame shares it, and charging it if
    /// it was inherited. True if it moved to another physical frame, whose old mappings must go.
    fn make_private(&self) -> Result<bool, Error> {
        let frame = &self.set.frames[self.index as usize];
        let first = frame.phys.load(Ordering::Acquire);
        if first & (COW | INHERITED) == 0 {
            return Ok(false);
        }
        let inherited = first & INHERITED != 0;
        if inherited {
            self.set.charge.lock().grow(PAGE)?;
        }
        let mut fresh = 0;
        let result = loop {
            let state = frame.phys.load(Ordering::Acquire);
            let phys = state & ADDRESS;
            if state & (COW | INHERITED) == 0 {
                // Another thread made it private first, and paid for it.
                if inherited {
                    drop(self.set.charge.lock().split(PAGE));
                }
                break Ok(false);
            }
            let count = sharers(phys, false).filter(|count| count.load(Ordering::Acquire) != 0);
            if state & COW == 0 || count.is_none() {
                // This frame's alone: it keeps it.
                if frame.phys.compare_exchange(state, phys, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    break Ok(false);
                }
                continue;
            }
            if fresh == 0 {
                fresh = match allocate(1, PAGE, u64::MAX) {
                    Some(fresh) => fresh,
                    None => {
                        if inherited {
                            drop(self.set.charge.lock().split(PAGE));
                        }
                        return Err(Error::NoMemory);
                    }
                };
            }
            // Copied while the old frame is surely held (by this one), then this holder leaves the count.
            // SAFETY: both resident RAM; the fresh frame is ours.
            unsafe { core::ptr::copy_nonoverlapping(mem::virt(phys) as *const u8, mem::virt(fresh) as *mut u8, PAGE as usize) };
            if frame.phys.compare_exchange(state, fresh, Ordering::AcqRel, Ordering::Acquire).is_err() {
                continue;
            }
            if count.unwrap().fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| c.checked_sub(1)).is_err() {
                // The others went meanwhile: the old frame is this one's alone, and unused now.
                mem::free_phys(phys, 1);
            }
            fresh = 0;
            break Ok(true);
        };
        if fresh != 0 {
            mem::free_phys(fresh, 1);
        }
        result
    }

    fn key(&self) -> PageKey {
        let state = self.state().load(Ordering::Acquire);
        // A page reclaim holds has contents but no frame: its caller restores it first (`Memory::restore_all`). Frame
        // 0 is what a pager's page with no frame gives, which callers refuse.
        if state & EVICTING != 0 || state & STORED != 0 && state & ADDRESS != 0 {
            return PageKey::Frame(0);
        }
        match resident(state) {
            0 => PageKey::Zero(Arc::as_ptr(&self.set) as usize, self.index),
            phys => PageKey::Frame(phys),
        }
    }
    /// The frame, allocated, zeroed and charged now if the page has none, or restored if reclaim stored it. Holds no
    /// lock but the charge's.
    fn fill(&self) -> Result<u64, Error> {
        let frame = &self.set.frames[self.index as usize];
        let state = frame.phys.load(Ordering::Acquire);
        if state & (STORED | EVICTING) != 0 {
            return reclaim::restore(&frame.phys);
        }
        let phys = state & ADDRESS;
        if phys != 0 {
            return Ok(phys);
        }
        self.set.charge.lock().grow(PAGE)?;
        let Some(fresh) = allocate(1, PAGE, u64::MAX) else {
            drop(self.set.charge.lock().split(PAGE));
            return Err(Error::NoMemory);
        };
        mem::zero_phys(fresh, 1);
        match frame.phys.compare_exchange(0, fresh, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(fresh),
            // Another CPU touched it first.
            Err(theirs) => {
                mem::free_phys(fresh, 1);
                drop(self.set.charge.lock().split(PAGE));
                Ok(theirs & ADDRESS)
            }
        }
    }
}

/// Pages per chunk of a page array: a demand-zero array makes a chunk's metadata when one of its pages is first
/// touched, so an untouched gigabyte costs a pointer per 2 MiB.
const CHUNK: usize = 512;
/// Kernel memory a demand-zero chunk costs, charged with its frames: its references and its frame set.
pub(crate) const CHUNK_METADATA: u64 = (CHUNK * 32) as u64;

struct Chunk {
    slots: Vec<core::cell::UnsafeCell<core::mem::MaybeUninit<PageRef>>>,
    /// Slots holding a reference: those some view covered when the chunk was made, until the last view goes.
    live: [AtomicU64; CHUNK / 64],
}

/// Page references that views share by range. Each page's reference is held while some view covers it, counted per
/// run of pages rather than per page: a view of a range costs a few boundary updates, not a pass over its pages.
struct PageArray {
    len: usize,
    chunks: Vec<core::sync::atomic::AtomicPtr<Chunk>>,
    /// Views covering [key, next key); the last key is the length, covered by none. Chunks are made and slots
    /// dropped under it.
    coverage: spin::Mutex<alloc::collections::BTreeMap<usize, u32>>,
    /// For a demand-zero array: who pays for chunks as they are made.
    account: Option<Arc<Account>>,
    /// Bumped before a fork shares frames of this array, 0 once a pass found none still shared: a vfork, which must
    /// make shared pages private, then needn't look through every page (`Memory::shares`).
    shares: AtomicU64,
}
// SAFETY: a page's reference is read only while a view covers it, and dropped once, under `coverage`, when the last
// view covering it goes; a chunk is published once, complete; PageRef itself is Send and Sync.
unsafe impl Sync for PageArray {}
unsafe impl Send for PageArray {}

impl PageArray {
    fn empty(len: usize, account: Option<Arc<Account>>) -> Result<PageArray, Error> {
        let mut chunks = Vec::new();
        chunks
            .try_reserve_exact(len.div_ceil(CHUNK))
            .map_err(|_| Error::NoMemory)?;
        chunks.resize_with(len.div_ceil(CHUNK), || {
            core::sync::atomic::AtomicPtr::new(core::ptr::null_mut())
        });
        let mut coverage = alloc::collections::BTreeMap::new();
        coverage.insert(0, 1);
        coverage.insert(len, 0);
        Ok(PageArray {
            len,
            chunks,
            coverage: spin::Mutex::new(coverage),
            account,
            shares: AtomicU64::new(0),
        })
    }
    fn covering(array: PageArray) -> PageRange {
        let len = array.len;
        PageRange {
            array: Arc::new(array),
            start: 0,
            len,
        }
    }

    /// `len` pages with no frames: each is allocated, zeroed and charged to `account` when first touched.
    fn demand_zero(len: usize, account: Arc<Account>) -> Result<PageRange, Error> {
        Ok(Self::covering(Self::empty(len, Some(account))?))
    }

    /// A demand-zero array whose chunks `fill` makes now, from its references in order, or leaves to be made when
    /// first touched (None).
    fn with_chunks(
        len: usize,
        account: Arc<Account>,
        mut fill: impl FnMut(usize, usize) -> Result<Option<Vec<PageRef>>, Error>,
    ) -> Result<PageRange, Error> {
        let array = Self::empty(len, Some(account))?;
        for (index, chunk) in array.chunks.iter().enumerate() {
            let count = CHUNK.min(len - index * CHUNK);
            let Some(pages) = fill(index * CHUNK, count)? else {
                continue;
            };
            let mut slots = Vec::new();
            slots.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
            slots.extend(
                pages
                    .into_iter()
                    .map(|page| core::cell::UnsafeCell::new(core::mem::MaybeUninit::new(page))),
            );
            let live = [const { AtomicU64::new(0) }; CHUNK / 64];
            for i in 0..count {
                live[i / 64].fetch_or(1 << (i % 64), Ordering::Relaxed);
            }
            chunk.store(Box::into_raw(Box::new(Chunk { slots, live })), Ordering::Release);
        }
        Ok(Self::covering(array))
    }

    /// For fork: Untouched for a page whose demand-zero chunk was never made, unless `aliased` names this array.
    fn fork_key(&self, index: usize, aliased: &alloc::collections::BTreeSet<usize>) -> Result<PageKey, Error> {
        if self.account.is_some()
            && self.chunk(index).is_none()
            && !aliased.contains(&(self as *const PageArray as usize))
        {
            return Ok(PageKey::Untouched);
        }
        self.key(index)
    }

    fn chunk(&self, index: usize) -> Option<&Chunk> {
        // SAFETY: published complete with Release, freed only when the array goes.
        unsafe { self.chunks[index / CHUNK].load(Ordering::Acquire).as_ref() }
    }

    /// The reference for `index`, which the caller's view covers; None in a demand-zero chunk not made yet.
    fn slot(&self, index: usize) -> Option<&PageRef> {
        let chunk = self.chunk(index)?;
        // SAFETY: covered, so live since the chunk was made.
        Some(unsafe { (*chunk.slots[index % CHUNK].get()).assume_init_ref() })
    }

    fn phys(&self, index: usize) -> u64 {
        self.slot(index).map_or(0, PageRef::phys)
    }

    /// The reference for `index`, making its chunk if the array is demand-zero and it has none.
    fn slot_made(&self, index: usize) -> Result<&PageRef, Error> {
        if let Some(slot) = self.slot(index) {
            return Ok(slot);
        }
        let account = self.account.as_ref().expect("every chunk of a copy is made with it");
        let coverage = self.coverage.lock();
        let at = &self.chunks[index / CHUNK];
        if at.load(Ordering::Acquire).is_null() {
            let base = index / CHUNK * CHUNK;
            let count = CHUNK.min(self.len - base);
            let set = FrameSet::demand_zero(count, account.reserve(CHUNK_METADATA)?)?;
            let mut slots = Vec::new();
            slots.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
            let live = [const { AtomicU64::new(0) }; CHUNK / 64];
            for i in 0..count {
                let (_, &views) = coverage.range(..=base + i).next_back().unwrap();
                slots.push(core::cell::UnsafeCell::new(if views != 0 {
                    live[i / 64].fetch_or(1 << (i % 64), Ordering::Relaxed);
                    core::mem::MaybeUninit::new(set.page(i))
                } else {
                    core::mem::MaybeUninit::uninit()
                }));
            }
            at.store(Box::into_raw(Box::new(Chunk { slots, live })), Ordering::Release);
        }
        drop(coverage);
        Ok(self.slot(index).unwrap())
    }

    /// The frame for `index`, allocating a demand-zero one now.
    fn fill(&self, index: usize) -> Result<u64, Error> {
        self.slot_made(index)?.fill()
    }

    fn key(&self, index: usize) -> Result<PageKey, Error> {
        Ok(self.slot_made(index)?.key())
    }

    /// Makes `at` a boundary of the coverage runs.
    fn cut(coverage: &mut alloc::collections::BTreeMap<usize, u32>, at: usize) {
        let count = *coverage.range(..=at).next_back().unwrap().1;
        coverage.entry(at).or_insert(count);
    }

    /// Adds a view of [start, end), which an existing view covers.
    fn retain(&self, start: usize, end: usize) {
        let mut coverage = self.coverage.lock();
        Self::cut(&mut coverage, start);
        Self::cut(&mut coverage, end);
        for (_, count) in coverage.range_mut(start..end) {
            *count += 1;
        }
        Self::merge(&mut coverage, start, end);
    }

    /// Drops the references of [start, stop). The caller holds `coverage`, and no view covers them.
    fn drop_slots(&self, start: usize, stop: usize) {
        let mut index = start;
        while index < stop {
            let pointer = self.chunks[index / CHUNK].load(Ordering::Acquire);
            let next = ((index / CHUNK + 1) * CHUNK).min(stop);
            // SAFETY: published, and its slots change only under `coverage`, which the caller holds.
            if let Some(chunk) = unsafe { pointer.as_ref() } {
                for i in index % CHUNK..index % CHUNK + (next - index) {
                    if chunk.live[i / 64].fetch_and(!(1 << (i % 64)), Ordering::Relaxed) & 1 << (i % 64) != 0 {
                        // SAFETY: live, and the last view covering it is going.
                        unsafe { (*chunk.slots[i].get()).assume_init_drop() };
                    }
                }
            }
            index = next;
        }
    }

    /// Ends a view of [start, end): the references to the pages no other view covers go.
    fn release(&self, start: usize, end: usize) {
        if start == end {
            return;
        }
        let mut coverage = self.coverage.lock();
        Self::cut(&mut coverage, start);
        Self::cut(&mut coverage, end);
        let mut gone = Vec::new();
        let mut runs = coverage.range_mut(start..=end).peekable();
        while let Some((&at, count)) = runs.next() {
            if at == end {
                break;
            }
            *count -= 1;
            if *count == 0 {
                let stop = runs.peek().map_or(end, |(next, _)| **next);
                // Without a temporary on failure: the runs are dropped one at a time below instead.
                if gone.try_reserve(1).is_ok() {
                    gone.push((at, stop));
                } else {
                    self.drop_slots(at, stop);
                }
            }
        }
        for (at, stop) in gone {
            self.drop_slots(at, stop);
        }
        Self::merge(&mut coverage, start, end);
    }

    /// Drops boundaries in [start, end] between runs with equal counts.
    fn merge(coverage: &mut alloc::collections::BTreeMap<usize, u32>, start: usize, end: usize) {
        for at in [start, end] {
            let Some((_, &before)) = coverage.range(..at).next_back() else {
                continue;
            };
            if coverage.get(&at) == Some(&before) && coverage.range(at + 1..).next().is_some() {
                coverage.remove(&at);
            }
        }
    }
}
impl Drop for PageArray {
    fn drop(&mut self) {
        // Every view has gone, so every slot was dropped; only the chunks remain.
        for chunk in &self.chunks {
            let pointer = chunk.load(Ordering::Acquire);
            if !pointer.is_null() {
                // SAFETY: made with Box::into_raw, and nothing refers to it any more.
                drop(unsafe { Box::from_raw(pointer) });
            }
        }
    }
}

/// A view of [start, start+len) of a page array.
struct PageRange {
    array: Arc<PageArray>,
    start: usize,
    len: usize,
}
impl PageRange {
    fn phys(&self, index: usize) -> u64 {
        assert!(index < self.len);
        self.array.phys(self.start + index)
    }
    fn page(&self, index: usize) -> Option<&PageRef> {
        assert!(index < self.len);
        self.array.slot(self.start + index)
    }
    fn fill(&self, index: usize) -> Result<u64, Error> {
        assert!(index < self.len);
        self.array.fill(self.start + index)
    }
    fn fork_key(&self, index: usize, aliased: &alloc::collections::BTreeSet<usize>) -> Result<PageKey, Error> {
        assert!(index < self.len);
        self.array.fork_key(self.start + index, aliased)
    }
    /// A view of [offset, offset+len) of this one.
    fn view(&self, offset: usize, len: usize) -> PageRange {
        let start = self.start + offset;
        self.array.retain(start, start + len);
        PageRange {
            array: self.array.clone(),
            start,
            len,
        }
    }
    /// Releases the last `count` pages of this view.
    fn shrink(&mut self, count: usize) {
        let end = self.start + self.len;
        self.array.release(end - count, end);
        self.len -= count;
    }
}
impl Drop for PageRange {
    fn drop(&mut self) {
        self.array.release(self.start, self.start + self.len);
    }
}

impl Clone for PageRef {
    fn clone(&self) -> PageRef {
        self.set.page(self.index as usize)
    }
}

impl Drop for PageRef {
    fn drop(&mut self) {
        let frame = &self.set.frames[self.index as usize];
        if frame.references.fetch_sub(1, Ordering::AcqRel) == 1 {
            let state = frame.phys.load(Ordering::Acquire);
            if state & STORED != 0 {
                reclaim::forget(state);
                // Stored pages keep their charge, and are never inherited.
                drop(self.set.charge.lock().split(PAGE));
                return;
            }
            // A page being stored is held by reclaim's reference to its memory: its frame is still the page's.
            let phys = state & ADDRESS;
            if phys != 0 {
                if state & COW == 0 || !release_shared(phys) {
                    mem::free_phys(phys, 1);
                }
                // An inherited frame was never charged here.
                if state & INHERITED == 0 {
                    drop(self.set.charge.lock().split(PAGE));
                }
            }
        }
    }
}

pub struct Memory {
    paged: bool,
    /// Reclaim may have stored some of its pages: like demand-zero memory, a page may have no frame until touched
    /// (`is_paged`). Set, under the only mapping's address-space lock, before the first page leaves; never cleared.
    reclaimed: core::sync::atomic::AtomicBool,
    depth: u8,
    _metadata: Option<Charge>,
    retirement: Option<retirement::Reserve>,
    _lease: Option<Arc<crate::ipc::ChannelEnd>>,
    size: u64,
    kind: Kind,
    writable: bool,
    _charge: Option<Charge>,
}

/// Reclaim only cache-owned references, outside the frame allocator lock.
fn allocate(pages: usize, align: u64, ceiling: u64) -> Option<u64> {
    if let Some(p) = mem::alloc_phys(pages, align, ceiling) {
        return Some(p);
    }
    if reclaim_memory() {
        return mem::alloc_phys(pages, align, ceiling);
    }
    None
}

fn reclaim_memory() -> bool {
    crate::heap::drain_classes();
    let before = mem::free_bytes();
    let reclaimed = crate::ipc::collect_cycles() != 0;
    // No interrupt window is permitted by arbitrary allocation callers. This
    // preserves synchronous pressure reclaim and remains an explicit gap.
    retirement::pressure_finish();
    reclaimed || mem::free_bytes() > before
}
fn ensure_free(bytes: u64) -> Result<(), Error> {
    if bytes > mem::free_bytes() {
        reclaim_memory();
    }
    if bytes > mem::free_bytes() {
        Err(Error::NoMemory)
    } else {
        Ok(())
    }
}

impl Memory {
    /// Kernel-private contiguous metadata backing. No physical address is exposed by a syscall.
    pub fn dma_noncached(bytes: u64) -> Result<Memory, Error> {
        Self::dma_noncached_in(bytes,crate::account::current())
    }
    pub fn dma_noncached_in(bytes: u64, account: Arc<Account>) -> Result<Memory, Error> {
        if bytes == 0 || bytes % PAGE != 0 || bytes > crate::dma_noncached::BYTES { return Err(Error::InvalidArgs); }
        let charge = account.reserve(bytes)?;
        let physical = crate::dma_noncached::allocate(bytes)?;
        Ok(Memory { reclaimed: Default::default(), paged:false,depth:0,_metadata:None,_lease:None,size:bytes,
            kind:Kind::DmaNoncached(physical),writable:true,_charge:Some(charge),retirement:None })
    }
    /// Only the owned private pool kind, never borrowed firmware, display memory, or a caller flag.
    pub fn is_dma_noncached(&self) -> bool { matches!(self.kind,Kind::DmaNoncached(_)) }
    /// CPU page-table policy. Both kinds refuse all generic RAM views and COW paths.
    pub fn is_normal_noncached(&self) -> bool {
        matches!(self.kind,Kind::DmaNoncached(_) | Kind::FirmwareNoncached(_))
    }
    /// Kernel-only PAS metadata staging address. Borrowed firmware cannot acquire this authority.
    pub fn dma_noncached_physical(&self) -> Option<u64> {
        match self.kind { Kind::DmaNoncached(physical) => Some(physical), _ => None }
    }
    /// # Safety
    /// Caller has source-validated the complete page-aligned range against an explicit FDT no-map
    /// reservation and proved that no WB alias exists. The range stays firmware-owned forever.
    pub unsafe fn firmware_noncached(physical: u64, bytes: u64) -> Result<Memory, Error> {
        if bytes == 0 || (physical | bytes) % PAGE != 0 || physical.checked_add(bytes).is_none() {
            return Err(Error::InvalidArgs);
        }
        #[cfg(not(target_arch = "aarch64"))]
        return Err(Error::NotSupported);
        #[cfg(target_arch = "aarch64")]
        Ok(Memory { reclaimed: Default::default(), paged:false,depth:0,_metadata:None,_lease:None,size:bytes,
            kind:Kind::FirmwareNoncached(physical),writable:false,_charge:None,retirement:None })
    }
    /// As `firmware_noncached`, writable when asked: SMEM's pair partition, which its service writes.
    /// # Safety
    /// As `firmware_noncached`.
    pub unsafe fn firmware_noncached_with(physical: u64, bytes: u64, writable: bool) -> Result<Memory, Error> {
        let mut memory = unsafe { Self::firmware_noncached(physical, bytes) }?;
        memory.writable = writable;
        Ok(memory)
    }
    pub fn anonymous(size: u64, contiguous: bool, below_4g: bool) -> Result<Memory, Error> {
        Self::anonymous_in(size, contiguous, below_4g, crate::account::current())
    }

    pub fn anonymous_in(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Arc<Account>,
    ) -> Result<Memory, Error> {
        Self::allocate_in(size, contiguous, below_4g, account, false)
    }

    /// `anonymous_in` for a caller that holds no spin lock: gigabytes take a second to zero, and this CPU keeps taking
    /// interrupts and running other threads meanwhile.
    pub fn anonymous_preemptible(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Arc<Account>,
    ) -> Result<Memory, Error> {
        Self::allocate_in(size, contiguous, below_4g, account, true)
    }

    fn allocate_in(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Arc<Account>,
        preemptible: bool,
    ) -> Result<Memory, Error> {
        if size == 0 || size % PAGE != 0 || size > 1 << 40 {
            return Err(Error::InvalidArgs);
        }
        let charge = match account.reserve(size) {
            Ok(charge) => charge,
            Err(error) if retirement::pending() => {
                retirement::pressure_finish();
                account.reserve(size).map_err(|_| error)?
            }
            Err(error) => return Err(error),
        };
        // Reserve cleanup custody before acquiring any frame.
        let mut retirement = if contiguous { None } else { Some(retirement::Reserve::new()?) };
        if preemptible {
            reclaim::reserve(size);
        }
        ensure_free(size)?;
        let pages = (size / PAGE) as usize;
        let ceiling = if below_4g { 1 << 32 } else { u64::MAX };
        let kind = if contiguous {
            // Complete device granules need their own aligned backing (Apple DART uses 16 KiB).
            let align = size.next_power_of_two().min(2 << 20);
            let p = allocate(pages, align, ceiling).ok_or(Error::NoMemory)?;
            let mut done = 0;
            while done < pages {
                let n = (pages - done).min(WINDOW_PAGES);
                mem::zero_phys(p + done as u64 * PAGE, n);
                done += n;
                if preemptible {
                    crate::sched::preemption_window();
                }
            }
            Kind::Contiguous(p)
        } else {
            let mut v = Vec::new();
            if v.try_reserve_exact(pages).is_err() {
                retirement::pressure_finish();
                v.try_reserve_exact(pages).map_err(|_| Error::NoMemory)?;
            }
            ensure_free(size)?;
            for i in 0..pages {
                if preemptible && i % WINDOW_PAGES == 0 {
                    crate::sched::preemption_window();
                }
                match allocate(1, PAGE, ceiling) {
                    Some(p) => {
                        mem::zero_phys(p, 1);
                        v.push(AtomicU64::new(p));
                    }
                    None => {
                        // No scan, allocation or interrupt window under an
                        // arbitrary constructor caller's locks. Unpublished
                        // backing and its full reservation stay owned together.
                        retirement.take().expect("owned rollback reserve").retire(
                            v, Some(charge), None);
                        return Err(Error::NoMemory);
                    }
                }
            }
            Kind::Pages(v)
        };
        Ok(Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement,
            _lease: None,
            size,
            kind,
            writable: true,
            _charge: Some(charge),
        })
    }

    /// Anonymous Linux memory can release pages independently when a mapping splits.
    /// Explicit handles to the original object still retain that object's full backing.
    pub fn anonymous_paged(size: u64) -> Result<Memory, Error> {
        Self::anonymous_paged_in(size, crate::account::current())
    }

    /// Demand-zero: no frame until a page is first touched, when it is allocated, zeroed and charged to `account`
    /// (with its chunk's metadata, `CHUNK_METADATA` per 2 MiB touched). Now only a pointer per 2 MiB is charged. A
    /// touch the account or the machine can't pay for kills the process (`AddressSpace::fault`).
    pub fn anonymous_paged_in(size: u64, account: Arc<Account>) -> Result<Memory, Error> {
        if size == 0 || size % PAGE != 0 || size > 1 << 40 {
            return Err(Error::InvalidArgs);
        }
        let count = (size / PAGE) as usize;
        let metadata = account.reserve(VIEW_METADATA + count.div_ceil(CHUNK) as u64 * 8)?;
        Ok(Memory {
            reclaimed: Default::default(),
            paged: true,
            depth: 0,
            _metadata: Some(metadata),
            retirement: None,
            _lease: None,
            size,
            kind: Kind::SharedPages(PageArray::demand_zero(count, account)?),
            writable: true,
            _charge: None,
        })
    }

    /// Eager fork copies each resident page of [offset, offset+len) once, preserving aliases across views and
    /// mappings; the copy is `len` bytes long. A demand-zero page with no frame stays one in the copy (shared with
    /// its other aliases there), and costs nothing until touched. The caller owns its preparation state and holds no
    /// spin lock: pages a pager hasn't filled yet are brought in first, which can wait for the pager.
    /// With `share`, a resident page of a page array is shared copy-on-write rather than copied: the copy pays for it
    /// when it first writes it (`make_private`). The caller then write-protects its own mappings of the shared pages.
    pub fn copy_for_fork(
        &self,
        offset: u64,
        len: u64,
        account: Arc<Account>,
        copies: &mut PageCopies,
        share: bool,
    ) -> Result<Memory, Error> {
        if !self.is_ram() {
            return Err(Error::AccessDenied);
        }
        if offset % PAGE != 0
            || len % PAGE != 0
            || len == 0
            || offset.checked_add(len).is_none_or(|end| end > self.size)
        {
            return Err(Error::OutOfRange);
        }
        let first = (offset / PAGE) as usize;
        let count = (len / PAGE) as usize;
        // Pages reclaim stored come back first: a copy is of contents, which they have only in the store. The fork
        // holds this memory, so reclaim can't take them again meanwhile.
        if self.reclaimed_any() {
            self.fault_in_with(offset, len, false)?;
        }
        // The pages not copied yet, once each: frees what it holds if a later step fails.
        struct Fresh(Vec<(u64, u64)>);
        impl Drop for Fresh {
            fn drop(&mut self) {
                for (index, &(_, phys)) in self.0.iter().enumerate() {
                    mem::free_phys(phys, 1);
                    if (index + 1) % FORK_WINDOW_PAGES == 0 {
                        crate::sched::preemption_window();
                    }
                }
            }
        }
        // Only pages no other view reaches, such as a window another process took: a break couldn't move a frame
        // under its mappings.
        let share = share && matches!(&self.kind, Kind::SharedPages(pages) if Arc::strong_count(&pages.array) == 1);
        if let (true, Kind::SharedPages(pages)) = (share, &self.kind) {
            pages.array.shares.fetch_add(1, Ordering::AcqRel);
        }
        if share {
            if let Kind::SharedPages(pages) = &self.kind {
                if !copies.1.contains(&(Arc::as_ptr(&pages.array) as usize))
                    && (first..first + count).all(|i| pages.page(i).is_none_or(|page| page.alone()))
                {
                    return self.share_for_fork(pages, first, count, account);
                }
            }
        }
        let mut fresh = Fresh(Vec::new());
        // Frames shared with the copy and not yet in one of its frame sets: given back if a later step fails.
        struct Inherited(Vec<u64>);
        impl Drop for Inherited {
            fn drop(&mut self) {
                for &phys in &self.0 {
                    release_shared(phys);
                }
            }
        }
        let mut inherited = Inherited(Vec::new());
        let mut seen = alloc::collections::BTreeSet::new();
        let mut zeros = Vec::new();
        // Charged a window at a time, before that window's frames are taken: a fork the account can't pay for
        // fails without first drawing on the machine's free memory.
        let mut charge: Option<Charge> = None;
        let mut sources = Vec::new();
        sources
            .try_reserve_exact(FORK_WINDOW_PAGES.min(count))
            .map_err(|_| Error::NoMemory)?;
        let mut window = 0;
        while window < count {
            fork_checkpoint()?;
            let n = (count - window).min(FORK_WINDOW_PAGES);
            let at = (first + window) as u64 * PAGE;
            // A page a pager hasn't filled has no frame (`page_phys` is 0): copying that would copy physical page 0.
            self.fault_in_with(at, n as u64 * PAGE, false)?;
            sources.clear();
            for index in first + window..first + window + n {
                let key = self.page_key(index, &copies.1)?;
                match key {
                    // Published frames never change, so this is a pager that answered without one.
                    PageKey::Frame(0) if self.is_paged() => return Err(Error::PeerClosed),
                    PageKey::Frame(source) => {
                        if !copies.0.contains_key(&key) && seen.insert(key) {
                            match self.page_ref(index).filter(|_| share).and_then(PageRef::share) {
                                Some(phys) if phys == source => {
                                    inherited.0.try_reserve(1).map_err(|_| {
                                        release_shared(phys);
                                        Error::NoMemory
                                    })?;
                                    inherited.0.push(phys);
                                }
                                other => {
                                    if let Some(phys) = other {
                                        release_shared(phys);
                                    }
                                    sources.push(source);
                                }
                            }
                        }
                    }
                    PageKey::Zero(..) => {
                        if !copies.0.contains_key(&key) && seen.insert(key) {
                            zeros.try_reserve(1).map_err(|_| Error::NoMemory)?;
                            zeros.push(key);
                        }
                    }
                    PageKey::Untouched => {}
                }
            }
            if !sources.is_empty() {
                let bytes = sources.len() as u64 * PAGE;
                let more = account.reserve(bytes)?;
                match &mut charge {
                    Some(charge) => charge.absorb(more),
                    None => charge = Some(more),
                }
                ensure_free(bytes)?;
                fresh
                    .0
                    .try_reserve(sources.len())
                    .map_err(|_| Error::NoMemory)?;
                for &source in &sources {
                    let phys = allocate(1, PAGE, u64::MAX).ok_or(Error::NoMemory)?;
                    // SAFETY: both frames are resident RAM, the destination is fresh.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            mem::virt(source) as *const u8,
                            mem::virt(phys) as *mut u8,
                            PAGE as usize,
                        )
                    };
                    fresh.0.push((source, phys));
                }
            }
            window += n;
        }
        let charge = match charge {
            Some(charge) => charge,
            None => account.reserve(0)?,
        };
        let set = FrameSet::new_for_fork(fresh.0.iter().map(|&(_, phys)| phys), charge)?;
        let made: Vec<(u64, u64)> = core::mem::take(&mut fresh.0);
        for (i, &(source, _)) in made.iter().enumerate() {
            // Once ownership moved to FrameSet, every fresh frame needs a
            // reference before cancellation can drop the set. Defer the killed
            // check until publication into the local index is complete.
            if i % FORK_WINDOW_PAGES == 0 {
                crate::sched::preemption_window();
            }
            copies.0.insert(PageKey::Frame(source), set.page(i));
        }
        if !inherited.0.is_empty() {
            let set = FrameSet::new_for_fork(inherited.0.iter().map(|&phys| phys | INHERITED | COW), account.reserve(0)?)?;
            let shared: Vec<u64> = core::mem::take(&mut inherited.0);
            for (i, &phys) in shared.iter().enumerate() {
                if i % FORK_WINDOW_PAGES == 0 {
                    crate::sched::preemption_window();
                }
                copies.0.insert(PageKey::Frame(phys), set.page(i));
            }
        }
        if !zeros.is_empty() {
            let set = FrameSet::demand_zero(zeros.len(), account.reserve(0)?)?;
            for (i, key) in zeros.into_iter().enumerate() {
                if i % FORK_WINDOW_PAGES == 0 {
                    crate::sched::preemption_window();
                }
                copies.0.insert(key, set.page(i));
            }
        }
        fork_checkpoint()?;
        // A chunk of the copy is made now if any page in it has a frame or an alias; otherwise it is made when
        // first touched. The parent may have touched pages since the pass above (the copy is no snapshot of
        // concurrent stores): a page whose frame or slot that pass didn't see is demand-zero in the copy.
        let mut demand_zero = false;
        let pages = PageArray::with_chunks(count, account.clone(), |start, n| {
            fork_checkpoint()?;
            let mut keys = Vec::new();
            keys.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
            for index in start..start + n {
                keys.push(self.page_key(first + index, &copies.1)?);
            }
            if keys.iter().all(|key| *key == PageKey::Untouched) {
                demand_zero = true;
                return Ok(None);
            }
            let unknown = keys.iter().filter(|key| !copies.0.contains_key(key)).count();
            let zero = if unknown != 0 {
                demand_zero = true;
                Some(FrameSet::demand_zero(unknown, account.reserve(0)?)?)
            } else {
                None
            };
            let mut made = Vec::new();
            made.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
            let mut next = 0;
            for key in &keys {
                made.push(match copies.0.get(key) {
                    Some(page) => {
                        demand_zero |= page.phys() == 0;
                        page.clone()
                    }
                    None => {
                        next += 1;
                        zero.as_ref().unwrap().page(next - 1)
                    }
                });
            }
            Ok(Some(made))
        })?;
        if share {
            pages.array.shares.store(1, Ordering::Release);
        }
        Ok(Memory {
            reclaimed: Default::default(),
            paged: demand_zero,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size: len,
            kind: Kind::SharedPages(pages),
            writable: self.writable,
            _charge: None,
        })
    }

    /// `copy_for_fork` of pages no other array or mapping reaches: the copy's chunks are made straight from this
    /// array's, each resident page shared, each made but untouched one a demand-zero page of the copy's own, with no
    /// index of what was copied.
    fn share_for_fork(&self, pages: &PageRange, first: usize, count: usize, account: Arc<Account>) -> Result<Memory, Error> {
        // Shared frames not yet behind a reference of the copy: given back if a step fails.
        struct Inherited(Vec<u64>);
        impl Drop for Inherited {
            fn drop(&mut self) {
                for &phys in &self.0 {
                    release_shared(phys);
                }
            }
        }
        let mut demand_zero = false;
        let array = PageArray::with_chunks(count, account.clone(), |start, n| {
            fork_checkpoint()?;
            if (start..start + n).all(|i| pages.page(first + i).is_none()) {
                demand_zero = true;
                return Ok(None);
            }
            let mut inherited = Inherited(Vec::new());
            inherited.0.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
            enum Plan { Shared, Copy(u64), Zero }
            let mut plan = Vec::new();
            plan.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
            for i in start..start + n {
                let page = pages.page(first + i);
                plan.push(match page.and_then(PageRef::share) {
                    Some(phys) => {
                        inherited.0.push(phys);
                        Plan::Shared
                    }
                    // A frame that can't be shared (its count is full) is copied.
                    None => match page.map_or(0, PageRef::phys) {
                        0 => Plan::Zero,
                        phys => Plan::Copy(phys),
                    },
                });
            }
            let shared = FrameSet::new_for_fork(inherited.0.iter().map(|&phys| phys | INHERITED | COW), account.reserve(0)?)?;
            let mut shared_refs = Vec::new();
            shared_refs.try_reserve_exact(inherited.0.len()).map_err(|_| Error::NoMemory)?;
            // The references now hold the shared frames: dropping them gives each back.
            shared_refs.extend((0..inherited.0.len()).map(|i| shared.page(i)));
            inherited.0.clear();
            let copied = plan.iter().filter(|p| matches!(p, Plan::Copy(_))).count();
            let mut fresh = Vec::new();
            fresh.try_reserve_exact(copied).map_err(|_| Error::NoMemory)?;
            let mut copy_refs = Vec::new();
            copy_refs.try_reserve_exact(copied).map_err(|_| Error::NoMemory)?;
            if copied != 0 {
                let charge = account.reserve(copied as u64 * PAGE)?;
                ensure_free(copied as u64 * PAGE)?;
                for entry in &plan {
                    if let Plan::Copy(source) = entry {
                        let Some(phys) = allocate(1, PAGE, u64::MAX) else {
                            fresh.iter().for_each(|&phys| mem::free_phys(phys, 1));
                            return Err(Error::NoMemory);
                        };
                        // SAFETY: both resident RAM, the destination fresh.
                        unsafe { core::ptr::copy_nonoverlapping(mem::virt(*source) as *const u8, mem::virt(phys) as *mut u8, PAGE as usize) };
                        fresh.push(phys);
                    }
                }
                let set = FrameSet::new_for_fork(fresh.iter().copied(), charge).inspect_err(|_| {
                    fresh.iter().for_each(|&phys| mem::free_phys(phys, 1));
                })?;
                // As with the shared frames: references hold them from here.
                copy_refs.extend((0..copied).map(|i| set.page(i)));
            }
            let zeros = plan.iter().filter(|p| matches!(p, Plan::Zero)).count();
            let zero = if zeros != 0 {
                demand_zero = true;
                Some(FrameSet::demand_zero(zeros, account.reserve(0)?)?)
            } else {
                None
            };
            let mut ordered = Vec::new();
            ordered.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
            let (mut shared_refs, mut copy_refs, mut next_zero) = (shared_refs.into_iter(), copy_refs.into_iter(), 0);
            for entry in plan {
                ordered.push(match entry {
                    Plan::Shared => shared_refs.next().unwrap(),
                    Plan::Copy(_) => copy_refs.next().unwrap(),
                    Plan::Zero => {
                        next_zero += 1;
                        zero.as_ref().unwrap().page(next_zero - 1)
                    }
                });
            }
            Ok(Some(ordered))
        })?;
        // Its frames are shared with this one's.
        array.array.shares.store(1, Ordering::Release);
        Ok(Memory {
            reclaimed: Default::default(),
            paged: demand_zero,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size: count as u64 * PAGE,
            kind: Kind::SharedPages(array),
            writable: self.writable,
            _charge: None,
        })
    }

    /// Release owned, unpublished copied backing in bounded reference batches.
    pub(crate) fn discard_copy(mut self) {
        if let Kind::SharedPages(pages) = &mut self.kind {
            while pages.len > 0 {
                pages.shrink(pages.len.min(FORK_WINDOW_PAGES));
                crate::sched::preemption_window();
            }
        }
    }

    /// Returns an independent view for range-owned backing; explicit native objects
    /// retain their original whole-object ownership contract. Charged to the current account.
    pub fn slice(&self, offset: u64, len: u64) -> Result<Option<Memory>, Error> {
        self.slice_in(offset, len, crate::account::current())
    }

    /// `slice` charged to `account`: an address space splitting a mapping charges itself. O(1) in the length.
    pub fn slice_in(&self, offset: u64, len: u64, account: Arc<Account>) -> Result<Option<Memory>, Error> {
        if offset % PAGE != 0
            || len % PAGE != 0
            || offset.checked_add(len).is_none_or(|end| end > self.size)
        {
            return Err(Error::OutOfRange);
        }
        let Kind::SharedPages(pages) = &self.kind else {
            return Ok(None);
        };
        let metadata = account.reserve(VIEW_METADATA)?;
        Ok(Some(Memory {
            // A view of pages reclaim stored has them too.
            reclaimed: core::sync::atomic::AtomicBool::new(self.reclaimed_any()),
            paged: self.paged,
            depth: 0,
            _metadata: Some(metadata),
            retirement: None,
            _lease: None,
            size: len,
            kind: Kind::SharedPages(pages.view((offset / PAGE) as usize, (len / PAGE) as usize)),
            writable: self.writable,
            _charge: None,
        }))
    }

    /// Memory with no frames yet, for `pager` to fill as it is touched. Charged in full; frames come as they are needed.
    pub fn paged(
        size: u64,
        pager: Arc<crate::ipc::ChannelEnd>,
        id: u64,
        account: Arc<Account>,
    ) -> Result<Memory, Error> {
        if size == 0 || size % PAGE != 0 || size > 1 << 40 {
            return Err(Error::InvalidArgs);
        }
        let charge = account.reserve(size)?;
        let pages = (size / PAGE) as usize;
        let words = pages.div_ceil(CLUSTER_PAGES).div_ceil(64);
        let zeros = |count: usize| -> Result<Vec<core::sync::atomic::AtomicU64>, Error> {
            let mut v = Vec::new();
            v.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
            v.resize_with(count, || core::sync::atomic::AtomicU64::new(0));
            Ok(v)
        };
        let paged = Paged {
            frames: zeros(pages)?,
            requested: zeros(words)?,
            failed: zeros(words)?,
            pager: {
                pager.hold();
                pager
            },
            id,
            answered: crate::sched::WaitCell::new(()),
        };
        Ok(Memory {
            reclaimed: Default::default(),
            paged: true,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size,
            kind: Kind::Paged(paged),
            writable: true,
            _charge: Some(charge),
        })
    }

    /// Whether any of it may still have no frame.
    pub fn is_paged(&self) -> bool {
        self.paged || self.reclaimed.load(Ordering::Acquire)
    }

    /// Whether reclaim may have stored any page this reaches.
    pub fn reclaimed_any(&self) -> bool {
        self.reclaimed.load(Ordering::Acquire)
            || match &self.kind {
                Kind::Slice(source, _) => source.reclaimed_any(),
                Kind::View(parts) => parts.iter().any(|part| part.reclaimed_any()),
                _ => false,
            }
    }

    /// Makes sure [offset, offset+len) has frames, waiting for the pager if not, and allocating demand-zero ones.
    /// Holds no lock, so may take a while.
    pub fn fault_in(&self, offset: u64, len: u64) -> Result<(), Error> {
        self.fault_in_with(offset, len, true)
    }

    /// `fault_in`, leaving demand-zero pages without frames unless `zero`.
    fn fault_in_with(&self, offset: u64, len: u64, zero: bool) -> Result<(), Error> {
        if let Kind::Slice(source, base) = &self.kind {
            return source.fault_in_with(base.checked_add(offset).ok_or(Error::OutOfRange)?, len, zero);
        }
        let end = offset
            .checked_add(len)
            .filter(|e| *e <= self.size)
            .ok_or(Error::OutOfRange)?;
        match &self.kind {
            Kind::Paged(paged) => {
                let mut page = (offset / PAGE) as usize;
                while (page as u64) * PAGE < end {
                    paged.load(page)?;
                    page += 1;
                }
                Ok(())
            }
            Kind::View(parts) => {
                let mut start = 0;
                for part in parts {
                    let stop = start + part.size;
                    if offset < stop && start < end {
                        let from = offset.saturating_sub(start);
                        part.fault_in_with(from, end.min(stop) - start - from, zero)?;
                    }
                    start = stop;
                }
                Ok(())
            }
            Kind::SharedPages(pages) if zero && self.paged => {
                for page in (offset / PAGE) as usize..end.div_ceil(PAGE) as usize {
                    pages.fill(page)?;
                }
                Ok(())
            }
            // Stored pages come back whether or not untouched ones get frames.
            Kind::SharedPages(pages) if self.reclaimed.load(Ordering::Acquire) => {
                for page in (offset / PAGE) as usize..end.div_ceil(PAGE) as usize {
                    if let Some(page) = pages.page(page) {
                        reclaim::restore(page.state())?;
                    }
                }
                Ok(())
            }
            Kind::Pages(frames) if self.reclaimed.load(Ordering::Acquire) => {
                for page in (offset / PAGE) as usize..end.div_ceil(PAGE) as usize {
                    reclaim::restore(&frames[page])?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Gives the demand-zero pages of [offset, offset+len) frames. Never waits, so a caller holding a spin lock may
    /// use it: WrongType if a page needs a pager instead.
    pub fn fill_zero(&self, offset: u64, len: u64) -> Result<(), Error> {
        let end = offset
            .checked_add(len)
            .filter(|e| *e <= self.size)
            .ok_or(Error::OutOfRange)?;
        let mut page = (offset / PAGE) as usize;
        while (page as u64) * PAGE < end {
            if self.page_phys(page) == 0 {
                if self.needs_pager(page) {
                    return Err(Error::WrongType);
                }
                self.fill_page(page)?;
            }
            page += 1;
        }
        Ok(())
    }

    /// Whether page `i` has no frame until a pager supplies one.
    fn needs_pager(&self, i: usize) -> bool {
        match &self.kind {
            Kind::Paged(paged) => paged.frames[i].load(Ordering::Acquire) == 0,
            Kind::Slice(source, offset) => source.needs_pager(i + (*offset / PAGE) as usize),
            Kind::View(parts) => {
                let mut i = i;
                for part in parts {
                    let pages = (part.size / PAGE) as usize;
                    if i < pages {
                        return part.needs_pager(i);
                    }
                    i -= pages;
                }
                false
            }
            _ => false,
        }
    }

    /// Allocates the demand-zero frame of page `i`, or restores it if reclaim stored it. Never waits.
    fn fill_page(&self, i: usize) -> Result<u64, Error> {
        match &self.kind {
            Kind::Slice(source, offset) => source.fill_page(i + (*offset / PAGE) as usize),
            Kind::SharedPages(pages) => pages.fill(i),
            Kind::Pages(frames) => reclaim::restore(&frames[i]),
            Kind::View(parts) => {
                let mut i = i;
                for part in parts {
                    let pages = (part.size / PAGE) as usize;
                    if i < pages {
                        return part.fill_page(i);
                    }
                    i -= pages;
                }
                Err(Error::OutOfRange)
            }
            _ => Err(Error::WrongType),
        }
    }

    /// Page `i` for fork: its frame, or the demand-zero slot it has instead, or Untouched (`PageArray::fork_key`).
    fn page_key(&self, i: usize, aliased: &alloc::collections::BTreeSet<usize>) -> Result<PageKey, Error> {
        match &self.kind {
            Kind::Slice(source, offset) => source.page_key(i + (*offset / PAGE) as usize, aliased),
            Kind::SharedPages(pages) => pages.fork_key(i, aliased),
            Kind::View(parts) => {
                let mut i = i;
                for part in parts {
                    let pages = (part.size / PAGE) as usize;
                    if i < pages {
                        return part.page_key(i, aliased);
                    }
                    i -= pages;
                }
                Err(Error::OutOfRange)
            }
            _ => Ok(PageKey::Frame(self.page_phys(i))),
        }
    }

    /// Calls `f` with each page array this reaches.
    fn visit_arrays(&self, f: &mut impl FnMut(usize)) {
        match &self.kind {
            Kind::Slice(source, _) => source.visit_arrays(f),
            Kind::SharedPages(pages) => f(Arc::as_ptr(&pages.array) as usize),
            Kind::View(parts) => parts.iter().for_each(|part| part.visit_arrays(f)),
            _ => {}
        }
    }

    /// Whether a pager fills any of it (rather than its pages being zero until touched).
    pub fn has_pager(&self) -> bool {
        match &self.kind {
            Kind::Paged(_) => true,
            Kind::Slice(source, _) => source.has_pager(),
            Kind::View(parts) => parts.iter().any(|part| part.has_pager()),
            _ => false,
        }
    }

    /// Whether a pager that filled any of it has gone (the end it read requests on is closed): what is stored here
    /// now reaches no file. A pager that hands its end on to a new run of itself has not gone.
    pub fn pager_gone(&self) -> bool {
        match &self.kind {
            Kind::Paged(paged) => paged.pager.peer_closed(),
            Kind::Slice(source, _) => source.pager_gone(),
            Kind::View(parts) => parts.iter().any(|part| part.pager_gone()),
            _ => false,
        }
    }

    /// Frames for a supply of `len` bytes: given back if not used.
    pub fn supply_frames(len: u64) -> Result<SupplyFrames, Error> {
        if len == 0 || len % PAGE != 0 || len > dross_abi::PAGER_CLUSTER {
            return Err(Error::InvalidArgs);
        }
        let mut frames = SupplyFrames(Vec::new());
        frames
            .0
            .try_reserve_exact((len / PAGE) as usize)
            .map_err(|_| Error::NoMemory)?;
        for _ in 0..len / PAGE {
            frames.0.push(core::sync::atomic::AtomicU64::new(
                allocate(1, PAGE, u64::MAX).ok_or(Error::NoMemory)?,
            ));
        }
        Ok(frames)
    }

    /// Publishes `len` bytes at `source` as the pages at `offset`, which have none yet.
    pub fn supply(
        &self,
        offset: u64,
        source: *const u8,
        len: u64,
        frames: &SupplyFrames,
    ) -> Result<(), Error> {
        let Kind::Paged(paged) = &self.kind else {
            return Err(Error::WrongType);
        };
        if offset % PAGE != 0 || offset.checked_add(len).is_none_or(|e| e > self.size) {
            return Err(Error::OutOfRange);
        }
        for (i, frame) in frames.0.iter().enumerate() {
            let phys = frame.load(Ordering::Relaxed);
            // SAFETY: a fresh frame in the direct map, and the caller checked `source` for `len` bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    source.add(i * PAGE as usize),
                    mem::virt(phys) as *mut u8,
                    PAGE as usize,
                )
            };
            let page = (offset / PAGE) as usize + i;
            if paged.frames[page]
                .compare_exchange(0, phys, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                frame.store(0, Ordering::Relaxed);
            }
        }
        let cluster = (offset / PAGE) as usize / CLUSTER_PAGES;
        paged.requested[cluster / 64].fetch_and(!(1 << (cluster % 64)), Ordering::AcqRel);
        paged.answered.update(|_| ());
        Ok(())
    }

    /// The pager can't supply the cluster at `offset`: those waiting for it fail. The next fault asks again.
    pub fn supply_failed(&self, offset: u64) -> Result<(), Error> {
        let Kind::Paged(paged) = &self.kind else {
            return Err(Error::WrongType);
        };
        if offset >= self.size {
            return Err(Error::OutOfRange);
        }
        let cluster = (offset / PAGE) as usize / CLUSTER_PAGES;
        let (word, bit) = (cluster / 64, 1u64 << (cluster % 64));
        paged.failed[word].fetch_or(bit, Ordering::AcqRel);
        paged.requested[word].fetch_and(!bit, Ordering::AcqRel);
        paged.answered.update(|_| ());
        Ok(())
    }

    /// MEM_SEAL_FIRMWARE: copy `length` bytes of `source` into fresh frames charged to `account`, hash the copy and
    /// keep it only if it is a pinned firmware file (`qcom_mss::seal`). The caller may hold `source` writable; nothing
    /// reaches the copy. The result is never writable and its tail page is zero, as a boot module's is. A preemption
    /// window opens after every 64 KiB of copying and hashing: a bundle is 60 MB and its hash is in software.
    #[cfg(target_arch = "aarch64")]
    pub fn seal_firmware(source: &Memory, length: u64, account: Arc<Account>) -> Result<(Memory, qcom_mss::seal::Pin), Error> {
        use qcom_mss::seal;
        struct From<'a>(&'a Memory);
        impl seal::Source for From<'_> {
            fn read(&mut self, offset: u64, out: &mut [u8]) -> qcom_mss::Result<()> {
                self.0.read(offset, out).map_err(|_| qcom_mss::Error::Range)
            }
        }
        struct Into<'a>(&'a Memory);
        impl seal::Copy for Into<'_> {
            fn write(&mut self, offset: u64, bytes: &[u8]) -> qcom_mss::Result<()> {
                self.0.write(offset, bytes).map_err(|_| qcom_mss::Error::Range)
            }
            fn read(&self, offset: u64, out: &mut [u8]) -> qcom_mss::Result<()> {
                self.0.read(offset, out).map_err(|_| qcom_mss::Error::Range)
            }
        }
        if length == 0 || length > source.size() || !source.is_ram() || source.is_immutable() || !seal::pinned_length(length) {
            return Err(Error::InvalidArgs);
        }
        let mut copy = Self::anonymous_preemptible(length.next_multiple_of(PAGE), false, false, account)?;
        // What is hashed is the copy, which only this call holds, so nothing done to `source` meanwhile can make the
        // kept bytes differ from the pinned ones.
        let pin = seal::identify(length, &mut From(source), &mut Into(&copy), &mut crate::sched::preemption_window)
            .map_err(|e| if e == qcom_mss::Error::Format { Error::AccessDenied } else { Error::InvalidArgs })?;
        let Kind::Pages(frames) = core::mem::replace(&mut copy.kind, Kind::Sealed(Vec::new())) else {
            unreachable!("anonymous memory is owned pages");
        };
        copy.kind = Kind::Sealed(frames);
        copy.writable = false;
        Ok((copy, pin))
    }

    /// A boot module: read-only, its frames stay where the loader put them.
    pub fn module(phys: u64, size: u64) -> Memory {
        Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size: size.next_multiple_of(PAGE),
            kind: Kind::Module(phys),
            writable: false,
            _charge: None,
        }
    }

    /// Original ACPI RAM/NVS, pinned by the firmware memory map. Keep its WB
    /// attribute consistent with the direct map; only the shared FACS is writable.
    /// Zeroes a boot module where the loader put it, for one only the kernel reads (the entropy seed).
    pub fn erase_module(&self) {
        let Kind::Module(phys) = self.kind else {
            panic!("erasing memory that isn't a boot module");
        };
        for at in 0..self.size {
            // SAFETY: the module's own bytes, in the direct map; nothing else holds this module.
            unsafe { core::ptr::write_volatile(mem::virt(phys + at) as *mut u8, 0) };
        }
    }

    pub fn firmware(phys: u64, size: u64, writable: bool) -> Memory {
        assert!(phys.is_multiple_of(PAGE) && size.is_multiple_of(PAGE));
        Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size,
            kind: Kind::Borrowed(phys),
            writable,
            _charge: None,
        }
    }

    pub fn device(phys: u64, size: u64) -> Memory {
        Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size,
            kind: Kind::Device(phys),
            writable: true,
            _charge: None,
        }
    }

    pub fn display(phys: u64, size: u64) -> Memory {
        Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size,
            kind: Kind::Display(phys),
            writable: true,
            _charge: None,
        }
    }

    /// A module view has no writable alias, including in firmware or a pager.
    pub fn is_immutable(&self) -> bool {
        match &self.kind {
            Kind::Module(_) | Kind::Sealed(_) => true,
            Kind::Slice(source, _) => source.is_immutable(),
            // Composition DAGs can repeat children exponentially; a conservative
            // false avoids unbounded inspection work for caller-built graphs.
            Kind::View(_) => false,
            _ => false,
        }
    }

    #[cfg(feature="enchilada-wake-peer")]
    pub(crate) fn is_wake_canvas(&self)->bool {matches!(self.kind,Kind::Display(p) if p>=crate::fbcon::PANEL_BASE && p.checked_add(self.size).is_some_and(|end|end<=crate::fbcon::PANEL_BASE+crate::fbcon::APP_BYTES))}
    #[cfg(target_arch = "aarch64")]
    pub fn mark_scanout_ram(&mut self) {
        let Kind::Contiguous(physical) = self.kind else { unreachable!("scanout RAM is contiguous") };
        self.kind = Kind::ScanoutRam(physical);
    }

    /// Both kinds stop the boot painter for the life of a user mapping.
    pub fn claims_display(&self) -> bool {
        match &self.kind {
            Kind::Display(_) | Kind::ScanoutRam(_) => true,
            Kind::Slice(source, _) => source.claims_display(),
            _ => false,
        }
    }

    /// Only firmware/device display memory needs the display cache type.
    /// RAM-backed scanout stays normal write-back in both address spaces.
    pub fn is_device_display(&self) -> bool {
        matches!(self.kind, Kind::Display(_))
    }

    /// RAM the kernel can copy (not device registers or the framebuffer).
    /// Kernel-only proof for initial PCIe DMA. Borrowed/leased views, pagers,
    /// COW/shared pages and MMIO cannot grant backing custody to this path.
    #[cfg(target_arch="aarch64")]
    pub(crate) fn owned_contiguous_dma_range(&self, offset:u64, length:u64)->Option<u64>{
        if self._charge.is_none() || self._lease.is_some() || length==0
            || offset.checked_add(length)? > self.size { return None; }
        match self.kind { Kind::Contiguous(pa)=>pa.checked_add(offset), _=>None }
    }

    pub fn is_ram(&self) -> bool {
        match &self.kind {
            Kind::Slice(source, _) => source.is_ram(),
            // composed() accepts RAM children only. Avoid revisiting a shared
            // DAG exponentially when a view repeats the same backing.
            Kind::View(_) => true,
            _ => !matches!(self.kind, Kind::Device(_) | Kind::Display(_) | Kind::DmaNoncached(_) | Kind::FirmwareNoncached(_)),
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Ordinary permanently owned private output backing, never a device,
    /// firmware/NC pool, shared/COW/pager array, slice or composed view.
    pub fn is_private_output(&self, bytes: u64) -> bool {
        self.writable && self.size == bytes && matches!(self.kind, Kind::Pages(_) | Kind::Contiguous(_))
    }

    pub fn writable(&self) -> bool {
        self.writable
    }

    /// Only private, permanently backed allocations can discard cache lines.
    /// Views, COW/pager memory and borrowed firmware never acquire this ability.
    pub fn dma_cache_sync(&self, offset: u64, len: u64, operation: u64) -> Result<(), Error> {
        use dross_abi::dma::sync;
        if !self.writable || !matches!(self.kind, Kind::Pages(_) | Kind::Contiguous(_)) {
            return Err(Error::AccessDenied);
        }
        if !matches!(operation, sync::CLEAN | sync::INVALIDATE | sync::CLEAN_INVALIDATE)
            || len == 0 || (offset | len) % sync::ALIGN != 0
            || offset.checked_add(len).is_none_or(|end| end > self.size)
        {
            return Err(Error::InvalidArgs);
        }
        self.fault_in(offset & !(PAGE - 1), (offset + len).next_multiple_of(PAGE) - (offset & !(PAGE - 1)))?;
        let mut at = offset;
        while at < offset + len {
            let bytes = (PAGE - at % PAGE).min(offset + len - at);
            let physical = self.page_phys((at / PAGE) as usize) + at % PAGE;
            crate::platform::dma_cache_sync(mem::virt(physical), bytes, operation)?;
            at += bytes;
            if at < offset + len { crate::sched::preemption_window(); }
        }
        Ok(())
    }

    pub fn uncached(&self) -> bool {
        matches!(self.kind, Kind::Device(_))
    }

    pub fn page_phys(&self, i: usize) -> u64 {
        match &self.kind {
            Kind::Slice(source, offset) => source.page_phys(i + (*offset / PAGE) as usize),
            Kind::Pages(v) | Kind::Sealed(v) => resident(v[i].load(Ordering::Acquire)),
            Kind::SharedPages(v) => v.phys(i),
            Kind::Contiguous(p)
            | Kind::ScanoutRam(p)
            | Kind::DmaNoncached(p)
            | Kind::FirmwareNoncached(p)
            | Kind::Module(p)
            | Kind::Borrowed(p)
            | Kind::Device(p)
            | Kind::Display(p) => p + i as u64 * PAGE,
            Kind::Paged(paged) => paged.frames[i].load(Ordering::Acquire),
            Kind::View(parts) => {
                let mut i = i;
                for part in parts {
                    let pages = (part.size / PAGE) as usize;
                    if i < pages {
                        return part.page_phys(i);
                    }
                    i -= pages;
                }
                panic!("page beyond a file's memory");
            }
        }
    }

    /// For the memory census: page `i`'s frame (0 for a page with none yet) and whether it is a boot module's, or None
    /// where no frame of RAM the kernel hands out is behind it (device memory, a framebuffer, firmware's own).
    pub(crate) fn census_page(&self, i: usize) -> Option<(u64, bool)> {
        match &self.kind {
            Kind::Slice(source, offset) => source.census_page(i + (*offset / PAGE) as usize),
            Kind::View(parts) => {
                let mut i = i;
                for part in parts {
                    let pages = (part.size / PAGE) as usize;
                    if i < pages {
                        return part.census_page(i);
                    }
                    i -= pages;
                }
                Some((0, false))
            }
            Kind::Device(_) | Kind::Display(_) | Kind::FirmwareNoncached(_) | Kind::Borrowed(_) => None,
            Kind::Module(_) => Some((self.page_phys(i), true)),
            _ if (i as u64) < self.size / PAGE => Some((self.page_phys(i), false)),
            _ => Some((0, false)),
        }
    }

    /// Page `i`'s reference, in memory made of page arrays.
    fn page_ref(&self, i: usize) -> Option<&PageRef> {
        match &self.kind {
            Kind::Slice(source, offset) => source.page_ref(i + (*offset / PAGE) as usize),
            Kind::SharedPages(pages) => pages.page(i),
            _ => None,
        }
    }

    /// Whether any page can carry a copy-on-write reference. Owned native memory and pager-backed files cannot.
    pub fn can_cow(&self) -> bool {
        match &self.kind {
            Kind::SharedPages(_) => true,
            Kind::Slice(source, _) => source.can_cow(),
            _ => false,
        }
    }

    /// Whether page `i` may be shared copy-on-write: it is mapped read-only, and a write makes it private first.
    pub fn cow_page(&self, i: usize) -> bool {
        self.page_ref(i).is_some_and(PageRef::cow)
    }

    /// The generation of forks that shared this memory's frames, 0 if none can still be shared (`PageArray::shares`).
    pub fn shares(&self) -> u64 {
        match &self.kind {
            Kind::SharedPages(pages) => pages.array.shares.load(Ordering::Acquire),
            Kind::Slice(source, _) => source.shares(),
            _ => 0,
        }
    }
    /// After a pass that found none of its frames shared: 0, unless a fork shared some since `generation`.
    pub fn shares_gone(&self, generation: u64) {
        if let Kind::SharedPages(pages) = &self.kind {
            let _ = pages.array.shares.compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// Whether page `i`'s frame is shared copy-on-write with another now (not just marked so).
    pub fn page_shared(&self, i: usize) -> bool {
        self.page_ref(i).is_some_and(PageRef::shared)
    }

    /// Makes page `i` private before a write (`PageRef::make_private`): true if its frame moved.
    pub fn make_private(&self, i: usize) -> Result<bool, Error> {
        self.page_ref(i).map_or(Ok(false), PageRef::make_private)
    }

    /// Makes [offset, offset+len) private, for a writer that reaches frames through this object rather than a
    /// mapping: Busy if a frame would move, as the mappings of it couldn't follow.
    pub fn ensure_private(&self, offset: u64, len: u64) -> Result<(), Error> {
        self.private_for_write(offset, len)
    }
    fn private_for_write(&self, offset: u64, len: u64) -> Result<(), Error> {
        for page in (offset / PAGE) as usize..offset.saturating_add(len).div_ceil(PAGE) as usize {
            let Some(page) = self.page_ref(page).filter(|page| page.cow()) else { continue };
            if page.shared() {
                return Err(Error::Busy);
            }
            page.make_private()?;
        }
        Ok(())
    }

    /// Identifies page `i` for parking on a word in it: its frame's identity in memory made of page arrays, which a
    /// copy-on-write break keeps, else its physical address.
    pub fn page_identity(&self, i: usize) -> usize {
        self.page_ref(i).map_or(self.page_phys(i) as usize, PageRef::identity)
    }

    /// Copies out of RAM-backed memory (the kernel reads ELF images this way).
    pub fn read(&self, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
        if !self.is_ram() && !self.is_dma_noncached() {
            return Err(Error::WrongType);
        }
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|e| e > self.size)
        {
            return Err(Error::OutOfRange);
        }
        if self.is_dma_noncached() { crate::dma_noncached::barrier(); }
        // A demand-zero page without a frame reads as zeroes, without being given one.
        self.fault_in_with(offset, buf.len() as u64, false)?;
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let in_page = (PAGE - at % PAGE) as usize;
            let n = in_page.min(buf.len() - done);
            let phys = self.page_phys((at / PAGE) as usize);
            let zero = phys == 0 && self.is_paged();
            let dst = &mut buf[done..done + n];
            // Chosen before the window opens, as in `write`: only the leaf copy runs inside it.
            let src = if zero { core::ptr::null() }
                else if self.is_dma_noncached() { crate::dma_noncached::alias(phys + at % PAGE) as *const u8 }
                else { mem::virt(phys + at % PAGE) as *const u8 };
            {
                // Only emitted leaf memcpy/memset runs while F is open.
                #[cfg(target_arch="aarch64")]
                let _cutoff=crate::irq::cutoff_window();
                if zero {
                    dst.fill(0);
                } else {
                    // SAFETY: inside one page of this object, through its matching kernel alias, and the checked
                    // output slice.
                    unsafe { core::ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), n) };
                }
            }
            done += n;
        }
        Ok(())
    }

    /// Copies `len` bytes from `src` at `src_off` to `off`, page by page (no buffer the size of the copy).
    pub fn copy_from(&self, off: u64, src: &Memory, src_off: u64, len: u64) -> Result<(), Error> {
        if !matches!(
            self.kind,
            Kind::Pages(_) | Kind::SharedPages(_) | Kind::Contiguous(_)
        ) || !src.is_ram()
        {
            return Err(Error::WrongType);
        }
        if off.checked_add(len).is_none_or(|e| e > self.size)
            || src_off.checked_add(len).is_none_or(|e| e > src.size)
        {
            return Err(Error::OutOfRange);
        }
        src.fault_in(src_off, len)?;
        self.fault_in(off, len)?;
        self.private_for_write(off, len)?;
        let mut done = 0;
        while done < len {
            let (d, s) = (off + done, src_off + done);
            let n = (PAGE - d % PAGE).min(PAGE - s % PAGE).min(len - done);
            let from = mem::virt(src.page_phys((s / PAGE) as usize) + s % PAGE) as *const u8;
            let to = mem::virt(self.page_phys((d / PAGE) as usize) + d % PAGE) as *mut u8;
            {
                // Page lookup stays masked; only the emitted leaf memmove runs here.
                #[cfg(target_arch="aarch64")]
                let _cutoff=crate::irq::cutoff_window();
                // SAFETY: inside one RAM page of each object, in the direct map.
                unsafe { core::ptr::copy(from, to, n as usize) };
            }
            done += n;
        }
        Ok(())
    }

    pub fn write(&self, offset: u64, data: &[u8]) -> Result<(), Error> {
        if !matches!(
            self.kind,
            Kind::Pages(_) | Kind::SharedPages(_) | Kind::Contiguous(_) | Kind::DmaNoncached(_)
        ) {
            return Err(Error::WrongType);
        }
        if offset
            .checked_add(data.len() as u64)
            .is_none_or(|e| e > self.size)
        {
            return Err(Error::OutOfRange);
        }
        self.fault_in(offset, data.len() as u64)?;
        self.private_for_write(offset, data.len() as u64)?;
        let mut done = 0;
        while done < data.len() {
            let at = offset + done as u64;
            let n = ((PAGE - at % PAGE) as usize).min(data.len() - done);
            let physical = self.page_phys((at / PAGE) as usize) + at % PAGE;
            let dst = if self.is_dma_noncached() { crate::dma_noncached::alias(physical) }
                else { mem::virt(physical) } as *mut u8;
            let src = data[done..].as_ptr();
            {
                #[cfg(target_arch="aarch64")]
                let _cutoff=crate::irq::cutoff_window();
                // SAFETY: as in `read`; only emitted leaf memcpy runs here.
                unsafe { core::ptr::copy_nonoverlapping(src, dst, n) };
            }
            done += n;
        }
        if self.is_dma_noncached() { crate::dma_noncached::barrier(); }
        Ok(())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(lease) = &self._lease { lease.release(); }
        if let Kind::Paged(paged) = &self.kind { paged.pager.release(); }
        if let Kind::Pages(frames) | Kind::Sealed(frames) = &mut self.kind {
            // These constructors never attach pager/lease/child-Memory state.
            // Existing mapping/DMA Arcs still define the last-release boundary.
            debug_assert!(self._lease.is_none());
            let reserve = self.retirement.take().expect("owned retirement reserve");
            reserve.retire(core::mem::take(frames), self._charge.take(), self._metadata.take());
            return;
        }
        match &self.kind {
            Kind::Contiguous(p) | Kind::ScanoutRam(p) => mem::free_phys(*p, (self.size / PAGE) as usize),
            Kind::DmaNoncached(p) => crate::dma_noncached::release(*p,self.size),
            Kind::FirmwareNoncached(_) => {},
            Kind::Paged(paged) => {
                // Pager metadata/capability cascades remain outside this slice.
                for frame in &paged.frames {
                    let physical = frame.load(Ordering::Relaxed);
                    if physical != 0 { mem::free_phys(physical, 1); }
                }
            }
            Kind::Pages(_) | Kind::Sealed(_) => unreachable!(),
            Kind::Slice(_, _) | Kind::SharedPages(_) | Kind::Module(_)
            | Kind::Borrowed(_) | Kind::Device(_) | Kind::Display(_) | Kind::View(_) => {}
        }
    }
}

impl Memory {
    pub fn sliced(mut source: Arc<Memory>, mut offset: u64, size: u64) -> Result<Memory, Error> {
        if offset % PAGE != 0
            || size == 0
            || size % PAGE != 0
            || offset
                .checked_add(size)
                .is_none_or(|end| end > source.size())
        {
            return Err(Error::OutOfRange);
        }
        if !source.is_ram() {
            return Err(Error::WrongType);
        }
        // Consecutive slices need no ownership layer of their own.
        while let Kind::Slice(parent, base) = &source.kind {
            let parent = parent.clone();
            offset = offset.checked_add(*base).ok_or(Error::OutOfRange)?;
            source = parent;
        }
        if let Some(view) = source.slice(offset, size)? {
            return Ok(view);
        }
        let paged = source.is_paged();
        let depth = source
            .depth
            .checked_add(1)
            .filter(|&depth| depth <= MAX_VIEW_DEPTH)
            .ok_or(Error::NoResources)?;
        let metadata = crate::account::current().reserve(VIEW_METADATA)?;
        Ok(Memory {
            reclaimed: Default::default(),
            paged,
            depth,
            _metadata: Some(metadata),
            retirement: None,
            writable: source.writable(),
            size,
            kind: Kind::Slice(source, offset),
            _charge: None,
            _lease: None,
        })
    }
    /// Bytes [offset, offset+size) of `source` as an object that reaches nothing else: `source` itself when
    /// that is all of it. Device registers and the framebuffer own no frames, so a narrower range is a new
    /// object of the same kind; RAM becomes a slice.
    pub fn window(source: Arc<Memory>, offset: u64, size: u64) -> Result<Arc<Memory>, Error> {
        if offset == 0 && size == source.size() {
            return Ok(source);
        }
        let kind = match source.kind {
            Kind::Device(phys) => Kind::Device(phys + offset),
            Kind::Display(phys) => Kind::Display(phys + offset),
            _ => return Memory::sliced(source, offset, size).map(Arc::new),
        };
        if offset % PAGE != 0
            || size == 0
            || size % PAGE != 0
            || offset.checked_add(size).is_none_or(|end| end > source.size())
        {
            return Err(Error::OutOfRange);
        }
        Ok(Arc::new(Memory {
            reclaimed: Default::default(),
            paged: false,
            depth: 0,
            _metadata: None,
            retirement: None,
            _lease: None,
            size,
            kind,
            writable: source.writable,
            _charge: None,
        }))
    }
    pub fn composed(
        parts: Vec<Arc<Memory>>,
        lease: Option<Arc<crate::ipc::ChannelEnd>>,
    ) -> Result<Memory, Error> {
        let size = parts
            .iter()
            .try_fold(0u64, |total, part| total.checked_add(part.size()))
            .ok_or(Error::OutOfRange)?;
        if size == 0 || size > (1u64 << 40) || parts.iter().any(|p| p.size() % PAGE != 0) {
            return Err(Error::OutOfRange);
        }
        // A View has no display claim. Do not let a constituent's scanout
        // ownership disappear when it is put inside a composition.
        if parts.iter().any(|p| !p.is_ram() || p.claims_display()) {
            return Err(Error::WrongType);
        }
        let paged = parts.iter().any(|p| p.is_paged());
        let depth = parts
            .iter()
            .map(|p| p.depth)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|&depth| depth <= MAX_VIEW_DEPTH)
            .ok_or(Error::NoResources)?;
        let metadata = crate::account::current().reserve(
            VIEW_METADATA + (parts.capacity() * core::mem::size_of::<Arc<Memory>>()) as u64,
        )?;
        let writable = parts.iter().all(|p| p.writable());
        Ok(Memory {
            reclaimed: Default::default(),
            paged,
            depth,
            _metadata: Some(metadata),
            retirement: None,
            size,
            kind: Kind::View(parts),
            writable,
            _charge: None,
            _lease: lease.inspect(|end| end.hold()),
        })
    }
}

impl Memory {
    pub fn write_ram(&self, offset: u64, data: &[u8]) -> Result<(), Error> {
        // A display writer must first acquire a mapping claim.
        if !self.writable() || !self.is_ram() || self.claims_display() {
            return Err(Error::AccessDenied);
        }
        if offset
            .checked_add(data.len() as u64)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::OutOfRange);
        }
        self.fault_in(offset, data.len() as u64)?;
        self.private_for_write(offset, data.len() as u64)?;
        let mut done = 0;
        while done < data.len() {
            let at = offset + done as u64;
            let count = (PAGE - at % PAGE).min((data.len() - done) as u64) as usize;
            let phys = self.page_phys((at / PAGE) as usize);
            if phys == 0 {
                return Err(Error::InvalidArgs);
            }
            // SAFETY: the object owns resident RAM at this checked offset.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data[done..].as_ptr(),
                    mem::virt(phys + at % PAGE) as *mut u8,
                    count,
                );
            }
            done += count;
        }
        Ok(())
    }
}

impl Memory {
    /// Whether this memory keeps other memory or a channel alive, which the cycle collector then has to follow.
    pub(crate) fn has_children(&self) -> bool {
        self._lease.is_some() || matches!(self.kind, Kind::Slice(..) | Kind::View(_) | Kind::Paged(_))
    }
    pub(crate) fn visit_children(
        &self,
        mut memory: impl FnMut(&Arc<Memory>),
        mut channel: impl FnMut(&Arc<crate::ipc::ChannelEnd>),
    ) {
        if let Some(lease) = &self._lease {
            channel(lease);
        }
        match &self.kind {
            Kind::Slice(source, _) => memory(source),
            Kind::View(parts) => {
                for part in parts {
                    memory(part);
                }
            }
            Kind::Paged(paged) => channel(&paged.pager),
            _ => {}
        }
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let account = crate::account::current();
    let baseline = account.stats()[0];
    {
        let source = Arc::new(Memory::module(0, 2 * PAGE));
        let mut view = Arc::new(Memory::sliced(source.clone(), PAGE, PAGE).unwrap());
        assert!(account.stats()[0] >= baseline + VIEW_METADATA);
        for _ in 0..64 {
            view = Arc::new(Memory::sliced(view, 0, PAGE).unwrap());
            assert_eq!(view.depth, 1);
            assert_eq!(view.page_phys(0), PAGE);
        }
        for _ in 1..MAX_VIEW_DEPTH {
            view = Arc::new(Memory::composed(alloc::vec![view], None).unwrap());
        }
        assert!(matches!(
            Memory::composed(alloc::vec![view.clone()], None),
            Err(Error::NoResources)
        ));
        let device = Arc::new(Memory::device(0, PAGE));
        assert!(matches!(
            Memory::sliced(device.clone(), 0, PAGE),
            Err(Error::WrongType)
        ));
        assert!(matches!(
            Memory::composed(alloc::vec![device], None),
            Err(Error::WrongType)
        ));
        let display = Arc::new(Memory::display(0, PAGE));
        assert!(matches!(
            Memory::composed(alloc::vec![display], None),
            Err(Error::WrongType)
        ));
    }
    assert_eq!(account.stats()[0], baseline);
    {
        let source = Arc::new(Memory::anonymous(3 * PAGE, false, false).unwrap());
        source.write(PAGE, &[0x5a]).unwrap();
        let view = Memory::sliced(source, PAGE, PAGE).unwrap();
        let mut byte = [0];
        view.read(0, &mut byte).unwrap();
        assert_eq!(byte, [0x5a]);
        assert!(matches!(view.read(PAGE, &mut byte), Err(Error::OutOfRange)));
    }
    assert_eq!(account.stats()[0], baseline);
    {
        // Fork copies only the mapped window of an object, and charges the child before it takes any frame.
        let source = Memory::anonymous(64 * PAGE, false, false).unwrap();
        source.write(5 * PAGE, &[0x77]).unwrap();
        let child = Account::new(4 * PAGE);
        let mut copies = PageCopies::new();
        let copy = source
            .copy_for_fork(4 * PAGE, 2 * PAGE, child.clone(), &mut copies, false)
            .unwrap();
        assert_eq!(copy.size(), 2 * PAGE);
        assert_eq!(child.stats()[0], 2 * PAGE);
        let mut byte = [0];
        copy.read(PAGE, &mut byte).unwrap();
        assert_eq!(byte, [0x77]);
        drop(copy);
        drop(copies);
        assert_eq!(child.stats()[0], 0);
        let budget = 1 << 20;
        mem::fail_after(budget);
        let mut copies = PageCopies::new();
        let failed = source.copy_for_fork(0, 64 * PAGE, child.clone(), &mut copies, false);
        let left = mem::fail_after(-1);
        assert!(matches!(failed, Err(Error::NoMemory)));
        // Only the kernel heap may have grown meanwhile; the copy would take 64 frames.
        assert!(budget - left < 64, "fork took {} frames before charging", budget - left);
        drop(copies);
        assert_eq!(child.stats()[0], 0);
    }
    assert_eq!(account.stats()[0], baseline);
    {
        // Views of a page array share it by range; a page goes when no view covers it.
        let pages = Account::new(8 * PAGE + VIEW_METADATA + 8 + CHUNK_METADATA);
        let whole = Memory::anonymous_paged_in(8 * PAGE, pages.clone()).unwrap();
        whole.write(0, &[1; 8 * PAGE as usize]).unwrap();
        let a = whole.slice(0, 2 * PAGE).unwrap().unwrap();
        let b = whole.slice(4 * PAGE, 4 * PAGE).unwrap().unwrap();
        b.write(PAGE, &[0x42]).unwrap();
        drop(whole);
        // The pages, and the chunk's metadata until its last page goes.
        assert_eq!(pages.stats()[0], 6 * PAGE + CHUNK_METADATA);
        let c = b.slice(PAGE, PAGE).unwrap().unwrap();
        let d = b.slice(PAGE, 2 * PAGE).unwrap().unwrap();
        drop(b);
        assert_eq!(pages.stats()[0], 4 * PAGE + CHUNK_METADATA);
        drop(d);
        assert_eq!(pages.stats()[0], 3 * PAGE + CHUNK_METADATA);
        let mut byte = [0];
        c.read(0, &mut byte).unwrap();
        assert_eq!(byte, [0x42]);
        drop(a);
        assert_eq!(pages.stats()[0], PAGE + CHUNK_METADATA);
        drop(c);
        assert_eq!(pages.stats()[0], 0);
    }
    assert_eq!(account.stats()[0], baseline);
    crate::println!("memory: page array views release exactly the pages no view covers");
    {
        // Demand-zero: a gigabyte costs a pointer per 2 MiB until touched; each touch charges its page (and its
        // chunk's metadata, once); reads of untouched pages are zeroes and allocate nothing.
        const SIZE: u64 = 1 << 30;
        let chunks = SIZE / PAGE / CHUNK as u64;
        let paid = Account::new(64 << 20);
        let big = Memory::anonymous_paged_in(SIZE, paid.clone()).unwrap();
        let empty = VIEW_METADATA + 8 * chunks;
        assert_eq!(paid.stats()[0], empty);
        let free = mem::free_bytes();
        let mut bytes = [1u8; 8];
        big.read(5 * PAGE, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 8]);
        assert_eq!(paid.stats()[0], empty);
        for (at, value) in [(0, 0x11), (777 * PAGE + 9, 0x22), (SIZE - 1, 0x33)] {
            big.write(at, &[value]).unwrap();
        }
        assert_eq!(paid.stats()[0], empty + 3 * PAGE + 3 * CHUNK_METADATA);
        assert!(free - mem::free_bytes() < 3 * PAGE + (1 << 20), "only the touched pages take frames");
        // Fork: the three pages are copied, nothing else is; untouched pages stay demand-zero in the copy.
        let child = Account::new(64 << 20);
        let mut copies = PageCopies::new();
        let copy = big.copy_for_fork(0, SIZE, child.clone(), &mut copies, false).unwrap();
        drop(copies);
        assert_eq!(child.stats()[0], 3 * PAGE);
        assert!(copy.is_paged());
        let mut byte = [0];
        for (at, value) in [(0, 0x11), (777 * PAGE + 9, 0x22), (SIZE - 1, 0x33), (778 * PAGE, 0)] {
            copy.read(at, &mut byte).unwrap();
            assert_eq!(byte, [value]);
        }
        // The copy is private, and its untouched pages charge the child when touched.
        copy.write(0, &[0x44]).unwrap();
        copy.write(100 * PAGE, &[0x55]).unwrap();
        big.read(0, &mut byte).unwrap();
        assert_eq!(byte, [0x11]);
        big.read(100 * PAGE, &mut byte).unwrap();
        assert_eq!(byte, [0]);
        assert_eq!(child.stats()[0], 4 * PAGE);
        drop(copy);
        assert_eq!(child.stats()[0], 0);
        // Two windows of one array in one fork stay aliases in the copy, untouched pages too.
        let mut copies = PageCopies::new();
        copies.note_mappings([&big, &big].into_iter()).unwrap();
        let untouched = 1024 * PAGE;
        let first = big.copy_for_fork(untouched, 2 * PAGE, child.clone(), &mut copies, false).unwrap();
        let second = big.copy_for_fork(untouched + PAGE, 2 * PAGE, child.clone(), &mut copies, false).unwrap();
        drop(copies);
        first.write(PAGE, &[0x66]).unwrap();
        second.read(0, &mut byte).unwrap();
        assert_eq!(byte, [0x66]);
        drop(first);
        drop(second);
        drop(big);
        assert_eq!(paid.stats()[0], 0);
        assert_eq!(child.stats()[0], 0);
    }
    crate::println!("memory: demand-zero memory charges touched pages only, and fork copies only those");
    {
        // Copy-on-write fork: resident pages are shared, uncharged in the copy, until either side writes; a write
        // charges the writer for its copy, a frame whose other holders are gone is kept without copying, and every
        // account and the shared table return to where they were.
        let sharers_of = |phys: u64| sharers(phys, false).map(|count| count.load(Ordering::Acquire));
        let paid = Account::new(64 << 20);
        let parent = Memory::anonymous_paged_in(64 * PAGE, paid.clone()).unwrap();
        for page in 0..4 {
            parent.write(page * PAGE, &[0x10 + page as u8]).unwrap();
        }
        let charged = paid.stats()[0];
        let child = Account::new(64 << 20);
        let mut copies = PageCopies::new();
        let copy = parent.copy_for_fork(0, 64 * PAGE, child.clone(), &mut copies, true).unwrap();
        drop(copies);
        assert_eq!(child.stats()[0], 0, "a shared page costs the copy nothing");
        assert_eq!(paid.stats()[0], charged);
        for page in 0..4 {
            assert!(parent.cow_page(page) && copy.cow_page(page));
            assert_eq!(parent.page_phys(page), copy.page_phys(page));
        }
        // A handle write can't move a shared frame under the mappings of it.
        assert_eq!(parent.write(0, &[0x77]), Err(Error::Busy));
        // The copy writes page 0: it gets its own frame and pays for it; the parent's is unchanged.
        let frame = parent.page_phys(0);
        assert_eq!(copy.make_private(0), Ok(true));
        assert_ne!(copy.page_phys(0), frame);
        assert_eq!(parent.page_phys(0), frame);
        assert_eq!(child.stats()[0], PAGE);
        let mut byte = [0];
        copy.read(0, &mut byte).unwrap();
        assert_eq!(byte, [0x10]);
        // The parent is the frame's last holder now: its write keeps the frame, with no copy and no new charge.
        assert_eq!(parent.make_private(0), Ok(false));
        assert_eq!(parent.page_phys(0), frame);
        assert!(!parent.cow_page(0));
        assert_eq!(paid.stats()[0], charged);
        // The parent writes page 1, still shared: it copies; the copy keeps the old frame, still unpaid.
        let frame = copy.page_phys(1);
        assert_eq!(parent.make_private(1), Ok(true));
        assert_eq!(copy.page_phys(1), frame);
        assert_eq!(paid.stats()[0], charged);
        assert_eq!(child.stats()[0], PAGE);
        // Then the copy is the last holder of page 1's frame: making it private charges it, without copying.
        assert_eq!(copy.make_private(1), Ok(false));
        assert_eq!(copy.page_phys(1), frame);
        assert_eq!(child.stats()[0], 2 * PAGE);
        // A fork of the copy shares pages 2 and 3 three ways.
        let grandchild = Account::new(64 << 20);
        let mut copies = PageCopies::new();
        let second = copy.copy_for_fork(0, 64 * PAGE, grandchild.clone(), &mut copies, true).unwrap();
        drop(copies);
        assert_eq!(second.page_phys(2), parent.page_phys(2));
        assert_eq!(sharers_of(parent.page_phys(2)), Some(2));
        drop(copy);
        assert_eq!(sharers_of(parent.page_phys(2)), Some(1));
        second.read(3 * PAGE, &mut byte).unwrap();
        assert_eq!(byte, [0x13]);
        drop(parent);
        assert_eq!(paid.stats()[0], 0);
        assert_eq!(child.stats()[0], 0);
        second.read(2 * PAGE, &mut byte).unwrap();
        assert_eq!(byte, [0x12], "the last holder keeps a shared frame whose payer has gone");
        let second_frame = second.page_phys(2);
        assert_eq!(sharers_of(second_frame), Some(0));
        assert_eq!(grandchild.stats()[0], 0);
        drop(second);
        assert_eq!(grandchild.stats()[0], 0);
        assert_eq!(sharers_of(second_frame), Some(0));
    }
    {
        // Near its quota a copy still forks, as nothing is charged then; its writes are, and the one that can't be
        // paid for fails (the fault kills, as a demand-zero page that can't be paid for does).
        let paid = Account::new(64 << 20);
        let parent = Memory::anonymous_paged_in(8 * PAGE, paid.clone()).unwrap();
        for page in 0..4 {
            parent.write(page * PAGE, &[1]).unwrap();
        }
        let tight = Account::new(PAGE);
        let mut copies = PageCopies::new();
        let copy = parent.copy_for_fork(0, 8 * PAGE, tight.clone(), &mut copies, true).unwrap();
        drop(copies);
        assert_eq!(tight.stats()[0], 0);
        assert_eq!(copy.make_private(0), Ok(true));
        assert_eq!(copy.make_private(1), Err(Error::NoMemory));
        assert!(copy.cow_page(1), "a write that failed leaves the page shared");
        drop(copy);
        drop(parent);
        assert_eq!(tight.stats()[0], 0);
        assert_eq!(paid.stats()[0], 0);
    }
    crate::println!("memory: copy-on-write fork shares, copies on write, charges the writer and gives everything back");
    crate::println!("memory: fork copies the mapped window and charges before it allocates");
    crate::println!("memory: charged bounded views and RAM range confinement passed");
    store::audit_test();
}
