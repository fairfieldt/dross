//! Motorola 68040 MMU format, q800 supervisor/user roots and TLB maintenance. Mapping policy is shared
//! (`mem/address_space.rs`).
//!
//! The 68040 walk is 7:7:6:12 with one page per table: a 128-entry root table (32 MiB per entry), a 128-entry
//! pointer table (256 KiB per entry), and a 64-entry page table (4 KiB per entry). The supervisor root (SRP)
//! identity-maps low RAM and the board's MMIO, plus the guarded heap and stack windows. Each process has a
//! separate, zeroed user root (URP); kernel code keeps using SRP while user mode uses URP.
//!
//! All q800 mappings follow the GNU bring-up convention: 4 KiB pages, TTRs disabled, descriptors in the short
//! 68040 form, and cache-inhibited pages while the 68040 caches stay disabled.

pub use crate::address_space::*;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, vm};
use spin::Mutex;

use crate::mem;
use crate::board::power::{VIA2_BASE, VIA2_BYTES};

const PAGE: u64 = 4096;
/// Physical RAM the supervisor identity map reaches, from `dross_abi::layout::DIRECT_MAP`.
pub const DIRECT_BYTES: u64 = 128 << 20;
/// The supervisor root's temporary user-alias window: the validated buffer's root entries are copied to root
/// slots starting here, range-relative to the buffer's 32 MiB-aligned user window. User VAs may be anywhere below
/// `USER_TOP`; only the root entries the buffer spans are aliased.
pub const USER_ALIAS_BASE: u64 = 0x8000_0000;
pub const USER_ALIAS_END: u64 = 0xc000_0000;

/// 68040 short-format descriptor bits (M68040 User's Manual, table and page descriptors).
const RESIDENT: Entry = 1;
const TABLE: Entry = 2;
const READ_ONLY: Entry = 4;
/// Cache mode 10 (non-cacheable, serialized), matching the q800 bring-up (GNU mmu.c `CACHE_INHIBITED`).
const CACHE_INHIBITED: Entry = 0x40;
const SUPERVISOR: Entry = 0x80;
const ADDRESS: Entry = 0xffff_f000;

/// A 32-bit 68040 table entry.
pub type Entry = u32;
/// The largest table (root and pointer levels both have 128 entries; a page table has 64).
pub const ENTRIES: usize = 128;
/// Root and pointer table index width. The leaf page table uses 6 bits; see `level_entries`/`level_shift`.
pub const LEVEL_BITS: u32 = 7;
/// Root entries: the entire 4 GiB address space is the user half of a separate user root.
pub const USER_ROOT_ENTRIES: usize = ENTRIES;
/// No kernel entry is shared into a user root: SRP and URP are independent.
pub const KERNEL_ROOT_ENTRY: Option<usize> = None;
pub const ROOT_SHIFT: u32 = 25;
pub const ROOT_LEVEL: u32 = 3;
/// Internal mapping metadata; never installed as a hardware permission.
pub const FORK_SHARED: u64 = 1 << 63;
/// 68040 user pages are cache-inhibited, so instruction fetch is coherent with stores.
pub const SYNC_EXECUTABLE: bool = false;

/// Guarded kernel stack slots, 24 words of 64 slots of 84 KiB each (126 MiB), then the kernel heap below them.
/// Both windows sit above `USER_TOP` and outside the identity-mapped RAM range, in SRP only.
pub const HEAP_BASE: u64 = 0xc000_0000;
pub const HEAP_END: u64 = 0xd000_0000;
pub const STACK_BASE: u64 = HEAP_END;
pub const STACK_WORDS: usize = 24;
const STACK_SLOT: u64 = 21 * PAGE;
const STACK_END: u64 = STACK_BASE + STACK_WORDS as u64 * 64 * STACK_SLOT;
/// The permanent pointer tables for the guarded windows cover 256 KiB per entry.
pub const GUARDED_TABLE_SHIFT: u32 = 18;

const _: () = {
    assert!(HEAP_BASE >= DIRECT_BYTES && STACK_BASE >= DIRECT_BYTES);
    assert!(STACK_END <= HEAP_BASE || STACK_BASE >= HEAP_END);
    assert!(HEAP_BASE % (1 << ROOT_SHIFT) == 0);
    assert!(STACK_BASE % (1 << ROOT_SHIFT) == 0);
    assert!(USER_ALIAS_END <= HEAP_BASE);
    assert!(USER_ALIAS_BASE % (1 << ROOT_SHIFT) == 0);
    assert!(USER_ALIAS_END - USER_ALIAS_BASE >= 1 << ROOT_SHIFT);
};

