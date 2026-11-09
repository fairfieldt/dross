//! VMSAv8-64 4 KiB translation: TTBR0 for user space, TTBR1 for the kernel, 48-bit addresses in both.
pub use crate::address_space::*;
use crate::mem;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, vm};
pub const VALID: u64 = 1;
/// A next-level table, or a page at the last level. Without it, a valid entry above the last level is a block.
pub const TABLE: u64 = 2;
const ATTR_DEVICE: u64 = 1 << 2;
pub const ATTR_NORMAL: u64 = 0;
pub const ATTR_DEVICE_BLOCK: u64 = ATTR_DEVICE;
pub const ATTR_NONCACHED: u64 = 2 << 2;
const AP_USER: u64 = 1 << 6;
pub const AP_READ_ONLY: u64 = 1 << 7;
pub const SHAREABLE: u64 = 3 << 8;
pub const ACCESSED: u64 = 1 << 10;
pub const NOT_GLOBAL: u64 = 1 << 11;
pub const PXN: u64 = 1 << 53;
pub const UXN: u64 = 1 << 54;
const ADDRESS: u64 = 0x0000_ffff_ffff_f000;
/// The lower half: 256 root entries of 512 GiB each.
pub const USER_ROOT_ENTRIES: usize = 256;
pub const ROOT_SHIFT: u32 = 39;
pub const ROOT_LEVEL: u32 = 4;
pub const FORK_SHARED: u64 = 1 << 63;
/// Instruction fetch may miss data still in the data cache: executable pages are cleaned (`sync_executable`).
pub const SYNC_EXECUTABLE: bool = true;
pub use crate::board::device_memory_allowed;
/// An alias of the first GiB of physical addresses with device attributes. All of QEMU virt's low MMIO is there.
pub const DEVICE_MAP: u64 = 0xffff_8080_0000_0000;
const DEVICE_MAP_BYTES: u64 = 1 << 30;
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static EMPTY_ROOT: AtomicU64 = AtomicU64::new(0);
static STACK_TABLE_BYTES: AtomicU64 = AtomicU64::new(0);
static PAN: AtomicBool = AtomicBool::new(false);
pub fn stack_table_bytes() -> u64 {
    STACK_TABLE_BYTES.load(Ordering::Acquire)
}
fn stack_address(va: u64) -> bool {
    (0xffff_fff0_0000_0000..0xffff_fff0_2000_0000).contains(&va)
}
pub fn table(p: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(mem::virt(p) as *mut [u64; 512]) }
}
/// What TTBR0 holds while no process is loaded: a root with nothing in it. The kernel's own root is TTBR1's.
pub fn kernel_pml4() -> u64 {
    EMPTY_ROOT.load(Ordering::Acquire)
}
pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Acquire)
}
pub fn map_mmio(phys: u64, len: u64) -> u64 {
    assert!(phys.checked_add(len).is_some_and(|end| end <= DEVICE_MAP_BYTES), "MMIO outside the device map");
    DEVICE_MAP + phys
}
pub fn init(kernel_root: u64, empty_root: u64) {
    KERNEL_ROOT.store(kernel_root, Ordering::Release);
    EMPTY_ROOT.store(empty_root, Ordering::Release);
    // One table for the GiB of guarded stacks and heap, which stays while they come and go.
    let va = 0xffff_fff0_0000_0000u64;
    let upper = child(table(kernel_root)[(va >> 39 & 511) as usize]);
    table(upper)[(va >> 30 & 511) as usize] = mem::alloc_phys_zeroed(1) | VALID | TABLE;
}
/// Per-CPU state of kernel access to user memory: Privileged Access Never where the CPU has it.
pub fn init_cpu() {
    let features: u64;
    unsafe {
        asm!("mrs {}, id_aa64mmfr1_el1", out(reg) features);
    }
    if features >> 20 & 15 == 0 {
        return;
    }
    PAN.store(true, Ordering::Relaxed);
    unsafe {
        // Clearing SCTLR_EL1.SPAN sets PAN on every exception to EL1.
        asm!("mrs {tmp}, sctlr_el1", "bic {tmp}, {tmp}, #(1 << 23)", "msr sctlr_el1, {tmp}", "isb", tmp = out(reg) _);
    }
    set_pan(true);
}
fn set_pan(on: bool) {
    // MSR PAN, #imm, which needs an architecture level above the kernel's target to assemble.
    unsafe {
        if on {
            asm!(".inst 0xd500419f");
        } else {
            asm!(".inst 0xd500409f");
        }
    }
}
pub fn init_user_root(_: u64) {}
pub fn is_valid(entry: u64) -> bool {
    entry & VALID != 0
}
pub fn is_table(entry: u64) -> bool {
    entry & TABLE != 0
}
pub fn child(entry: u64) -> u64 {
    entry & ADDRESS
}
#[cfg(feature = "audit-test")]
pub fn leaf_writable(entry: u64) -> bool {
    entry & AP_READ_ONLY == 0
}
/// The trap handler passes `fault` the access it decoded.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = vm::READ;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = vm::WRITE;
pub fn user_leaf(phys: u64, flags: u64, uncached: bool) -> u64 {
    let attributes = if uncached { ATTR_DEVICE | UXN } else { SHAREABLE };
    phys | VALID
        | TABLE
        | ACCESSED
        | NOT_GLOBAL
        | PXN
        | attributes
        | if flags & vm::WRITE != 0 { AP_USER } else { AP_USER | AP_READ_ONLY }
        | if flags & vm::EXECUTE == 0 { UXN } else { 0 }
}
pub fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut u64, Error> {
    let mut p = root;
    for shift in [39, 30, 21] {
        let e = &mut table(p)[(va >> shift & 511) as usize];
        if *e & VALID == 0 {
            let next = allocate()?;
            // Another CPU's speculative walk can follow the link as soon as it's there: the table must look empty first.
            unsafe {
                asm!("dsb ishst");
            }
            *e = next | VALID | TABLE;
        }
        if *e & TABLE == 0 {
            return Err(Error::AccessDenied);
        }
        p = child(*e);
    }
    Ok(&mut table(p)[(va >> 12 & 511) as usize])
}
pub fn kernel_map(va: u64, pa: u64) -> Result<(), Error> {
    let slot = leaf_slot(KERNEL_ROOT.load(Ordering::Acquire), va, || {
        let frame = mem::try_alloc_phys_zeroed(1)?;
        if stack_address(va) {
            STACK_TABLE_BYTES.fetch_add(4096, Ordering::Release);
        }
        Ok(frame)
    })?;
    unsafe {
        assert_eq!(*slot, 0);
        *slot = pa | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NORMAL | PXN | UXN;
    }
    shootdown(0);
    Ok(())
}
pub fn kernel_unmap(va: u64) -> u64 {
    let root = KERNEL_ROOT.load(Ordering::Acquire);
    let slot = leaf_slot(root, va, || Err(Error::NotFound)).unwrap();
    let p = unsafe {
        let p = child(*slot);
        *slot = 0;
        p
    };
    shootdown(0);
    // Retain upper tables; reclaim an empty lowest-level table.
    let upper = child(table(root)[(va >> 39 & 511) as usize]);
    let middle = child(table(upper)[(va >> 30 & 511) as usize]);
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
/// The trap handler has already decoded the abort into the access it needs.
pub fn fault_access(access: u64) -> Option<u64> {
    Some(access)
}
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    if !PAN.load(Ordering::Relaxed) {
        return f();
    }
    let status: u64;
    unsafe {
        asm!("mrs {}, s3_0_c4_c2_3", out(reg) status);
    }
    set_pan(false);
    let value = f();
    set_pan(status & (1 << 22) != 0);
    value
}
/// Writes a page about to become executable through to where instruction fetch reads it, unless CTR_EL0.IDC
/// says the CPU doesn't need that.
pub fn sync_executable(phys: u64) {
    let ctr: u64;
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr);
    }
    if ctr & (1 << 28) != 0 {
        return;
    }
    let line = 4u64 << (ctr >> 16 & 15);
    let start = mem::virt(phys);
    let mut at = start;
    while at < start + 4096 {
        unsafe {
            asm!("dc cvau, {}", in(reg) at);
        }
        at += line;
    }
}
pub fn sync_icache() {
    unsafe {
        asm!("dsb ish", "ic ialluis", "dsb ish", "isb");
    }
}
pub fn serve_shootdown() {
    unsafe {
        asm!("dsb nshst", "tlbi vmalle1", "dsb nsh", "isb");
    }
}
/// TLB invalidation broadcasts to every CPU in the inner shareable domain, so it takes no interrupts.
pub fn shootdown(_: u64) {
    unsafe {
        asm!("dsb ishst", "tlbi vmalle1is", "dsb ish", "isb");
    }
}
/// New entries must be visible to other CPUs' walks, and executable ones to instruction fetch.
pub fn after_install(cpus: u64, executable: bool) {
    shootdown(cpus);
    if executable {
        sync_icache();
    }
}
/// Break-before-make: a leaf may not change to another translation while the old one can still be cached.
pub fn remap_barrier(cpus: u64) {
    shootdown(cpus);
}
pub fn fault(address: u64, access: u64) -> bool {
    crate::sched::current_process().aspace.fault(address, access)
}
