//! Physical memory (the `pmm` bitmap over the loader's memory map), the direct map, and MMIO mappings.

use bootinfo::DIRECT_MAP;
use dross_abi::Error;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use pmm::FRAME;
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags as F, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

pub use crate::physical::*;
const MMIO_BASE:u64=0xffff_c000_0000_0000;
static MMIO_NEXT:AtomicU64=AtomicU64::new(MMIO_BASE);
#[cfg(feature = "audit-test")]
pub fn audit_test() {
    fn settle() {
        let deadline = crate::time::now_ns().saturating_add(1_000_000_000);
        while stack_reclaim_pending() {
            reap_stack_tables();
            assert!(crate::time::now_ns() < deadline, "stack table reclamation stalled");
        }
    }
    settle();
    // Start in a new PD range; each attempt uses a cold PT. Rollback must release table
    // frames as well as stack backing. Injection remains boot-only.
    STACK_NEXT.store(STACK_NEXT.load(Ordering::Relaxed).next_multiple_of(1 << 30), Ordering::Relaxed);
    for allocation in 0..5 {
        STACK_NEXT.store(STACK_NEXT.load(Ordering::Relaxed).next_multiple_of(2 << 20), Ordering::Relaxed);
        let before = free_bytes();
        let tables = stack_table_bytes();
        fail_after(allocation);
        let result = try_alloc_stack(16);
        fail_after(-1);
        assert!(matches!(result, Err(Error::NoMemory)));
        settle();
        assert_eq!(free_bytes(), before);
        assert_eq!(stack_table_bytes(), tables);
        let stack = try_alloc_stack(16).unwrap();
        // SAFETY: both addresses belong to this writable stack mapping.
        unsafe {
            (stack as *mut u64).write_volatile(0x1234);
            ((stack + 15 * FRAME) as *mut u64).write_volatile(0x5678);
            assert_eq!((stack as *const u64).read_volatile(), 0x1234);
            assert_eq!(((stack + 15 * FRAME) as *const u64).read_volatile(), 0x5678);
        }
        free_stack(stack, 16);
        settle();
        assert_eq!(free_bytes(), before);
        assert_eq!(stack_table_bytes(), tables);
    }
    STACK_NEXT.store(STACK_NEXT.load(Ordering::Relaxed).next_multiple_of(2 << 20), Ordering::Relaxed);
    let before = free_bytes(); let tables = stack_table_bytes();
    let first = try_alloc_stack(16).unwrap();
    let neighbor = try_alloc_stack(16).unwrap();
    // SAFETY: neighbor remains mapped while the first stack is reclaimed.
    unsafe { (neighbor as *mut u64).write_volatile(0xcafe); }
    free_stack(first, 16); settle();
    assert!(stack_table_bytes() > tables);
    assert_eq!(unsafe { (neighbor as *const u64).read_volatile() }, 0xcafe);
    free_stack(neighbor, 16); settle();
    assert_eq!(free_bytes(), before); assert_eq!(stack_table_bytes(), tables);
    crate::println!("memory: stack allocation failure rollback passed");
    crate::println!("memory: stack table reclamation preserves neighbors and retries all 5 allocation failures");
}

struct PageTableFrames { stack: bool }
static STACK_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
/// Live table frames allocated for stacks; shared roots are never retired.
pub fn stack_table_bytes() -> u64 { STACK_TABLE_BYTES.load(Ordering::Acquire) }

// SAFETY: hands out unused frames; the mapper zeroes the tables it makes from them.
unsafe impl FrameAllocator<Size4KiB> for PageTableFrames {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_phys(1, FRAME, u64::MAX).map(|p| {
            if self.stack { STACK_TABLE_BYTES.fetch_add(FRAME, Ordering::Release); }
            PhysFrame::containing_address(PhysAddr::new(p))
        })
    }
}

static MAPPER_LOCK: Mutex<()> = Mutex::new(());

/// Kernel stacks live here (PML4 slot 416), each with an unmapped guard page below it, so an overflow faults
/// instead of writing into whatever frame lies below.
const STACK_BASE: u64 = 0xffff_d000_0000_0000;
const STACK_END: u64 = 0xffff_d800_0000_0000;
static STACK_NEXT: AtomicU64 = AtomicU64::new(STACK_BASE);
static STACK_DIRTY: AtomicBool = AtomicBool::new(false);
static STACK_COLLECTING: AtomicBool = AtomicBool::new(false);

pub fn stack_reclaim_pending() -> bool {
    STACK_DIRTY.load(Ordering::Acquire) || STACK_COLLECTING.load(Ordering::Acquire)
}