/// The 68040 has no large pages: every level is a 4 KiB page table. The root and pointer tables have 7-bit
/// indices; the page table has 6 bits (64 entries).
pub const fn level_shift(level: u32) -> u32 {
    match level {
        1 => 12,
        2 => 18,
        3 => 25,
        _ => panic!("m68k page-table level"),
    }
}

pub const fn level_entries(level: u32) -> usize {
    match level {
        1 => 64,
        2 | 3 => 128,
        _ => panic!("m68k page-table level"),
    }
}

const SCC_BASE: u64 = 0x5000_c000;
const SCC_BYTES: u64 = PAGE;
const VIA_BASE: u64 = 0x5000_0000;
/// VIA1 registers through offset 0x1e00 occupy two pages.
const VIA_BYTES: u64 = 2 * PAGE;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static IDLE_ROOT: AtomicU64 = AtomicU64::new(0);
static DIRECT_END: AtomicU64 = AtomicU64::new(0);
static MMIO_LOCK: Mutex<()> = Mutex::new(());
static ALIAS_LOCK: Mutex<()> = Mutex::new(());

// Board entry.S: invalidate every 68040 ATC entry for both roots.
unsafe extern "C" {
    fn q800_flush_atc();
}

/// The supervisor root, loaded into SRP for the lifetime of the kernel.
pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Acquire)
}

/// The empty user root used while no process runs.
pub fn idle_user_root() -> u64 {
    IDLE_ROOT.load(Ordering::Acquire)
}

/// Whether the kernel root and its guarded permanent tables are ready.
pub fn ready() -> bool {
    kernel_root() != 0
}

/// Where kernel mappings are changed: the fixed supervisor root.
pub fn kernel_map_root() -> u64 {
    kernel_root()
}

/// Whether the kernel identity map reaches all of [physical, physical + len).
pub fn direct_mapped(physical: u64, len: u64) -> bool {
    physical
        .checked_add(len)
        .is_some_and(|end| physical >= PAGE && end <= DIRECT_END.load(Ordering::Acquire))
}

/// A 4 KiB 68040 table page in the kernel direct map.
pub fn table(phys: u64) -> &'static mut [Entry; ENTRIES] {
    // SAFETY: page tables are page-aligned frames in the identity direct map.
    unsafe { &mut *(mem::virt(phys) as *mut [Entry; ENTRIES]) }
}

/// Records the supervisor and idle user roots and allocates the permanent pointer tables covering the guarded
/// heap and stack windows. Call after `mem::init`; `init_kernel_space` does this for the q800 boot path.
pub fn init(kernel_root: u64, user_root: u64) {
    KERNEL_ROOT.store(kernel_root, Ordering::Release);
    IDLE_ROOT.store(user_root, Ordering::Release);
    init_guarded_tables(kernel_root);
}

/// Builds the q800 supervisor and idle-user roots, records them, and returns `(supervisor_root, idle_user_root)`.
///
/// The supervisor root identity-maps `[PAGE, min(ram_end, 128 MiB))`, with the kernel image's text and read-only
/// data protected, and identity-maps the board's SCC, VIA1 and VIA2 windows. Page 0 stays unmapped. The idle user
/// root is empty: user mappings live only in process roots and never share the supervisor's identity map.
///
/// Call after `mem::init` (it allocates page-table frames) and before enabling the 68040 MMU.
pub fn init_kernel_space(ram_end: u64, image: u64, _text_end: u64, rodata_end: u64) -> (u64, u64) {
    let root = mem::alloc_phys_zeroed(1);
    let user_root = mem::alloc_phys_zeroed(1);
    let limit = ram_end.min(DIRECT_BYTES).min(1u64 << 32) & !(PAGE - 1);
    assert!(limit >= PAGE, "q800 RAM too small for an identity map");
    map_identity(root, limit, image, rodata_end);
    map_kernel_pages(root, SCC_BASE, SCC_BYTES);
    map_kernel_pages(root, VIA_BASE, VIA_BYTES);
    map_kernel_pages(root, VIA2_BASE, VIA2_BYTES);
    init(root, user_root);
    DIRECT_END.store(limit, Ordering::Release);
    (root, user_root)
}

