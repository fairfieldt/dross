//! Sv32 two-level page table format and kernel mappings.
//!
//! The kernel owns the top gigabyte (`0xc000_0000..0xffff_ffff`, root entries `768..1024`) of every
//! address space; user processes own the lower 3 GiB (`0x0000_0000..0xc000_0000`, entries `0..768`)
//! with no hole. Physical RAM starting at `RAM_BASE` (`0x8000_0000`) is direct-mapped at
//! `0xc000_0000` (`virt(pa) = DIRECT_MAP + pa` with `DIRECT_MAP = 0x4000_0000`) for up to 512 MiB.
//! All kernel page tables above the direct map (heap, guarded stacks, MMIO) are allocated once in
//! `init_kernel_space` so every process root shares them permanently.
pub use crate::address_space::*;
use crate::mem;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, vm};
use spin::Mutex;

const V: u32 = 1;
const R: u32 = 2;
const W: u32 = 4;
const X: u32 = 8;
const U: u32 = 16;
const A: u32 = 64;
const D: u32 = 128;

/// A table entry (32-bit Sv32 PTE), how many a 4 KiB table has, and the VA bits each level translates.
pub type Entry = u32;
pub const ENTRIES: usize = 1024;
pub const LEVEL_BITS: u32 = 10;

/// Lower 3 GiB belong to user space: 768 root entries of 4 MiB each.
pub const USER_ROOT_ENTRIES: usize = 768;
/// No kernel mapping lives in the user portion of the root table.
pub const KERNEL_ROOT_ENTRY: Option<usize> = None;
pub const ROOT_SHIFT: u32 = 22;
pub const ROOT_LEVEL: u32 = 2;
pub const FORK_SHARED: u64 = 1 << 63;
/// `sync_icache` covers instruction fetch; no per-page cleaning is needed first.
pub const SYNC_EXECUTABLE: bool = false;

/// Physical base of RAM on QEMU virt / standard RISC-V platforms, and direct-map span.
pub const RAM_BASE: u64 = 0x8000_0000;
pub const DIRECT_VA_BASE: u64 = 0xc000_0000;
pub const DIRECT_BYTES: u64 = 512 << 20;

/// Kernel heap, guarded kernel stacks, and permanent device MMIO window inside the top gigabyte.
pub const HEAP_BASE: u64 = 0xe000_0000;
pub const HEAP_END: u64 = 0xf000_0000;
pub const STACK_BASE: u64 = 0xf000_0000;
/// 1536 stack slots of 84 KiB (126 MiB), matching i586.
pub const STACK_WORDS: usize = 24;
const MMIO_BASE: u64 = 0xf800_0000;
/// Leave the top 4 MiB unmapped so no kernel range ends at 2^32.
const MMIO_END: u64 = 0xffc0_0000;
/// Kernel page tables below the root are shared by every process root and never unlinked.
pub const GUARDED_TABLE_SHIFT: u32 = 12;

pub use crate::board::device_memory_allowed;

static ROOT: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// One static L0 page table backing the first 4 MiB of `MMIO_BASE` so early console UART
/// mapping works before the frame allocator exists; carried over into `KERNEL_ROOT` verbatim.
#[repr(C, align(4096))]
struct EarlyTable([Entry; ENTRIES]);
static mut EARLY_MMIO_PT: EarlyTable = EarlyTable([0; ENTRIES]);

pub fn table(p: u64) -> &'static mut [Entry; ENTRIES] {
    unsafe { &mut *(mem::virt(p) as usize as *mut [Entry; ENTRIES]) }
}

pub fn kernel_root() -> u64 {
    ROOT.load(Ordering::Acquire)
}

/// What is loaded while no process is: the kernel's own root.
pub fn idle_user_root() -> u64 {
    kernel_root()
}

/// Whether the kernel's address space is complete, so the heap can grow.
pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// Where kernel mappings are changed: the shared supervisor entries every process root copies.
pub fn kernel_map_root() -> u64 {
    kernel_root()
}