fn kernel_mapper() -> OffsetPageTable<'static> {
    let (pml4, _) = Cr3::read();
    // SAFETY: the kernel half is shared by every PML4; MAPPER_LOCK serializes changes to it.
    unsafe { OffsetPageTable::new(&mut *(virt(pml4.start_address().as_u64()) as *mut PageTable), VirtAddr::new(DIRECT_MAP)) }
}

/// A zeroed kernel stack of `pages` pages; returns its lowest address.
pub fn alloc_stack(pages: usize) -> u64 {
    try_alloc_stack(pages).expect("boot stack allocation")
}

pub fn try_alloc_stack(pages: usize) -> Result<u64, Error> {
    let _guard = MAPPER_LOCK.lock();
    let bytes = (pages as u64).checked_add(1).and_then(|n| n.checked_mul(FRAME)).ok_or(Error::NoMemory)?;
    let base = STACK_NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed,
        |next| next.checked_add(bytes).filter(|end| *end <= STACK_END)).map_err(|_| Error::NoMemory)? + FRAME;
    let mut mapper = kernel_mapper();
    for i in 0..pages as u64 {
        let Some(frame) = alloc_phys(1, FRAME, u64::MAX) else {
            free_stack_pages(&mut mapper, base, i);
            STACK_DIRTY.store(true, Ordering::Release);
            return Err(Error::NoMemory);
        };
        zero_phys(frame, 1);
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base + i * FRAME));
        let flags = F::PRESENT | F::WRITABLE | F::NO_EXECUTE;
        // SAFETY: a fresh range of the stack window, to a fresh frame.
        match unsafe { mapper.map_to(page, PhysFrame::containing_address(PhysAddr::new(frame)), flags, &mut PageTableFrames { stack: true }) } {
            Ok(flush) => flush.flush(),
            Err(_) => {
                free_phys(frame, 1);
                free_stack_pages(&mut mapper, base, i);
                STACK_DIRTY.store(true, Ordering::Release);
                return Err(Error::NoMemory);
            }
        }
    }
    Ok(base)
}

fn free_stack_pages(mapper: &mut OffsetPageTable<'_>, base: u64, pages: u64) {
    for i in 0..pages {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base + i * FRAME));
        if let Ok((frame, flush)) = mapper.unmap(page) {
            flush.flush();
            free_phys(frame.start_address().as_u64(), 1);
        }
    }
}

/// Frees a stack from `alloc_stack` (its addresses are not reused).
pub fn free_stack(base: u64, pages: usize) {
    let _guard = MAPPER_LOCK.lock();
    let mut mapper = kernel_mapper();
    free_stack_pages(&mut mapper, base, pages as u64);
    // Data pages have no remaining stack users and virtual addresses never recur.
    // Table frames need a global flush, deferred until no other lock is held.
    STACK_DIRTY.store(true, Ordering::Release);
}

/// Maps `size` bytes of device memory at `phys` uncached (PCD|PWT, no execute) and returns the virtual address
/// of `phys`. Mappings are permanent.
pub fn map_mmio(phys: u64, size: u64) -> u64 {
    let _guard = MAPPER_LOCK.lock();
    let first = phys & !(FRAME - 1);
    let pages = (phys + size - first).div_ceil(FRAME);
    let base = MMIO_NEXT.fetch_add(pages * FRAME, Ordering::Relaxed);
    let mut mapper = kernel_mapper();
    for i in 0..pages {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base + i * FRAME));
        let frame = PhysFrame::containing_address(PhysAddr::new(first + i * FRAME));
        let flags = F::PRESENT | F::WRITABLE | F::NO_CACHE | F::WRITE_THROUGH | F::NO_EXECUTE;
        // SAFETY: a fresh virtual range in the MMIO window, mapped to device memory.
        unsafe { mapper.map_to(page, frame, flags, &mut PageTableFrames { stack: false }).expect("map_mmio").flush() };
    }
    base + (phys - first)
}

