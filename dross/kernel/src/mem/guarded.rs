//! Kernel stacks and heap pages in the kernel half, on the architecture's table format (`paging`).
//!
//! Each stack has a slot with an unmapped guard page below it, so an overflow faults instead of writing into the
//! frame below. A freed stack's entries are cleared at once, but its frames and its slot are retired: they are
//! reused only after `reap_stack_tables` has invalidated every CPU's TLB, once for everything retired since the
//! last time. Tables left empty below the permanent ones go the same way. Nothing here allocates from the heap.
pub use crate::physical::*;
use crate::paging::{
    GUARDED_TABLE_SHIFT, HEAP_BASE, HEAP_END, ROOT_LEVEL, STACK_BASE, STACK_WORDS, after_kernel_map, child,
    is_table, is_valid, kernel_leaf, kernel_map_root, leaf_slot, level_entries, level_for_shift, level_index,
    level_shift, table,
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;
pub use crate::paging::map_mmio;

const FRAME_BYTES: u64 = 4096;
const STACK_PAGES: usize = 20;
const STACK_SLOT: u64 = (STACK_PAGES as u64 + 1) * FRAME_BYTES;
const STACK_END: u64 = STACK_BASE + STACK_WORDS as u64 * 64 * STACK_SLOT;
// Keep all guarded slots below the kernel heap, even with debug-sized stacks.
const _: () = assert!(STACK_END <= HEAP_BASE || STACK_BASE >= HEAP_END);

struct Slots {
    /// Allocated or retired.
    used: [u64; STACK_WORDS],
    /// Freed since the last reap began.
    retired: [u64; STACK_WORDS],
    /// Data frames and empty tables, chained through their first word, waiting for the next shootdown.
    frames: u64,
}
/// Serializes changes to the kernel tables of stacks and heap, and holds the slots.
static KERNEL_MAP: Mutex<Slots> = Mutex::new(Slots {
    used: [0; STACK_WORDS],
    retired: [0; STACK_WORDS],
    frames: 0,
});
/// Slots and frames the running reap invalidates; released when it has.
static FLUSHING: Mutex<[u64; STACK_WORDS]> = Mutex::new([0; STACK_WORDS]);
static DIRTY: AtomicBool = AtomicBool::new(false);
static COLLECTING: AtomicBool = AtomicBool::new(false);
static STACK_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
static HEAP_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);

/// Live table frames allocated for stacks; the permanent tables above them aren't counted.
pub fn stack_table_bytes() -> u64 {
    STACK_TABLE_BYTES.load(Ordering::Acquire)
}

/// Live table frames mapping heap segments, counted as stack tables are: the heap's physical footprint includes
/// them, and they come and go with its segments.
pub fn heap_table_bytes() -> u64 {
    HEAP_TABLE_BYTES.load(Ordering::Acquire)
}

fn stack_address(va: u64) -> bool {
    (STACK_BASE..STACK_END).contains(&va)
}

fn heap_address(va: u64) -> bool {
    (HEAP_BASE..HEAP_END).contains(&va)
}

/// Chains an unreachable frame for release after the next shootdown.
fn retire_frame(head: &mut u64, frame: u64) {
    // SAFETY: dead data, or an empty unlinked page table, in the direct map.
    unsafe { (virt(frame) as *mut u64).write(*head) };
    *head = frame;
}

/// Maps a fresh zeroed frame at `va`. The caller holds KERNEL_MAP.
fn map_page(va: u64) -> Result<(), Error> {
    let frame = try_alloc_phys_zeroed(1)?;
    let slot = leaf_slot(kernel_map_root(), va, || {
        let table = try_alloc_phys_zeroed(1)?;
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_add(FRAME_BYTES, Ordering::Release);
        } else if heap_address(va) {
            HEAP_TABLE_BYTES.fetch_add(FRAME_BYTES, Ordering::Release);
        }
        Ok(table)
    });
    match slot {
        Ok(slot) => {
            // SAFETY: an entry of the guarded window that nothing maps.
            unsafe {
                assert!(!is_valid(*slot));
                *slot = kernel_leaf(frame);
            }
            Ok(())
        }
        Err(e) => {
            free_phys(frame, 1);
            Err(e)
        }
    }
}

/// Clears the entries of [base, base + pages) and chains their frames on `head`. The caller holds KERNEL_MAP.
fn unmap_pages(head: &mut u64, base: u64, pages: usize) {
    for i in 0..pages as u64 {
        if let Ok(slot) = leaf_slot(kernel_map_root(), base + i * FRAME_BYTES, || Err(Error::NotFound)) {
            // SAFETY: an entry of this guarded range, which its owner no longer uses.
            unsafe {
                if is_valid(*slot) {
                    let frame = child(*slot);
                    *slot = 0;
                    retire_frame(head, frame);
                }
            }
        }
    }
}

