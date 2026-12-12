//! 32-bit x86 two-level tables (no PAE: a Crusoe has none), caching bits and TLB maintenance. Mapping policy is
//! shared (`mem/address_space.rs`).
//!
//! The kernel has the top gigabyte of every address space: the directory's last 256 entries, which every process's
//! directory copies from the kernel's own. They never change once `init_kernel_space` has run: the direct map's
//! are 4 MiB pages, and each of the others has its page table for good, so a later kernel mapping is an entry in a
//! table every directory already points to.
//!
//! No page here is ever non-executable: these tables have no such bit. And no entry is global, so loading CR3
//! always empties the TLB, with or without the CPU's support for global pages.
//!
//! The direct map's entry for the kernel image itself is a page table, not a 4 MiB page: text and read-only data
//! are mapped read-only there (`init_kernel_space`), and CR0.WP makes that hold for the kernel.

pub use crate::address_space::*;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::{Error, vm};
use spin::Mutex;

use crate::mem::{self, virt};

/// A table entry, and how many a table has: 4 KiB of 32-bit words at both levels.
pub type Entry = u32;
pub const ENTRIES: usize = 1024;
/// Address bits each level translates.
pub const LEVEL_BITS: u32 = 10;

const PRESENT: Entry = 1;
const WRITABLE: Entry = 2;
const USER: Entry = 4;
const WRITE_THROUGH: Entry = 8;
const NO_CACHE: Entry = 16;
const HUGE: Entry = 128;
const ADDRESS: Entry = 0xffff_f000;

/// The user three quarters: 768 directory entries of 4 MiB each.
pub const USER_ROOT_ENTRIES: usize = 768;
/// No kernel mapping among the user's root entries here (RV64 has one).
pub const KERNEL_ROOT_ENTRY: Option<usize> = None;
pub const ROOT_SHIFT: u32 = 22;
pub const ROOT_LEVEL: u32 = 2;
/// Internal mapping metadata; never installed as a hardware permission.
pub const FORK_SHARED: u64 = 1 << 63;
/// Instruction fetch is coherent with stores: no page needs cleaning before it runs.
pub const SYNC_EXECUTABLE: bool = false;

/// Physical memory the direct map reaches, from `dross_abi::layout::DIRECT_MAP`: RAM above it is left unused.
pub const DIRECT_BYTES: u64 = 512 << 20;
/// The kernel heap, then guarded kernel stacks, for `mem/guarded.rs`, then device memory the kernel maps for itself.
pub const HEAP_BASE: u64 = 0xe000_0000;
pub const HEAP_END: u64 = 0xf000_0000;
pub const STACK_BASE: u64 = 0xf000_0000;
/// 1536 stack slots of 84 KiB: 126 MiB.
pub const STACK_WORDS: usize = 24;
const MMIO_BASE: u64 = 0xf800_0000;
/// The last 4 MiB stay unmapped, so that no range here ends at the top of the address space.
const MMIO_END: u64 = 0xffc0_0000;
/// Nothing below the directory is unlinked: its kernel entries are every process's (`mem/guarded.rs`).
pub const GUARDED_TABLE_SHIFT: u32 = 12;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);
/// Where the direct map ends, once `init_kernel_space` has cut it to the memory there is.
static DIRECT_END: AtomicU64 = AtomicU64::new(DIRECT_BYTES);

/// Whether the direct map reaches all of [physical, physical + len).
pub fn direct_mapped(physical: u64, len: u64) -> bool {
    physical.checked_add(len).is_some_and(|end| end <= DIRECT_END.load(Ordering::Relaxed))
}

/// The kernel's own directory, which every process's copies the kernel quarter of. The boot code's, from the start.
pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

/// What is loaded while no process is: the kernel's own directory.
pub fn idle_user_root() -> u64 {
    kernel_root()
}

/// Whether the kernel's address space is complete, so the heap can grow.
pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// The directory to change kernel mappings through: the kernel's own. Every other one has the same kernel entries.
pub fn kernel_map_root() -> u64 {
    kernel_root()
}

pub fn table(phys: u64) -> &'static mut [Entry; ENTRIES] {
    // SAFETY: page tables are frames in the direct map.
    unsafe { &mut *(virt(phys) as *mut [Entry; ENTRIES]) }
}