/// Installs the bootstrap root (still carrying the temporary identity map) and hooks up the static
/// early-MMIO table at `MMIO_BASE` so early UART output works before `memory::init`.
pub fn init_early(boot_root_pa: u64) {
    let early_pt_pa = core::ptr::addr_of_mut!(EARLY_MMIO_PT) as u64 - dross_abi::layout::DIRECT_MAP;
    let slot = (MMIO_BASE >> ROOT_SHIFT) as usize;
    table(boot_root_pa)[slot] = ((early_pt_pa >> 12) as u32) << 10 | V;
    ROOT.store(boot_root_pa, Ordering::Release);
    serve_shootdown();
}

/// Builds the permanent `KERNEL_ROOT` (leaving `BOOT_ROOT` intact with its identity map for AP
/// startup):
/// - no identity map in `0..USER_ROOT_ENTRIES`;
/// - direct map of physical RAM `[RAM_BASE, limit)` at `0xc000_0000` with non-executable 4 MiB
///   superpages, except the kernel image `[text_start, rodata_end)` which uses 4 KiB W^X pages;
/// - carries over the early MMIO page table at `MMIO_BASE`;
/// - pre-allocates permanent L0 page tables for the entire heap, guarded stack and MMIO windows.
pub fn init_kernel_space(limit: u64, text_start: u64, text_end: u64, rodata_end: u64) {
    const HUGE_BYTES: u64 = 1 << ROOT_SHIFT;
    let boot_root = kernel_root();
    let root = mem::alloc_phys_zeroed(1);
    let t = table(root);

    let direct_slot = (DIRECT_VA_BASE >> ROOT_SHIFT) as usize;
    let ram_bytes = limit.saturating_sub(RAM_BASE).min(DIRECT_BYTES);
    let mapped = ram_bytes.div_ceil(HUGE_BYTES) as usize;
    for i in 0..mapped {
        let pa = RAM_BASE + i as u64 * HUGE_BYTES;
        t[direct_slot + i] = ((pa >> 12) as u32) << 10 | V | R | W | A | D;
    }

    // Split the 4 MiB superpage(s) covering the linked kernel image into 4 KiB W^X pages.
    let mut base = text_start & !(HUGE_BYTES - 1);
    while base < rodata_end {
        let pt = mem::alloc_phys_zeroed(1);
        for (index, entry) in table(pt).iter_mut().enumerate() {
            let va = base + index as u64 * 4096;
            let pa = va - dross_abi::layout::DIRECT_MAP;
            let perms = if va >= text_start && va < text_end {
                V | R | X | A | D
            } else if va >= text_end && va < rodata_end {
                V | R | A | D
            } else {
                V | R | W | A | D
            };
            *entry = ((pa >> 12) as u32) << 10 | perms;
        }
        t[(base >> ROOT_SHIFT) as usize] = ((pt >> 12) as u32) << 10 | V;
        base += HUGE_BYTES;
    }

    // Carry over the early MMIO page table (e.g. console UART) mapped before memory::init.
    let early_slot = (MMIO_BASE >> ROOT_SHIFT) as usize;
    t[early_slot] = table(boot_root)[early_slot];

    // Pre-allocate permanent L0 tables for heap, stacks and remaining MMIO slots.
    for slot in (HEAP_BASE >> ROOT_SHIFT) as usize..(MMIO_END >> ROOT_SHIFT) as usize {
        if t[slot] & V == 0 {
            let pt = mem::alloc_phys_zeroed(1);
            t[slot] = ((pt >> 12) as u32) << 10 | V;
        }
    }

    ROOT.store(root, Ordering::Release);
    READY.store(true, Ordering::Release);
    // SAFETY: `root` maps the kernel text, data, direct map, stack and early MMIO.
    unsafe { crate::arch::load_page_root(root) };
    crate::println!(
        "paging: Sv32 ready; identity map gone; direct map {} MiB; kernel text {} KiB RX, rodata {} KiB RO",
        mapped * 4,
        (text_end - text_start) >> 10,
        (rodata_end - text_end) >> 10
    );
}

