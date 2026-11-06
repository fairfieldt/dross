pub use crate::physical::*;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;
pub fn map_mmio(phys: u64, _: u64) -> u64 {
    virt(phys)
}
// Shared high-half roots are allocated before process creation. Stack guard
// pages remain unmapped; backing pages and empty tables are released together.
const STACK_BASE: u64 = 0xffff_fff0_0000_0000;
const STACK_PAGES: usize = 20;
const STACK_SLOT: u64 = (STACK_PAGES as u64 + 1) * 4096;
// Keep all guarded slots below the kernel heap, even with debug-sized stacks.
const STACK_WORDS: usize = 97;
const _: () = assert!(STACK_WORDS as u64 * 64 * STACK_SLOT <= 0x2000_0000);
static STACK_USED: Mutex<[u64; STACK_WORDS]> = Mutex::new([0; STACK_WORDS]);
static KERNEL_MAP: Mutex<()> = Mutex::new(());
pub fn alloc_stack(pages: usize) -> u64 {
    try_alloc_stack(pages).expect("boot stack")
}
pub fn try_alloc_stack(pages: usize) -> Result<u64, Error> {
    let _guard = KERNEL_MAP.lock();
    if pages == 0 || pages > STACK_PAGES {
        return Err(Error::InvalidArgs);
    }
    let mut used = STACK_USED.lock();
    let word = used
        .iter()
        .position(|&w| w != u64::MAX)
        .ok_or(Error::NoMemory)?;
    let bit = used[word].trailing_ones();
    used[word] |= 1u64 << bit;
    let base = STACK_BASE + (word as u64 * 64 + bit as u64) * STACK_SLOT + 4096;
    drop(used);
    let mut installed = 0;
    for i in 0..pages {
        let p = match try_alloc_phys_zeroed(1) {
            Ok(p) => p,
            Err(e) => {
                free_stack_locked(base, installed);
                release_slot(base);
                return Err(e);
            }
        };
        if let Err(e) = crate::paging::kernel_map(base + i as u64 * 4096, p) {
            free_phys(p, 1);
            free_stack_locked(base, installed);
            release_slot(base);
            return Err(e);
        }
        installed += 1;
    }
    Ok(base)
}
fn free_stack_locked(base: u64, pages: usize) {
    for i in 0..pages {
        let p = crate::paging::kernel_unmap(base + i as u64 * 4096);
        free_phys(p, 1);
    }
}
fn release_slot(base: u64) {
    let slot = (base - STACK_BASE - 4096) / STACK_SLOT;
    let mut used = STACK_USED.lock();
    assert_ne!(used[slot as usize / 64] & (1 << (slot % 64)), 0);
    used[slot as usize / 64] &= !(1 << (slot % 64));
}
pub fn free_stack(base: u64, pages: usize) {
    let _guard = KERNEL_MAP.lock();
    free_stack_locked(base, pages);
    release_slot(base);
}
pub fn stack_table_bytes() -> u64 {
    crate::paging::stack_table_bytes()
}
pub fn stack_reclaim_pending() -> bool {
    false
}
pub fn reap_stack_tables() {}
static HEAP_NEXT: AtomicU64 = AtomicU64::new(0xffff_fff0_2000_0000);
pub fn reserve_heap_range(bytes: u64) -> Option<u64> {
    HEAP_NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |base| {
            base.checked_add(bytes)
                .filter(|&end| end <= 0xffff_fff0_4000_0000)
        })
        .ok()
}
pub fn map_heap_pages(base: u64, pages: usize) -> Result<(), Error> {
    let _guard = KERNEL_MAP.lock();
    for i in 0..pages {
        let p = match try_alloc_phys_zeroed(1) {
            Ok(p) => p,
            Err(e) => {
                free_stack_locked(base, i);
                return Err(e);
            }
        };
        if let Err(e) = crate::paging::kernel_map(base + i as u64 * 4096, p) {
            free_phys(p, 1);
            free_stack_locked(base, i);
            return Err(e);
        }
    }
    Ok(())
}
pub fn free_heap_pages(base: u64, pages: usize) {
    let _guard = KERNEL_MAP.lock();
    free_stack_locked(base, pages);
}
