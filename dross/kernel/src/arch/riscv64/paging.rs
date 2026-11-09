//! Sv39 table format and kernel mappings. Kernel mappings are supervisor-only and shared.
pub use crate::address_space::*;
use crate::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, vm};
const V: u64 = 1;
const R: u64 = 2;
const W: u64 = 4;
const X: u64 = 8;
const U: u64 = 16;
const A: u64 = 64;
const D: u64 = 128;
/// Root entries below the shared supervisor mappings. Each covers 1 GiB.
pub const USER_ROOT_ENTRIES: usize = 2;
pub const ROOT_SHIFT: u32 = 30;
pub const ROOT_LEVEL: u32 = 3;
pub const FORK_SHARED: u64 = 1 << 63;
/// `sync_icache` covers instruction fetch; no page needs cleaning first.
pub const SYNC_EXECUTABLE: bool = false;
pub use crate::board::device_memory_allowed;
static ROOT: AtomicU64 = AtomicU64::new(0);
static STACK_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
pub fn stack_table_bytes() -> u64 {
    STACK_TABLE_BYTES.load(Ordering::Acquire)
}
fn stack_address(va: u64) -> bool {
    (0xffff_fff0_0000_0000..0xffff_fff0_2000_0000).contains(&va)
}
pub fn table(p: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(mem::virt(p) as *mut [u64; 512]) }
}
pub fn kernel_pml4() -> u64 {
    ROOT.load(Ordering::Acquire)
}
pub fn map_mmio(phys: u64, _: u64) -> u64 {
    mem::virt(phys)
}
pub fn init(root: u64) {
    ROOT.store(root, Ordering::Release);
    // One shared subtree for guarded kernel stacks, allocated before any process.
    let index = (0xffff_fff0_0000_0000u64 >> 30 & 511) as usize;
    table(root)[index] = (mem::alloc_phys_zeroed(1) >> 12) << 10 | V;
}
pub fn init_user_root(root: u64) {
    let k = table(kernel_pml4());
    table(root)[USER_ROOT_ENTRIES..].copy_from_slice(&k[USER_ROOT_ENTRIES..]);
}
pub fn is_valid(entry: u64) -> bool {
    entry & V != 0
}
pub fn is_table(entry: u64) -> bool {
    entry & (R | W | X) == 0
}
pub fn child(entry: u64) -> u64 {
    (entry >> 10) << 12
}
#[cfg(feature = "audit-test")]
pub fn leaf_writable(entry: u64) -> bool {
    entry & W != 0
}
/// Fault causes as `fault` takes them, for audits: a load and a store page fault.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = 13;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = 15;
pub fn user_leaf(phys: u64, flags: u64, _uncached: bool) -> u64 {
    (phys >> 12) << 10
        | V
        | U
        | A
        | D
        | R
        | if flags & vm::WRITE != 0 { W } else { 0 }
        | if flags & vm::EXECUTE != 0 { X } else { 0 }
}
pub fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut u64, Error> {
    let mut p = root;
    for shift in [30, 21] {
        let e = &mut table(p)[(va >> shift & 511) as usize];
        if *e & V == 0 {
            *e = (allocate()? >> 12) << 10 | V;
        }
        if *e & (R | W | X) != 0 {
            return Err(Error::AccessDenied);
        }
        p = child(*e);
    }
    Ok(&mut table(p)[(va >> 12 & 511) as usize])
}
pub fn kernel_map(va: u64, pa: u64) -> Result<(), Error> {
    let slot = leaf_slot(kernel_pml4(), va, || {
        let frame = mem::try_alloc_phys_zeroed(1)?;
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_add(4096, Ordering::Release);
        }
        Ok(frame)
    })?;
    unsafe {
        assert_eq!(*slot, 0);
        *slot = (pa >> 12) << 10 | V | R | W | A | D;
    }
    shootdown(0);
    Ok(())
}
pub fn kernel_unmap(va: u64) -> u64 {
    let slot = leaf_slot(kernel_pml4(), va, || Err(Error::NotFound)).unwrap();
    let p = unsafe {
        let p = child(*slot);
        *slot = 0;
        p
    };
    shootdown(0);
    // Retain the preallocated root child; reclaim an empty lowest-level table.
    let middle = child(table(kernel_pml4())[(va >> 30 & 511) as usize]);
    let e = &mut table(middle)[(va >> 21 & 511) as usize];
    let low = child(*e);
    if table(low).iter().all(|&e| e == 0) {
        *e = 0;
        shootdown(0);
        mem::free_phys(low, 1);
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_sub(4096, Ordering::Release);
        }
    }
    p
}
pub fn fault_access(cause: u64) -> Option<u64> {
    match cause {
        12 => Some(vm::EXECUTE),
        13 => Some(vm::READ),
        15 => Some(vm::WRITE),
        _ => None,
    }
}
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    let status: u64;
    unsafe {
        core::arch::asm!("csrrs {}, sstatus, {}",out(reg) status,in(reg) 1u64<<18);
    }
    let value = f();
    if status & (1 << 18) == 0 {
        unsafe {
            core::arch::asm!("csrc sstatus, {}",in(reg) 1u64<<18);
        }
    }
    value
}
/// RISC-V instruction fetch needs no per-page cleaning; `sync_icache` covers it.
pub fn sync_executable(_phys: u64) {}
pub fn sync_icache() {
    unsafe {
        core::arch::asm!("fence rw, rw", "fence.i");
    }
    if crate::smp::online() > 1 {
        let r = crate::board::sbi(0x52464e43, 0, [0, u64::MAX, 0, 0, 0, 0]);
        assert_eq!(r.0, 0, "SBI remote instruction fence");
    }
}
pub fn serve_shootdown() {
    unsafe {
        core::arch::asm!("sfence.vma");
    }
}
pub fn shootdown(_: u64) {
    serve_shootdown();
    if crate::smp::online() > 1 {
        let r = crate::board::sbi(0x52464e43, 1, [0, u64::MAX, 0, 0, 0, 0]);
        assert_eq!(r.0, 0, "SBI remote TLB fence");
    }
}
/// An implementation may cache invalid entries: other harts must see new ones before using them.
pub fn after_install(cpus: u64, executable: bool) {
    shootdown(cpus);
    if executable {
        sync_icache();
    }
}
/// Sv39 allows replacing a leaf without first invalidating the old one.
pub fn remap_barrier(_: u64) {}
pub fn fault(address: u64, cause: u64) -> bool {
    crate::sched::current_process().aspace.fault(address, cause)
}