/// A zeroed kernel stack of `pages` pages; returns its lowest address.
pub fn alloc_stack(pages: usize) -> u64 {
    try_alloc_stack(pages).expect("boot stack")
}

pub fn try_alloc_stack(pages: usize) -> Result<u64, Error> {
    if pages == 0 || pages > STACK_PAGES {
        return Err(Error::InvalidArgs);
    }
    let mut slots = KERNEL_MAP.lock();
    let word = slots
        .used
        .iter()
        .position(|&w| w != u64::MAX)
        .ok_or(Error::NoMemory)?;
    let bit = slots.used[word].trailing_ones();
    slots.used[word] |= 1u64 << bit;
    let base = STACK_BASE + (word as u64 * 64 + bit as u64) * STACK_SLOT + FRAME_BYTES;
    for i in 0..pages {
        if let Err(e) = map_page(base + i as u64 * FRAME_BYTES) {
            unmap_pages(&mut slots.frames, base, i);
            slots.retired[word] |= 1u64 << bit;
            DIRTY.store(true, Ordering::Release);
            return Err(e);
        }
    }
    drop(slots);
    after_kernel_map();
    Ok(base)
}

/// Frees a stack from `alloc_stack`. Its slot and frames come back after the next shootdown.
pub fn free_stack(base: u64, pages: usize) {
    let slot = (base - STACK_BASE - FRAME_BYTES) / STACK_SLOT;
    let mut slots = KERNEL_MAP.lock();
    assert_ne!(slots.used[slot as usize / 64] & (1 << (slot % 64)), 0);
    unmap_pages(&mut slots.frames, base, pages);
    slots.retired[slot as usize / 64] |= 1 << (slot % 64);
    DIRTY.store(true, Ordering::Release);
}

pub fn stack_reclaim_pending() -> bool {
    DIRTY.load(Ordering::Acquire) || COLLECTING.load(Ordering::Acquire)
}

/// Unlinks tables left empty below the permanent ones over [start, end), chaining them on `head`; returns how
/// many of them were stacks' and how many the heap's. The windows are aligned beyond any table pruned here, so a
/// table's first address says whose it is. The caller holds KERNEL_MAP.
fn prune(head: &mut u64, start: u64, end: u64) -> (u64, u64) {
    fn empty(phys: u64, level: u32, base: u64, range: (u64, u64), head: &mut u64, count: &mut (u64, u64)) -> bool {
        let mut unused = true;
        let span = 1u64 << level_shift(level);
        for index in 0..level_entries(level) {
            let entry = &mut table(phys)[index];
            if !is_valid(*entry) {
                continue;
            }
            let at = base + index as u64 * span;
            if level > 1 && is_table(*entry) && at < range.1 && at + span > range.0 {
                let next = child(*entry);
                if empty(next, level - 1, at, range, head, count) {
                    *entry = 0;
                    retire_frame(head, next);
                    if stack_address(at) {
                        count.0 += 1;
                    } else if heap_address(at) {
                        count.1 += 1;
                    }
                    continue;
                }
            }
            unused = false;
        }
        unused
    }
    let permanent = level_for_shift(GUARDED_TABLE_SHIFT);
    assert!(permanent < ROOT_LEVEL);
    let span = 1u64 << level_shift(permanent + 1);
    let mut count = (0, 0);
    let mut at = start;
    while at < end {
        // Down to the permanent table whose entries are GUARDED_TABLE_SHIFT wide, which is never unlinked.
        let base = at & !(span - 1);
        let stop = end.min(base + span);
        let mut phys = kernel_map_root();
        let mut found = true;
        for level in (permanent + 1..=ROOT_LEVEL).rev() {
            let entry = table(phys)[level_index(at, level)];
            if !is_valid(entry) || !is_table(entry) {
                found = false;
                break;
            }
            phys = child(entry);
        }
        if found {
            empty(phys, permanent, base, (at, stop), head, &mut count);
        }
        at = stop;
    }
    count
}

