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
/// Root entries of Sv39's lower half, the user's. Each covers 1 GiB.
pub const USER_ROOT_ENTRIES: usize = 256;
/// The one among them that is the kernel's: the identity mapping of its linked image (dross_abi::layout::USER_HOLE),
/// shared by every process root and supervisor-only.
pub const KERNEL_ROOT_ENTRY: Option<usize> = Some(2);
pub const ROOT_SHIFT: u32 = 30;
pub const ROOT_LEVEL: u32 = 3;
/// A table entry, how many a table has, and the address bits each level translates.
pub type Entry = u64;
pub const ENTRIES: usize = 512;
pub const LEVEL_BITS: u32 = 9;
pub const FORK_SHARED: u64 = 1 << 63;
/// `sync_icache` covers instruction fetch; no page needs cleaning first.
pub const SYNC_EXECUTABLE: bool = false;
/// Guarded kernel stacks, then the kernel heap, in one GiB whose table `init` makes and never frees.
pub const STACK_BASE: u64 = 0xffff_fff0_0000_0000;
pub const STACK_WORDS: usize = 97;
pub const HEAP_BASE: u64 = 0xffff_fff0_2000_0000;
pub const HEAP_END: u64 = 0xffff_fff0_4000_0000;
/// Entries of that GiB's table are what `mem/guarded.rs` may unlink once empty.
pub const GUARDED_TABLE_SHIFT: u32 = 21;
pub use crate::board::device_memory_allowed;
static ROOT: AtomicU64 = AtomicU64::new(0);
pub fn table(p: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(mem::virt(p) as *mut [u64; 512]) }
}
pub fn kernel_root() -> u64 {
    ROOT.load(Ordering::Acquire)
}
/// What is loaded while no process is: the kernel's own root.
pub fn idle_user_root() -> u64 {
    kernel_root()
}
/// Whether the kernel's address space is set up, so the heap can grow.
pub fn ready() -> bool {
    kernel_root() != 0
}
/// Where kernel mappings are changed: the shared supervisor entries every process root copies.
pub fn kernel_map_root() -> u64 {
    kernel_root()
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
    let k = table(kernel_root());
    table(root)[USER_ROOT_ENTRIES..].copy_from_slice(&k[USER_ROOT_ENTRIES..]);
    if let Some(index) = KERNEL_ROOT_ENTRY {
        table(root)[index] = k[index];
    }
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
pub fn kernel_leaf(pa: u64) -> u64 {
    (pa >> 12) << 10 | V | R | W | A | D
}
pub fn leaf_writable(entry: u64) -> bool {
    entry & W != 0
}
/// The same leaf, read-only.
pub fn leaf_read_only(entry: u64) -> u64 {
    entry & !W
}
/// Drops this hart's translation of the page at `va`.
pub fn flush_page(va: u64) {
    // SAFETY: invalidates one page's translations, for every address space.
    unsafe { core::arch::asm!("sfence.vma {}, zero", in(reg) va) };
}
/// Fault causes as `fault` takes them, for audits: a load and a store page fault.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = 13;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = 15;
pub fn user_leaf(phys: u64, flags: u64, _uncached: bool, _display: bool) -> u64 {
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
/// A hart may cache an entry that was invalid, so one that runs into it after another hart installed it faults; the
/// fault then finds it present and flushes there (`fault`, `kernel_fault`). Only this hart's TLB is flushed here, as
/// a fence to every hart for each page a program touches first costs a round of interrupts through SBI.
pub fn after_install(_cpus: u64, executable: bool) {
    serve_shootdown();
    if executable {
        sync_icache();
    }
}
/// A kernel access to a user page another hart installed while this one held its old, invalid entry: true if the
/// page is there now, so that the access can be repeated.
pub fn kernel_fault(address: u64) -> bool {
    let present = address < dross_abi::USER_TOP
        && crate::sched::try_current_process().is_some_and(|p| p.aspace.present(address));
    if present {
        flush_page(address);
    }
    present
}
pub fn after_kernel_map() {
    shootdown(0);
}
/// Sv39 allows replacing a leaf without first invalidating the old one.
pub fn remap_barrier(_: u64) {}
pub fn fault(address: u64, cause: u64) -> bool {
    let present = crate::sched::current_process().aspace.fault(address, cause);
    // Another hart may have installed it, with this one's old entry left in its TLB.
    if present {
        flush_page(address);
    }
    present
}
