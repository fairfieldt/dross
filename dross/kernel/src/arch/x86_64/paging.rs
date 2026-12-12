//! x86-64 four-level table format, caching bits and TLB maintenance. Mapping policy is shared
//! (`mem/address_space.rs`). Every process's PML4 shares the kernel half (slots 256-511) with the kernel's own
//! table; those slots all point at PDPTs allocated at boot, so later kernel mappings show up everywhere.

pub use crate::address_space::*;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, vm};
use spin::Mutex;

use crate::mem::{self, virt};
use crate::{apic, cpu, interrupts};

const PRESENT: u64 = 1;
const WRITABLE: u64 = 2;
const USER: u64 = 4;
const WRITE_THROUGH: u64 = 8;
const NO_CACHE: u64 = 16;
const HUGE: u64 = 128;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// The user half: 256 PML4 entries of 512 GiB each.
pub const USER_ROOT_ENTRIES: usize = 256;
/// No kernel mapping among the user's root entries here (RV64 has one).
pub const KERNEL_ROOT_ENTRY: Option<usize> = None;
pub const ROOT_SHIFT: u32 = 39;
pub const ROOT_LEVEL: u32 = 4;
/// A table entry, how many a table has, and the address bits each level translates.
pub type Entry = u64;
pub const ENTRIES: usize = 512;
pub const LEVEL_BITS: u32 = 9;
/// Internal mapping metadata; never installed as a hardware permission.
pub const FORK_SHARED: u64 = 1 << 63;
/// Instruction fetch is coherent with stores: no page needs cleaning before it runs.
pub const SYNC_EXECUTABLE: bool = false;

/// Guarded kernel stacks (PML4 slot 416) and the kernel heap (slots 400..415), for `mem/guarded.rs`. Each slot's
/// PDPT is shared by every address space and never freed; what is below it comes and goes.
pub const STACK_BASE: u64 = 0xffff_d000_0000_0000;
/// 65536 stack slots of 84 KiB: 5.25 GiB of the slot's 512.
pub const STACK_WORDS: usize = 1024;
pub const HEAP_BASE: u64 = 0xffff_c800_0000_0000;
pub const HEAP_END: u64 = HEAP_BASE + (16 << 39);
/// Entries of the PDPTs are what `mem/guarded.rs` may unlink once empty.
pub const GUARDED_TABLE_SHIFT: u32 = 30;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

/// The kernel's own root, which every process's shares the kernel half of (0 before `init_kernel_space`).
pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

/// What is loaded while no process is: the kernel's own root.
pub fn idle_user_root() -> u64 {
    kernel_root()
}

/// Whether the kernel's address space is complete, so the heap can grow.
pub fn ready() -> bool {
    kernel_root() != 0
}

/// The root to change kernel mappings through: any loaded one, since they share the kernel half. Before
/// `init_kernel_space` this is the loader's, which becomes the kernel's.
pub fn kernel_map_root() -> u64 {
    x86_64::registers::control::Cr3::read().0.start_address().as_u64()
}

pub fn table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: page tables are frames in the direct map.
    unsafe { &mut *(virt(phys) as *mut [u64; 512]) }
}

/// After the APs are up: drop the identity map and give every kernel-half slot a PDPT.
pub fn init_kernel_space() {
    let pml4 = kernel_map_root();
    let t = table(pml4);
    t[..256].fill(0);
    for slot in 256..512 {
        if t[slot] & PRESENT == 0 {
            t[slot] = mem::alloc_phys_zeroed(1) | PRESENT | WRITABLE;
        }
    }
    KERNEL_ROOT.store(pml4, Ordering::Relaxed);
    x86_64::instructions::tlb::flush_all();
    crate::println!(
        "paging: identity map gone, kernel half shared from {:#x}",
        pml4
    );
}

pub fn init_user_root(root: u64) {
    let k = table(kernel_root());
    table(root)[USER_ROOT_ENTRIES..].copy_from_slice(&k[USER_ROOT_ENTRIES..]);
}
pub fn is_valid(entry: u64) -> bool {
    entry & PRESENT != 0
}
/// Above the last level: a next-level table rather than a large page.
pub fn is_table(entry: u64) -> bool {
    entry & HUGE == 0
}
pub fn child(entry: u64) -> u64 {
    entry & ADDRESS
}
/// A user page. Uncached memory (device registers) gets PCD|PWT, which with the firmware's PAT is UC.
pub fn user_leaf(phys: u64, flags: u64, uncached: bool, _display: bool) -> u64 {
    phys | PRESENT
        | USER
        | if flags & vm::WRITE != 0 { WRITABLE } else { 0 }
        | if flags & vm::EXECUTE == 0 { NO_EXECUTE } else { 0 }
        | if uncached { NO_CACHE | WRITE_THROUGH } else { 0 }
}
/// A kernel data page: writable, never executable.
pub fn kernel_leaf(phys: u64) -> u64 {
    phys | PRESENT | WRITABLE | NO_EXECUTE
}
pub fn leaf_writable(entry: u64) -> bool {
    entry & WRITABLE != 0
}
/// The same leaf, read-only.
pub fn leaf_read_only(entry: u64) -> u64 {
    entry & !WRITABLE
}
/// Drops this CPU's translation of the page at `va`.
pub fn flush_page(va: u64) {
    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
}
/// Fault codes as `fault` takes them, for audits: a read and a write of a page not present.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = 0;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = 2;