/// Invalidates every CPU's TLB once for what was freed since the last time, then releases it. Runs at lock-free safe
/// points (system call return, after a switch, the idle loop), never in a thread or stack destructor.
pub fn reap_stack_tables() {
    if !stack_reclaim_pending() {
        return;
    }
    if COLLECTING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        crate::paging::serve_shootdown();
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            COLLECTING.store(false, Ordering::Release);
        }
    }
    let _guard = Guard;
    if !DIRTY.swap(false, Ordering::AcqRel) {
        return;
    }
    let mut flushing = FLUSHING.lock();
    let (head, tables) = {
        let mut slots = KERNEL_MAP.lock();
        let (tables, _) = prune(&mut slots.frames, STACK_BASE, STACK_END);
        for (out, retired) in flushing.iter_mut().zip(slots.retired.iter_mut()) {
            *out = core::mem::take(retired);
        }
        (core::mem::take(&mut slots.frames), tables)
    };
    release(head);
    STACK_TABLE_BYTES.fetch_sub(tables * FRAME_BYTES, Ordering::Release);
    let mut slots = KERNEL_MAP.lock();
    for (used, done) in slots.used.iter_mut().zip(flushing.iter_mut()) {
        *used &= !core::mem::take(done);
    }
}

/// Invalidates every CPU's TLB, then frees the chained frames. No lock may span this.
fn release(mut head: u64) {
    let online = crate::smp::online();
    crate::paging::shootdown(if online >= 64 { u64::MAX } else { (1u64 << online) - 1 });
    while head != 0 {
        let frame = head;
        // SAFETY: the direct map remains live after retired aliases disappear.
        head = unsafe { (virt(frame) as *const u64).read() };
        free_phys(frame, 1);
    }
}

static HEAP_NEXT: AtomicU64 = AtomicU64::new(HEAP_BASE);
pub fn reserve_heap_range(bytes: u64) -> Option<u64> {
    HEAP_NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |base| {
            base.checked_add(bytes).filter(|&end| end <= HEAP_END)
        })
        .ok()
}
pub fn map_heap_pages(base: u64, pages: usize) -> Result<(), Error> {
    let slots = KERNEL_MAP.lock();
    for i in 0..pages {
        if let Err(e) = map_page(base + i as u64 * FRAME_BYTES) {
            let mut head = 0;
            unmap_pages(&mut head, base, i);
            drop(slots);
            release(head);
            return Err(e);
        }
    }
    drop(slots);
    after_kernel_map();
    Ok(())
}
/// Heap addresses aren't reused, but their frames and tables are, so they are released here, after a shootdown.
pub fn free_heap_pages(base: u64, pages: usize) {
    let mut head = 0;
    let (_, tables) = {
        let _slots = KERNEL_MAP.lock();
        unmap_pages(&mut head, base, pages);
        prune(&mut head, HEAP_BASE, HEAP_NEXT.load(Ordering::Relaxed))
    };
    release(head);
    HEAP_TABLE_BYTES.fetch_sub(tables * FRAME_BYTES, Ordering::Release);
}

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
    // Every allocation a stack makes, failed in turn: rollback releases the stack's frames, its tables and its slot.
    for allocation in 0..5 {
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
            ((stack + 15 * FRAME_BYTES) as *mut u64).write_volatile(0x5678);
            assert_eq!((stack as *const u64).read_volatile(), 0x1234);
            assert_eq!(((stack + 15 * FRAME_BYTES) as *const u64).read_volatile(), 0x5678);
        }
        free_stack(stack, 16);
        settle();
        assert_eq!(free_bytes(), before);
        assert_eq!(stack_table_bytes(), tables);
    }
    let before = free_bytes();
    let tables = stack_table_bytes();
    let first = try_alloc_stack(16).unwrap();
    let neighbor = try_alloc_stack(16).unwrap();
    // SAFETY: neighbor remains mapped while the first stack is reclaimed.
    unsafe { (neighbor as *mut u64).write_volatile(0xcafe) };
    free_stack(first, 16);
    // A retired slot isn't handed out before the shootdown; after it, it is.
    let third = try_alloc_stack(16).unwrap();
    assert_ne!(third, first);
    free_stack(third, 16);
    settle();
    assert_eq!(unsafe { (neighbor as *const u64).read_volatile() }, 0xcafe);
    let again = try_alloc_stack(16).unwrap();
    assert_eq!(again, first);
    free_stack(again, 16);
    free_stack(neighbor, 16);
    settle();
    assert_eq!(free_bytes(), before);
    assert_eq!(stack_table_bytes(), tables);
    crate::println!("memory: stack allocation failure rollback passed");
    crate::println!("memory: stack table reclamation preserves neighbors and retries all 5 allocation failures");
    crate::println!("memory: stack slots are reused only after their shootdown");
}