/// Records the directory the boot code built and runs on (`platform/pc`), before anything maps through it.
pub fn init(root: u64) {
    KERNEL_ROOT.store(root, Ordering::Relaxed);
}

/// Makes the boot code's directory the kernel's for good:
/// - the identity map goes;
/// - the direct map ends where the memory read through it does (`limit`), so a stray address past it faults
///   instead of reaching a device;
/// - the kernel's text and read-only data, [`image`, `rodata_end`), become read-only, through page tables in place
///   of the 4 MiB pages there;
/// - every entry above the direct map gets its page table, so that the entries processes copy never change again.
pub fn init_kernel_space(limit: u64, image: u64, text_end: u64, rodata_end: u64) {
    const HUGE_BYTES: u64 = 1 << ROOT_SHIFT;
    let root = kernel_root();
    let t = table(root);
    t[..USER_ROOT_ENTRIES].fill(0);
    let direct = (dross_abi::layout::DIRECT_MAP >> ROOT_SHIFT) as usize;
    let mapped = limit.div_ceil(HUGE_BYTES) as usize;
    t[direct + mapped..(HEAP_BASE >> ROOT_SHIFT) as usize].fill(0);
    DIRECT_END.store(mapped as u64 * HUGE_BYTES, Ordering::Relaxed);
    let mut base = image & !(HUGE_BYTES - 1);
    while base < rodata_end {
        let pages = mem::alloc_phys_zeroed(1);
        for (index, entry) in table(pages).iter_mut().enumerate() {
            let va = base + index as u64 * 4096;
            let read_only = (image..rodata_end).contains(&va);
            *entry = (va - dross_abi::layout::DIRECT_MAP) as Entry | PRESENT | if read_only { 0 } else { WRITABLE };
        }
        t[(base >> ROOT_SHIFT) as usize] = pages as Entry | PRESENT | WRITABLE;
        base += HUGE_BYTES;
    }
    for slot in (HEAP_BASE >> ROOT_SHIFT) as usize..ENTRIES {
        if t[slot] & PRESENT == 0 {
            t[slot] = mem::alloc_phys_zeroed(1) as Entry | PRESENT | WRITABLE;
        }
    }
    READY.store(true, Ordering::Release);
    flush_all();
    crate::println!(
        "paging: identity map gone; direct map {} MiB; kernel text {} KiB and read-only data {} KiB write-protected",
        mapped * 4,
        (text_end - image) >> 10,
        (rodata_end - text_end) >> 10
    );
}

pub fn init_user_root(root: u64) {
    let k = table(kernel_root());
    table(root)[USER_ROOT_ENTRIES..].copy_from_slice(&k[USER_ROOT_ENTRIES..]);
}
pub fn is_valid(entry: Entry) -> bool {
    entry & PRESENT != 0
}
/// In the directory: a page table rather than a 4 MiB page.
pub fn is_table(entry: Entry) -> bool {
    entry & HUGE == 0
}
pub fn child(entry: Entry) -> u64 {
    (entry & ADDRESS) as u64
}
/// A user page. Any access makes it readable and executable: there is nothing less. Uncached memory (device
/// registers) gets PCD|PWT, which is uncached with or without a page attribute table.
pub fn user_leaf(phys: u64, flags: u64, uncached: bool, _display: bool) -> Entry {
    debug_assert!(phys < 1 << 32);
    phys as Entry
        | PRESENT
        | USER
        | if flags & vm::WRITE != 0 { WRITABLE } else { 0 }
        | if uncached { NO_CACHE | WRITE_THROUGH } else { 0 }
}
/// A kernel data page.
pub fn kernel_leaf(phys: u64) -> Entry {
    debug_assert!(phys < 1 << 32);
    phys as Entry | PRESENT | WRITABLE
}
pub fn leaf_writable(entry: Entry) -> bool {
    entry & WRITABLE != 0
}
/// The same leaf, read-only.
pub fn leaf_read_only(entry: Entry) -> Entry {
    entry & !WRITABLE
}
/// Drops the CPU's translation of the page at `va`.
pub fn flush_page(va: u64) {
    // SAFETY: INVLPG, which every CPU since the 486 has.
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) va as u32, options(nostack, preserves_flags)) };
}
fn flush_all() {
    // SAFETY: reloading CR3 with itself drops every translation: none is global.
    unsafe { core::arch::asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack, preserves_flags)) };
}
/// Fault codes as `fault` takes them, for audits: a read and a write of a page not present.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = 0;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = 2;