/// The last-level entry for `va`, making missing tables with `allocate`. Tables in the user half are user-accessible
/// (the leaf decides); the kernel half's aren't.
pub fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut u64, Error> {
    let parent = PRESENT | WRITABLE | if va < dross_abi::USER_TOP { USER } else { 0 };
    let mut p = root;
    for shift in [39, 30, 21] {
        let e = &mut table(p)[(va >> shift & 511) as usize];
        if *e & PRESENT == 0 {
            *e = allocate()? | parent;
        } else if *e & HUGE != 0 {
            return Err(Error::AccessDenied);
        }
        p = child(*e);
    }
    Ok(&mut table(p)[(va >> 12 & 511) as usize])
}

/// A user-mode page fault's error code: the access a page not present was wanted for. A fault on a present page
/// is a protection violation, which no mapping change fixes.
pub fn fault_access(error: u64) -> Option<u64> {
    // A write to a present page may be one shared copy-on-write; other faults on present pages are the program's.
    if error & 1 != 0 && error & 2 == 0 {
        return None;
    }
    Some(if error & 2 != 0 {
        vm::WRITE
    } else if error & 16 != 0 {
        vm::EXECUTE
    } else {
        vm::READ
    })
}

/// x86 caches no translation for an entry that isn't present: new user entries need no invalidation.
pub fn after_install(_cpus: u64, _executable: bool) {}
/// The same holds for new kernel entries.
pub fn after_kernel_map() {}
/// A present leaf may change to another translation directly; the caller's shootdown follows.
pub fn remap_barrier(_: u64) {}

/// Device memory outside RAM is the platform's to hand out (MEM_PHYSICAL checks the resource).
pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    !mem::overlaps_ram(pa, len)
}

/// Runs `f` with user pages accessible to the kernel: SMAP faults on any other kernel access to them. Interrupt
/// entry clears AC and IRET restores it, so an exception here returns into `f` still able to.
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    if !cpu::smap() {
        return f();
    }
    // SAFETY: sets RFLAGS.AC; a compiler barrier, so no user access moves out of the window.
    unsafe { core::arch::asm!("stac", options(nostack)) };
    let value = f();
    // SAFETY: as above, clearing it.
    unsafe { core::arch::asm!("clac", options(nostack)) };
    value
}

/// x86 instruction fetch snoops stores.
pub fn sync_executable(_phys: u64) {}
/// x86 instruction and data caches are coherent; order preceding stores before return.
pub fn sync_icache() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

const MMIO_BASE: u64 = 0xffff_c000_0000_0000;
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);
static MMIO_LOCK: Mutex<()> = Mutex::new(());
/// Maps `size` bytes of device memory at `phys` uncached (PCD|PWT, no execute) and returns the virtual address
/// of `phys`. Mappings are permanent.
pub fn map_mmio(phys: u64, size: u64) -> u64 {
    let _guard = MMIO_LOCK.lock();
    let first = phys & !4095;
    let pages = (phys + size - first).div_ceil(4096);
    let base = MMIO_NEXT.fetch_add(pages * 4096, Ordering::Relaxed);
    for i in 0..pages {
        let slot = leaf_slot(kernel_map_root(), base + i * 4096, || mem::try_alloc_phys_zeroed(1))
            .expect("map_mmio");
        // SAFETY: a fresh entry in the MMIO window, to device memory.
        unsafe { *slot = (first + i * 4096) | PRESENT | WRITABLE | NO_CACHE | WRITE_THROUGH | NO_EXECUTE };
    }
    base + (phys - first)
}

/// Flushes the TLBs of the CPUs in `mask` (other than this one) and waits until they have. While waiting,
/// serves requests aimed at this CPU, so two CPUs shooting at each other don't deadlock.
static SHOOTDOWN_LOCK: Mutex<()> = Mutex::new(());
pub fn shootdown(mask: u64) {
    // A space only this CPU has loaded: nothing to wait for, so no waiting behind a shootdown of a busy CPU either.
    if mask & !(1 << cpu::this().index) == 0 {
        x86_64::instructions::tlb::flush_all();
        return;
    }
    let _serial = loop {
        if let Some(guard) = SHOOTDOWN_LOCK.try_lock() {
            break guard;
        }
        serve_shootdown();
        core::hint::spin_loop();
    };
    // Leaf invalidations performed while unlinking mappings precede pruning
    // their empty parent tables. Flush the local paging-structure caches too,
    // before those table frames can be reused for unrelated data or mappings.
    x86_64::instructions::tlb::flush_all();
    let me = cpu::this().index;
    let mut sent = 0u64;
    for i in 0..cpu::MAX_CPUS {
        if mask & 1 << i == 0 || i as u32 == me {
            continue;
        }
        if let Some(pc) = cpu::get(i) {
            pc.sched.flush_pending.store(true, Ordering::Release);
            apic::send_ipi(pc.hw_id, interrupts::SHOOTDOWN as u64);
            sent |= 1 << i;
        }
    }
    for i in 0..cpu::MAX_CPUS {
        if sent & 1 << i == 0 {
            continue;
        }
        let pc = cpu::get(i).unwrap();
        while pc.sched.flush_pending.load(Ordering::Acquire) {
            serve_shootdown();
            core::hint::spin_loop();
        }
    }
}

pub fn serve_shootdown() {
    let pc = cpu::this();
    if pc.sched.flush_pending.load(Ordering::Acquire) {
        x86_64::instructions::tlb::flush_all();
        pc.sched.flush_pending.store(false, Ordering::Release);
    }
}