fn map_identity(root: u64, limit: u64, image: u64, rodata_end: u64) {
    let ro_start = image & !(PAGE - 1);
    let ro_end = rodata_end.next_multiple_of(PAGE);
    for va in (PAGE..limit).step_by(PAGE as usize) {
        let slot = leaf_slot(root, va, || Ok(mem::alloc_phys_zeroed(1))).expect("identity map");
        let mut entry = kernel_leaf(va);
        if va >= ro_start && va < ro_end {
            entry = leaf_read_only(entry);
        }
        // SAFETY: a fresh identity leaf in a root this function owns.
        unsafe {
            assert!(*slot == 0, "duplicate identity mapping");
            *slot = entry;
        }
    }
}

fn map_kernel_pages(root: u64, base: u64, size: u64) {
    let first = base & !(PAGE - 1);
    let pages = (base.checked_add(size).expect("kernel mapping range") - first).div_ceil(PAGE);
    for i in 0..pages {
        let va = first + i * PAGE;
        let slot = leaf_slot(root, va, || Ok(mem::alloc_phys_zeroed(1))).expect("kernel mapping");
        let value = kernel_leaf(va);
        // SAFETY: fixed board MMIO pages are mapped once in the supervisor root.
        unsafe {
            assert!(*slot == 0 || *slot == value, "conflicting kernel mapping");
            *slot = value;
        }
    }
}

/// Preallocates the pointer tables that `mem/guarded.rs` treats as permanent above the leaf page tables.
fn init_guarded_tables(root: u64) {
    let low = HEAP_BASE.min(STACK_BASE);
    let high = HEAP_END.max(STACK_END);
    let first = (low >> ROOT_SHIFT) as usize;
    let last = ((high - 1) >> ROOT_SHIFT) as usize;
    for index in first..=last {
        let entry = &mut table(root)[index];
        if *entry & TABLE != 0 {
            continue;
        }
        assert!(
            *entry == 0,
            "guarded window overlaps an existing kernel mapping"
        );
        let frame = mem::alloc_phys_zeroed(1);
        *entry = (frame as Entry) | TABLE;
    }
}

/// User roots are zeroed by their allocator and share no supervisor entries with SRP.
pub fn init_user_root(_root: u64) {}

pub fn is_valid(entry: Entry) -> bool {
    // Upper descriptors are resident with UDT 10/11; page descriptors with PDT 01/11.
    entry & 3 != 0
}

/// An upper-level pointer descriptor, never a leaf page descriptor.
pub fn is_table(entry: Entry) -> bool {
    entry & TABLE != 0
}

pub fn child(entry: Entry) -> u64 {
    (entry & ADDRESS) as u64
}

/// A user page: writable according to `flags`, user-accessible, and cache-inhibited as in the q800 bring-up.
/// The 68040 has no per-page execute-disable.
pub fn user_leaf(phys: u64, flags: u64, _uncached: bool, _display: bool) -> Entry {
    debug_assert!(phys < 1 << 32 && phys % PAGE == 0);
    (phys as Entry)
        | RESIDENT
        | CACHE_INHIBITED
        | if flags & vm::WRITE == 0 { READ_ONLY } else { 0 }
}

/// A kernel data page in the supervisor root.
pub fn kernel_leaf(phys: u64) -> Entry {
    debug_assert!(phys < 1 << 32 && phys % PAGE == 0);
    (phys as Entry) | RESIDENT | CACHE_INHIBITED | SUPERVISOR
}

pub fn leaf_writable(entry: Entry) -> bool {
    entry & READ_ONLY == 0
}

/// The same leaf, read-only.
pub fn leaf_read_only(entry: Entry) -> Entry {
    entry | READ_ONLY
}

/// The leaf entry for `va`, allocating missing pointer tables through `allocate`.
pub fn leaf_slot(
    root: u64,
    va: u64,
    mut allocate: impl FnMut() -> Result<u64, Error>,
) -> Result<*mut Entry, Error> {
    let mut phys = root;
    for level in (2..=ROOT_LEVEL).rev() {
        let entry = &mut table(phys)[level_index(va, level)];
        if *entry & TABLE == 0 {
            if *entry != 0 {
                return Err(Error::AccessDenied);
            }
            let frame = allocate()?;
            debug_assert!(frame < 1 << 32 && frame % PAGE == 0);
            *entry = (frame as Entry) | TABLE;
        }
        phys = child(*entry);
    }
    Ok(&mut table(phys)[level_index(va, 1)])
}

fn flush_all() {
    // SAFETY: board entry.S runs pflusha in supervisor state, discarding every ATC entry for both roots.
    unsafe { q800_flush_atc() };
}

/// Drops every translation; the 68040 has no per-page invalidation that also covers both roots.
pub fn flush_page(_va: u64) {
    flush_all();
}

