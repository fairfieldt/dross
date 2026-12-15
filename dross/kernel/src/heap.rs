//! Growable kernel heap. Empty expansion segments are reclaimed at lock-free
//! syscall/scheduler safe points, after cross-CPU translation invalidation.
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use linked_list_allocator::Heap;
use spin::Mutex;
/// The first segment, which is all the heap there is until paging is up, and the least each later one adds: a 64th of
/// the memory free at boot, in whole MiB from 1 to 4. From 256 MiB up that is 4 MiB, as it always was; the 112 MB VAIO's
/// is 1 MiB, where a desktop session used 1.1 MiB of a 4 MiB reserve (results/vaio-c1msx-slim-20261212).
static SEGMENT_BYTES: AtomicUsize = AtomicUsize::new(4 << 20);
fn segment_bytes(free: u64) -> usize { ((free / 64) >> 20).clamp(1, 4) as usize * (1 << 20) }
const SEGMENTS: usize = 256;
struct Segment { heap: Heap, base: u64, bytes: usize, extent: usize, retired: bool, reaping: bool }
impl Segment { const fn empty() -> Self { Self { heap: Heap::empty(), base: 0, bytes: 0, extent: 0, retired: false, reaping: false } } }
struct KernelHeap(Mutex<[Segment; SEGMENTS]>);
#[global_allocator]
static HEAP: KernelHeap = KernelHeap(Mutex::new([const { Segment::empty() }; SEGMENTS]));
/// Blocks freed recently, by size: a forwarded Linux call makes and frees about 17 small objects, and with one first-fit
/// list under one lock, 4 to 5 CPUs spent 90% of a kernel build here (results/selfhost-perf/prof3).
const CLASSES: [usize; 13] = [16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 1024, 2048, 4096];
/// All blocks are this aligned, so their sizes alone decide their class. More alignment goes to the segments.
const CLASS_ALIGN: usize = 16;
/// What a class keeps, at most: more goes back to the segments, for any size to use.
const CLASS_BYTES: usize = 256 << 10;
const CLASS_BLOCKS: usize = 1024;
#[repr(align(64))]
struct Class { free: Mutex<(*mut u8, usize)> }
// SAFETY: the list is only reached through its lock, and what it points to is free memory nothing else refers to.
unsafe impl Sync for Class {}
static FREE: [Class; CLASSES.len()] = [const { Class { free: Mutex::new((core::ptr::null_mut(), 0)) } }; CLASSES.len()];
fn class_of(layout: Layout) -> Option<usize> {
    if layout.align() > CLASS_ALIGN { return None; }
    CLASSES.iter().position(|&size| layout.size() <= size)
}
fn class_layout(class: usize) -> Layout {
    // SAFETY: the sizes above are multiples of the alignment and not near overflow.
    unsafe { Layout::from_size_align_unchecked(CLASSES[class], CLASS_ALIGN) }
}
/// Gives everything the classes hold back to the segments, so that the segments' count is what is in use, and a segment
/// holding only blocks kept here can go.
pub fn drain_classes() {
    for (class, list) in FREE.iter().enumerate() {
        let (mut block, _) = core::mem::replace(&mut *list.free.lock(), (core::ptr::null_mut(), 0));
        while !block.is_null() {
            // SAFETY: free blocks start with the next one, and came from `free_block` with this class's layout.
            let next = unsafe { *(block as *const *mut u8) };
            unsafe { HEAP.free_block(block, class_layout(class)); }
            block = next;
        }
    }
}
static RETIRED: AtomicBool = AtomicBool::new(false);
static COLLECTING: AtomicBool = AtomicBool::new(false);
static DIRTY_TABLES: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(class) = class_of(layout) else { return unsafe { self.allocate_block(layout) } };
        {
            let mut list = FREE[class].free.lock();
            let block = list.0;
            if !block.is_null() {
                // SAFETY: a free block holds the next one.
                list.0 = unsafe { *(block as *const *mut u8) };
                list.1 -= 1;
                return block;
            }
        }
        unsafe { self.allocate_block(class_layout(class)) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let Some(class) = class_of(layout) else { return unsafe { self.free_block(pointer, layout) } };
        {
            let mut list = FREE[class].free.lock();
            if list.1 < CLASS_BLOCKS.min(CLASS_BYTES / CLASSES[class]) {
                // SAFETY: the caller is done with this block, which is at least 16 bytes and aligned to 16.
                unsafe { *(pointer as *mut *mut u8) = list.0; }
                list.0 = pointer;
                list.1 += 1;
                return;
            }
        }
        unsafe { self.free_block(pointer, class_layout(class)) }
    }
}
impl KernelHeap {
    unsafe fn allocate_block(&self, layout: Layout) -> *mut u8 {
        let mut segments = self.0.lock();
        for segment in segments.iter_mut().filter(|s| s.bytes != 0) {
            if let Ok(pointer) = segment.heap.allocate_first_fit(layout) {
                segment.retired = false; return pointer.as_ptr();
            }
        }
        if !crate::paging::ready() { return core::ptr::null_mut(); }
        let Some(bytes) = layout.size().checked_add(layout.align()).and_then(|n| n.checked_add(4095)).map(|n| n & !4095) else { return core::ptr::null_mut() };
        let bytes = bytes.max(SEGMENT_BYTES.load(Ordering::Relaxed));
        if bytes as u64 > crate::mem::free_bytes() { return core::ptr::null_mut(); }
        let index = segments.iter().enumerate().skip(1).find(|(_, s)| s.bytes == 0 && !s.reaping && s.extent >= bytes).map(|(i, _)| i)
            .or_else(|| segments.iter().enumerate().skip(1).find(|(_, s)| s.bytes == 0 && !s.reaping).map(|(i, _)| i));
        let Some(index) = index else { return core::ptr::null_mut() };
        let segment = &mut segments[index];
        if segment.extent < bytes {
            let Some(extent) = bytes.checked_next_power_of_two() else { return core::ptr::null_mut() };
            let Some(base) = crate::mem::reserve_heap_range(extent as u64) else { return core::ptr::null_mut() };
            segment.base = base; segment.extent = extent;
        }
        if crate::mem::map_heap_pages(segment.base, bytes / 4096).is_err() {
            DIRTY_TABLES.store(true, Ordering::Release); RETIRED.store(true, Ordering::Release);
            return core::ptr::null_mut();
        }
        // SAFETY: newly mapped pages; the extent is exclusively owned by this segment.
        unsafe { segment.heap.init(segment.base as *mut u8, bytes); }
        segment.bytes = bytes; segment.retired = false;
        match segment.heap.allocate_first_fit(layout) {
            Ok(pointer) => pointer.as_ptr(),
            Err(_) => { segment.retired = true; RETIRED.store(true, Ordering::Release); core::ptr::null_mut() }
        }
    }
    unsafe fn free_block(&self, pointer: *mut u8, layout: Layout) {
        let mut segments = self.0.lock();
        let (index, segment) = segments.iter_mut().enumerate().find(|(_, s)| s.bytes != 0
            && pointer as u64 >= s.base && (pointer as u64) < s.base + s.bytes as u64).expect("kernel heap pointer");
        // SAFETY: GlobalAlloc's caller returns the original pointer and layout.
        unsafe { segment.heap.deallocate(NonNull::new_unchecked(pointer), layout); }
        if index != 0 && segment.heap.used() == 0 { segment.retired = true; RETIRED.store(true, Ordering::Release); }
    }
}
pub fn init() {
    let initial = segment_bytes(crate::mem::free_bytes());
    SEGMENT_BYTES.store(initial, Ordering::Relaxed);
    let base = crate::mem::alloc_zeroed(initial / 4096, 2 << 20);
    let mut segments = HEAP.0.lock();
    // SAFETY: fresh direct-mapped boot pages, kept as the initial allocator reserve.
    unsafe { segments[0].heap.init(base as *mut u8, initial); }
    segments[0].base = base; segments[0].bytes = initial; segments[0].extent = initial;
    drop(segments);
    crate::println!("heap: {} MiB initial reserve, growing by at least that", initial >> 20);
}
pub fn has_retired() -> bool { RETIRED.load(Ordering::Acquire) }
/// Committed bytes (segment frames and the tables mapping them: the heap's whole physical footprint), occupied
/// allocator bytes, and whether reclamation is pending. When it isn't, a segment leaving or joining the heap moves
/// exactly its committed bytes to or from free memory. Sampling allocates nothing and never holds the frame
/// allocator lock.
pub fn stats() -> (u64, u64, bool) {
    drain_classes();
    let segments = HEAP.0.lock();
    let committed = segments.iter().map(|s| s.bytes as u64).sum::<u64>() + crate::mem::heap_table_bytes();
    let used = segments.iter().filter(|s| s.bytes != 0).map(|s| s.heap.used() as u64).sum();
    let pending = RETIRED.load(Ordering::Acquire) || COLLECTING.load(Ordering::Acquire)
        || DIRTY_TABLES.load(Ordering::Acquire);
    (committed, used, pending)
}
/// Committed and used bytes (blocks the size classes keep count as used), unless another CPU holds the heap: for
/// `watch`'s vitals, which never wait.
pub fn try_stats() -> Option<(u64, u64)> {
    let segments = HEAP.0.try_lock()?;
    let committed = segments.iter().map(|s| s.bytes as u64).sum::<u64>() + crate::mem::heap_table_bytes();
    let used = segments.iter().filter(|s| s.bytes != 0).map(|s| s.heap.used() as u64).sum();
    Some((committed, used))
}
/// Must be called without another kernel lock: shootdown may wait for CPUs
/// that are finishing unrelated kernel operations. No allocator lock spans it.
pub fn reap_deferred() {
    if !has_retired() { return; }
    if COLLECTING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        crate::paging::serve_shootdown();
        return;
    }
    struct Guard;
    impl Drop for Guard { fn drop(&mut self) { COLLECTING.store(false, Ordering::Release); } }
    let _guard = Guard;
    for _ in 0..4 {
        let range = {
            let mut segments = HEAP.0.lock();
            if let Some((index, segment)) = segments.iter_mut().enumerate().skip(1).find(|(_, s)| s.retired) {
                let range = (index, segment.base, segment.bytes);
                segment.heap = Heap::empty(); segment.bytes = 0; segment.retired = false; segment.reaping = true;
                Some(range)
            } else if DIRTY_TABLES.swap(false, Ordering::AcqRel) {
                Some((usize::MAX, 0, 0))
            } else { RETIRED.store(false, Ordering::Release); None }
        };
        let Some((index, base, bytes)) = range else { return };
        crate::mem::free_heap_pages(base, bytes / 4096);
        if index != usize::MAX { HEAP.0.lock()[index].reaping = false; }
    }
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    // Segments earlier audits emptied (65530 mappings' tree nodes) would otherwise come back during this one.
    // stats() drains the class caches, which can empty a segment: settle that before the baseline.
    let _ = stats();
    while has_retired() { reap_deferred(); }
    let before = crate::mem::free_bytes();
    let (committed, _, _) = stats();
    assert!(!has_retired());
    let tables = crate::mem::heap_table_bytes();
    let mut large = alloc::vec::Vec::<u8>::new();
    large.try_reserve_exact(80 << 20).unwrap();
    large.resize(80 << 20, 0x5a);
    assert_eq!(large[0], 0x5a); assert_eq!(large[large.len() - 1], 0x5a);
    assert!(crate::mem::free_bytes() < before - (64 << 20));
    // The new segment's tables are part of the footprint: free memory went exactly where committed did. (32-bit
    // two-level targets have every kernel page table from the start, in every process's root: nothing to add.)
    #[cfg(not(any(target_arch = "x86", target_arch = "riscv32")))]
    assert!(crate::mem::heap_table_bytes() > tables);
    assert_eq!(crate::mem::free_bytes() + stats().0, before + committed);
    drop(large);
    while has_retired() { reap_deferred(); }
    assert_eq!(crate::mem::free_bytes(), before);
    assert_eq!((stats().0, crate::mem::heap_table_bytes()), (committed, tables));
    crate::println!("heap: growth beyond 64 MiB and empty-segment reclaim passed");
}

/// QEMU-only cutoff-fatal fixture holds the actual allocator lock across its
/// synchronous exception. The normal build has no caller or test switch.
#[cfg(all(feature="audit-test", target_arch="aarch64"))]
pub(crate) fn audit_cutoff_fault_locked(f: impl FnOnce() -> core::convert::Infallible) -> ! {
    let _held = HEAP.0.lock();
    match f() {}
}