/// The page table entry for `va`, making a missing table with `allocate`. Tables in the user part are
/// user-accessible (the leaf decides); the kernel's aren't.
pub fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut Entry, Error> {
    let parent = PRESENT | WRITABLE | if va < dross_abi::USER_TOP { USER } else { 0 };
    let e = &mut table(root)[(va >> ROOT_SHIFT) as usize & (ENTRIES - 1)];
    if *e & PRESENT == 0 {
        *e = allocate()? as Entry | parent;
    } else if *e & HUGE != 0 {
        return Err(Error::AccessDenied);
    }
    Ok(&mut table(child(*e))[(va >> 12) as usize & (ENTRIES - 1)])
}

/// Whether user mode can read all of [va, va + len) as the loaded tables stand, for a system call's argument block
/// (`interrupts.rs`); `len` is at most a page.
pub fn user_readable(va: u64, len: u64) -> bool {
    let Some(last) = va.checked_add(len - 1).filter(|&last| last < dross_abi::USER_TOP) else {
        return false;
    };
    let readable = |va: u64| {
        let directory = table(crate::arch::page_root())[(va >> ROOT_SHIFT) as usize & (ENTRIES - 1)];
        const NEEDED: Entry = PRESENT | USER;
        directory & NEEDED == NEEDED
            && directory & HUGE == 0
            && table(child(directory))[(va >> 12) as usize & (ENTRIES - 1)] & NEEDED == NEEDED
    };
    readable(va) && (va >> 12 == last >> 12 || readable(last))
}

/// A user-mode page fault's error code: the access a page not present was wanted for. A fault on a present page
/// is a protection violation, which no mapping change fixes. The CPU doesn't say whether a page not present was
/// read or run, so either right on the mapping answers it.
pub fn fault_access(error: u64) -> Option<u64> {
    // A write to a present page may be one shared copy-on-write; other faults on present pages are the program's.
    if error & 1 != 0 && error & 2 == 0 {
        return None;
    }
    Some(if error & 2 != 0 { vm::WRITE } else { vm::READ | vm::EXECUTE })
}

/// x86 caches no translation for an entry that isn't present: new user entries need no invalidation.
pub fn after_install(_cpus: u64, _executable: bool) {}
/// The same holds for new kernel entries.
pub fn after_kernel_map() {}
/// A present leaf may change to another translation directly; the caller's shootdown follows.
pub fn remap_barrier(_: u64) {}

/// Device memory outside RAM is the platform's to hand out (MEM_PHYSICAL checks the resource), where these tables
/// can name it and the platform knows of no RAM.
pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    crate::board::device_memory_allowed(pa, len)
}

/// Nothing keeps the kernel from user pages here (no SMAP).
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// x86 instruction fetch snoops stores.
pub fn sync_executable(_phys: u64) {}
/// x86 instruction and data caches are coherent; order preceding stores before return.
pub fn sync_icache() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);
static MMIO_LOCK: Mutex<()> = Mutex::new(());
/// Maps `size` bytes of device memory at `phys` uncached and returns the virtual address of `phys`. Mappings are
/// permanent.
pub fn map_mmio(phys: u64, size: u64) -> u64 {
    let _guard = MMIO_LOCK.lock();
    let first = phys & !4095;
    let pages = (phys + size - first).div_ceil(4096);
    let base = MMIO_NEXT.fetch_add(pages * 4096, Ordering::Relaxed);
    assert!(base + pages * 4096 <= MMIO_END, "kernel device mappings exhausted");
    for i in 0..pages {
        let slot = leaf_slot(kernel_map_root(), base + i * 4096, || mem::try_alloc_phys_zeroed(1)).expect("map_mmio");
        // SAFETY: a fresh entry in the device window, to device memory.
        unsafe { *slot = (first + i * 4096) as Entry | PRESENT | WRITABLE | NO_CACHE | WRITE_THROUGH };
    }
    base + (phys - first)
}

/// Drops every translation: there is no other CPU to ask.
pub fn shootdown(_mask: u64) {
    flush_all();
}

pub fn serve_shootdown() {}