/// Fault codes as `fault` takes them, for audits: a read and a write of a page not present.
#[cfg(feature = "audit-test")]
pub const FAULT_READ: u64 = vm::READ;
#[cfg(feature = "audit-test")]
pub const FAULT_WRITE: u64 = vm::WRITE;

/// The trap handler decodes the 68040 fault frame into one of `vm::READ`, `vm::WRITE` or `vm::EXECUTE`.
pub fn fault_access(access: u64) -> Option<u64> {
    matches!(access, vm::READ | vm::WRITE | vm::EXECUTE).then_some(access)
}

/// Runs `f` with user memory accessible. `with_user_pointer` supplies the supervisor alias for separate roots.
pub fn with_sum<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Reads a resident leaf from a user root without allocating.
fn aliased_leaf(user_root: u64, va: u64) -> Option<Entry> {
    let mut phys = user_root;
    for level in (2..=ROOT_LEVEL).rev() {
        let entry = table(phys)[level_index(va, level)];
        if !is_valid(entry) || !is_table(entry) {
            return None;
        }
        phys = child(entry);
    }
    let leaf = table(phys)[level_index(va, 1)];
    is_valid(leaf).then_some(leaf)
}

/// Frees every alias table under the given supervisor-root slots, after clearing the slots and flushing the ATC.
/// The alias window is reserved and calls are serialized, so no other mappings live there.
fn clear_alias_roots(first_root: usize, root_count: usize) {
    let root = kernel_root();
    if root == 0 || root_count == 0 {
        return;
    }
    let mut head = 0u64;
    let mut any = false;
    for index in first_root..first_root + root_count {
        let entry = table(root)[index];
        if entry & TABLE == 0 {
            continue;
        }
        table(root)[index] = 0;
        any = true;
        let l2 = child(entry);
        for slot in 0..level_entries(2) {
            let leaf_table = table(l2)[slot];
            if leaf_table & TABLE == 0 {
                continue;
            }
            let l1 = child(leaf_table);
            // SAFETY: the alias root entry is gone; this dead table page will be chained until after the flush.
            unsafe { (mem::virt(l1) as *mut u32).write(head as u32) };
            head = l1;
        }
        // SAFETY: as above, the page table has been read; its first word chains it for release after the flush.
        unsafe { (mem::virt(l2) as *mut u32).write(head as u32) };
        head = l2;
    }
    if !any {
        return;
    }
    flush_all();
    while head != 0 {
        let frame = head;
        // SAFETY: every frame on the chain is a page table allocated by `with_user_pointer`.
        head = unsafe { (mem::virt(frame) as *const u32).read() } as u64;
        mem::free_phys(frame, 1);
    }
}

/// Separate-root implementation of `AddressSpace::with_user`: map the validated buffer's user pages into the
/// supervisor root's reserved alias root slots, run the callback through the alias, then unmap and free the
/// temporary alias tables. The caller holds the address-space mapping lock.
pub fn with_user_pointer<R>(
    user_root: u64,
    ptr: u64,
    len: u64,
    f: impl FnOnce(*mut u8) -> R,
) -> Result<R, Error> {
    if len == 0 {
        return Ok(with_sum(|| f(ptr as *mut u8)));
    }
    let end = ptr
        .checked_add(len)
        .filter(|&end| end <= dross_abi::USER_TOP)
        .ok_or(Error::InvalidArgs)?;
    let _guard = ALIAS_LOCK.try_lock().ok_or(Error::Busy)?;
    let window = ptr & !((1u64 << ROOT_SHIFT) - 1);
    let first = ptr & !(PAGE - 1);
    let stop = end.next_multiple_of(PAGE);
    let root_count = ((stop - 1 - window) >> ROOT_SHIFT) as usize + 1;
    let first_alias_root = (USER_ALIAS_BASE >> ROOT_SHIFT) as usize;
    if first_alias_root + root_count > (USER_ALIAS_END >> ROOT_SHIFT) as usize {
        return Err(Error::NoMemory);
    }
    // Refuse to clobber anything already in the alias slots (nesting is also excluded by ALIAS_LOCK).
    for index in first_alias_root..first_alias_root + root_count {
        if table(kernel_map_root())[index] != 0 {
            return Err(Error::Busy);
        }
    }
    let result = (|| -> Result<R, Error> {
        let mut va = first;
        while va < stop {
            let leaf = aliased_leaf(user_root, va).ok_or(Error::InvalidArgs)?;
            let alias = USER_ALIAS_BASE + (va - window);
            let slot = leaf_slot(kernel_map_root(), alias, || mem::try_alloc_phys_zeroed(1))?;
            // SAFETY: a fresh leaf in the reserved alias window, mapping the user's resident page.
            unsafe {
                if *slot != 0 {
                    return Err(Error::Busy);
                }
                *slot = leaf;
            }
            va += PAGE;
        }
        flush_all();
        let alias_ptr = USER_ALIAS_BASE + (ptr - window);
        Ok(with_sum(|| f(alias_ptr as *mut u8)))
    })();
    clear_alias_roots(first_alias_root, root_count);
    result
}