pub fn init_user_root(root: u64) {
    let k = table(kernel_root());
    table(root)[USER_ROOT_ENTRIES..].copy_from_slice(&k[USER_ROOT_ENTRIES..]);
}

pub fn is_valid(entry: Entry) -> bool {
    entry & V != 0
}

pub fn is_table(entry: Entry) -> bool {
    entry & (R | W | X) == 0
}

pub fn child(entry: Entry) -> u64 {
    ((entry >> 10) as u64) << 12
}

pub fn kernel_leaf(pa: u64) -> Entry {
    ((pa >> 12) as u32) << 10 | V | R | W | A | D
}

pub fn leaf_writable(entry: Entry) -> bool {
    entry & W != 0
}

/// The same leaf, read-only.
pub fn leaf_read_only(entry: Entry) -> Entry {
    entry & !W
}

/// Drops this hart's translation of the page at `va`.
pub fn flush_page(va: u64) {
    // SAFETY: invalidates one page's translations for every address space.
    unsafe { core::arch::asm!("sfence.vma {}, zero", in(reg) va as u32) };
}

/// Fault causes as `fault` takes them, for audits: a load and a store page fault.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = 13;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = 15;

pub fn user_leaf(phys: u64, flags: u64, _uncached: bool, _display: bool) -> Entry {
    ((phys >> 12) as u32) << 10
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
) -> Result<*mut Entry, Error> {
    let e = &mut table(root)[(va >> ROOT_SHIFT) as usize & (ENTRIES - 1)];
    if *e & V == 0 {
        *e = ((allocate()? >> 12) as u32) << 10 | V;
    }
    if *e & (R | W | X) != 0 {
        return Err(Error::AccessDenied);
    }
    Ok(&mut table(child(*e))[(va >> 12) as usize & (ENTRIES - 1)])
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
    let status: u32;
    unsafe {
        core::arch::asm!("csrrs {}, sstatus, {}", out(reg) status, in(reg) 1u32 << 18);
    }
    let value = f();
    if status & (1 << 18) == 0 {
        unsafe {
            core::arch::asm!("csrc sstatus, {}", in(reg) 1u32 << 18);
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
        let r = crate::board::sbi(0x52464e43, 0, [0, u32::MAX, 0, 0, 0, 0]);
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
        let r = crate::board::sbi(0x52464e43, 1, [0, u32::MAX, 0, 0, 0, 0]);
        assert_eq!(r.0, 0, "SBI remote TLB fence");
    }
}

pub fn after_install(_cpus: u64, executable: bool) {
    serve_shootdown();
    if executable {
        sync_icache();
    }
}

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

/// Sv32 allows replacing a leaf without first invalidating the old one.
pub fn remap_barrier(_: u64) {}

pub fn fault(address: u64, cause: u64) -> bool {
    let present = crate::sched::current_process().aspace.fault(address, cause);
    if present {
        flush_page(address);
    }
    present
}

static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);
static MMIO_LOCK: Mutex<()> = Mutex::new(());

/// Permanently maps `size` bytes of device memory at `phys` into the kernel MMIO window
/// (`0xf800_0000..0xffc0_0000`) and returns the virtual address of `phys`.
pub fn map_mmio(phys: u64, size: u64) -> u64 {
    let _guard = MMIO_LOCK.lock();
    let first = phys & !4095;
    let pages = (phys + size - first).div_ceil(4096).max(1);
    let base = MMIO_NEXT.fetch_add(pages * 4096, Ordering::Relaxed);
    assert!(base + pages * 4096 <= MMIO_END, "kernel device mappings exhausted");
    for i in 0..pages {
        let slot = leaf_slot(kernel_map_root(), base + i * 4096, || mem::try_alloc_phys_zeroed(1))
            .expect("map_mmio");
        // SAFETY: fresh entry in the permanent kernel MMIO window.
        unsafe {
            *slot = kernel_leaf(first + i * 4096);
        }
    }
    after_kernel_map();
    base + (phys - first)
}