// Dedicated shared-kernel slots 400..415; reclaimed extents can be reused only
// after a full cross-CPU invalidation. No heap allocation occurs in these helpers.
const HEAP_BASE: u64 = 0xffff_c800_0000_0000;
static HEAP_NEXT: AtomicU64 = AtomicU64::new(HEAP_BASE);
pub fn reserve_heap_range(bytes: u64) -> Option<u64> {
    HEAP_NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed,
        |base| base.checked_add(bytes).filter(|end| *end <= HEAP_BASE + (16u64 << 39))).ok()
}
pub fn map_heap_pages(base: u64, pages: usize) -> Result<(), Error> {
    let _guard = MAPPER_LOCK.lock();
    let mut mapper = kernel_mapper();
    for index in 0..pages as u64 {
        let Some(frame) = alloc_phys(1, FRAME, u64::MAX) else { free_stack_pages(&mut mapper, base, index); return Err(Error::NoMemory) };
        zero_phys(frame, 1);
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base + index * FRAME));
        // SAFETY: unpublished fresh kernel range, to freshly owned frames.
        match unsafe { mapper.map_to(page, PhysFrame::containing_address(PhysAddr::new(frame)), F::PRESENT | F::WRITABLE | F::NO_EXECUTE, &mut PageTableFrames { stack: false }) } {
            Ok(flush) => flush.flush(),
            Err(_) => { free_phys(frame, 1); free_stack_pages(&mut mapper, base, index); return Err(Error::NoMemory); }
        }
    }
    Ok(())
}
/// Chain empty, unlinked frames without allocating scratch storage. PRESENT
/// stays clear even if another CPU still has a cached parent-table reference.
fn retire_frame(head: &mut u64, frame: u64) {
    // SAFETY: dead data, or an empty unlinked page table, in the direct map.
    unsafe { (virt(frame) as *mut u64).write(*head); }
    *head = frame;
}

/// Caller holds MAPPER_LOCK. Shared PDPT roots are preserved by the caller;
/// only empty descendants are unlinked. Returns emptiness and retired count.
fn prune_tables(phys: u64, level: u32, head: &mut u64) -> (bool, u64) {
    // SAFETY: MAPPER_LOCK exclusively owns changes to shared kernel tables.
    let entries = unsafe { &mut *(virt(phys) as *mut PageTable) };
    let mut empty = true;
    let mut count = 0;
    for entry in entries.iter_mut() {
        if !entry.flags().contains(F::PRESENT) { continue; }
        if level > 1 && !entry.flags().contains(F::HUGE_PAGE) {
            let child = entry.addr().as_u64();
            let (child_empty, retired) = prune_tables(child, level - 1, head);
            count += retired;
            if child_empty {
                entry.set_unused(); retire_frame(head, child); count += 1; continue;
            }
        }
        empty = false;
    }
    (empty, count)
}

/// No mapper, heap, runqueue or object lock may span this call.
fn release_retired(mut head: u64) {
    let online = crate::smp::online();
    crate::paging::shootdown(if online >= 64 { u64::MAX } else { (1u64 << online) - 1 });
    while head != 0 {
        let frame = head;
        // SAFETY: the direct map remains live after retired aliases disappear.
        head = unsafe { (virt(frame) as *const u64).read() };
        free_phys(frame, 1);
    }
}

/// Runs at the same lock-free safe points as heap reclamation, never in a
/// thread/stack destructor. New allocations cannot reuse retired table frames
/// until every online CPU has flushed its paging-structure caches.
/// Reclamation checks: results/stability/stack-tables-full-20261103/.
pub fn reap_stack_tables() {
    if !stack_reclaim_pending() { return; }
    if STACK_COLLECTING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        crate::paging::serve_shootdown(); return;
    }
    struct Guard;
    impl Drop for Guard { fn drop(&mut self) { STACK_COLLECTING.store(false, Ordering::Release); } }
    let _guard = Guard;
    if !STACK_DIRTY.swap(false, Ordering::AcqRel) { return; }
    let mut head = 0;
    let mut count = 0;
    {
        let _guard = MAPPER_LOCK.lock();
        let root = Cr3::read().0.start_address().as_u64();
        // SAFETY: all address spaces share these permanent kernel PDPT roots.
        let root = unsafe { &mut *(virt(root) as *mut PageTable) };
        let slots = (STACK_NEXT.load(Ordering::Relaxed) - STACK_BASE).div_ceil(1u64 << 39);
        for slot in 416..416 + slots as usize {
            if root[slot].flags().contains(F::PRESENT) {
                count += prune_tables(root[slot].addr().as_u64(), 3, &mut head).1;
            }
        }
    }
    if head != 0 { release_retired(head); }
    STACK_TABLE_BYTES.fetch_sub(count * FRAME, Ordering::Release);
}

pub fn free_heap_pages(base: u64, pages: usize) {
    let mut head = 0;
    {
        let _guard = MAPPER_LOCK.lock();
        let mut mapper = kernel_mapper();
        for index in 0..pages as u64 {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(base + index * FRAME));
            if let Ok((frame, flush)) = mapper.unmap(page) { flush.flush(); retire_frame(&mut head, frame.start_address().as_u64()); }
        }
        let root = Cr3::read().0.start_address().as_u64();
        // SAFETY: this process shares all kernel-half PDPTs; these roots persist.
        let root = unsafe { &mut *(virt(root) as *mut PageTable) };
        for slot in 400..416 {
            if root[slot].flags().contains(F::PRESENT) { prune_tables(root[slot].addr().as_u64(), 3, &mut head); }
        }
    }
    release_retired(head);
}