/// 68040 leaves are cache-inhibited, so no data cache cleaning is needed before execution.
pub fn sync_executable(_phys: u64) {}

pub fn sync_icache() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// Maps `size` bytes of kernel-owned device memory at `phys` identity in the supervisor root and returns its
/// virtual address. The 68040 has one CPU here, so mappings are flushed immediately.
pub fn map_mmio(phys: u64, size: u64) -> u64 {
    if size == 0 {
        return phys;
    }
    assert!(
        phys.checked_add(size).is_some_and(|end| end <= 1 << 32),
        "MMIO outside the 32-bit address space"
    );
    let _guard = MMIO_LOCK.lock();
    let first = phys & !(PAGE - 1);
    let pages = (phys + size - first).div_ceil(PAGE);
    for i in 0..pages {
        let page = first + i * PAGE;
        let slot =
            leaf_slot(kernel_map_root(), page, || mem::try_alloc_phys_zeroed(1)).expect("map_mmio");
        let value = kernel_leaf(page);
        // SAFETY: only this lock changes the supervisor's device mappings; duplicate mappings must agree.
        unsafe {
            assert!(*slot == 0 || *slot == value, "conflicting MMIO mapping");
            *slot = value;
        }
    }
    flush_all();
    phys
}

/// Only the board's delegated device windows are available to users (`Memory::device`): the SCC/ESP
/// pages and the Apple Sound Chip's two pages (platform/q800/audio.rs owns that policy).
pub use crate::board::device_memory_allowed;

/// New entries are flushed because a 68040 may have walked them before the write.
pub fn after_install(_cpus: u64, _executable: bool) {
    flush_all();
}

pub fn after_kernel_map() {
    flush_all();
}

/// Break-before-make: a leaf may not change translation while a stale ATC entry can still be used.
pub fn remap_barrier(_cpus: u64) {
    flush_all();
}

/// There is no other CPU to ask.
pub fn shootdown(_mask: u64) {
    flush_all();
}

pub fn serve_shootdown() {}

pub fn fault(address: u64, access: u64) -> bool {
    let present = crate::sched::current_process()
        .aspace
        .fault(address, access);
    if present {
        flush_all();
    }
    present
}

fn readable_leaf(root: u64, va: u64) -> Option<Entry> {
    let mut phys = root;
    for level in (2..=ROOT_LEVEL).rev() {
        let entry = table(phys)[level_index(va, level)];
        if !is_valid(entry) || !is_table(entry) {
            return None;
        }
        phys = child(entry);
    }
    let leaf = table(phys)[level_index(va, 1)];
    (is_valid(leaf) && leaf & SUPERVISOR == 0).then_some(leaf)
}

/// Whether user mode can read all of [va, va + len) as the current URP's tables stand. `len` is at most a page.
pub fn user_readable(va: u64, len: u64) -> bool {
    user_readable_in(crate::arch::page_root(), va, len)
}

/// `user_readable` against an explicit user root.
pub fn user_readable_in(root: u64, va: u64, len: u64) -> bool {
    if len == 0 {
        return va < dross_abi::USER_TOP;
    }
    let Some(last) = va
        .checked_add(len - 1)
        .filter(|&last| last < dross_abi::USER_TOP)
    else {
        return false;
    };
    let readable = |v| readable_leaf(root, v).is_some();
    readable(va) && (va >> 12 == last >> 12 || readable(last))
}

/// The architecture's page-walk geometry is nonuniform; these assertions evaluate at compile time.
const _: () = {
    assert!(level_shift(1) == 12 && level_shift(2) == 18 && level_shift(2 + 1) == ROOT_SHIFT);
    assert!(level_entries(1) == 64 && level_entries(2) == 128 && level_entries(ROOT_LEVEL) == 128);
    assert!(table_span_shift(1) == 18);
    assert!(level_for_shift(GUARDED_TABLE_SHIFT) == 2);
};
