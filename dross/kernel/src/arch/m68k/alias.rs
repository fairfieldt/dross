//! Reusable supervisor alias page tables for temporary validated user buffers.
//!
//! A 68040 supervisor root cannot dereference a user root's virtual addresses directly (SRP and URP
//! are independent). `with_user_pointer` therefore maps the validated pages of one user buffer into a
//! reserved supervisor alias window, hands the alias pointer to a short non-blocking callback, then
//! removes the alias before returning. The alias window's own page-table frames are kept between
//! calls and only their leaf entries are populated and cleared: no page-table frame is allocated,
//! zeroed or freed on the steady-state syscall path.
//!
//! Aliasing is buffer-relative: the validated buffer's first page is at `USER_ALIAS_BASE`, so every
//! call reuses the same small set of alias leaf tables independent of the user virtual address.
//! Only validated user pages are installed as leaves; the supervisor alias never points at a user
//! page table, so it shares no ownership with a process root and exposes no page outside the buffer.
//! The reserved window is serialized by a try-lock; nesting or an interrupt-context caller receives
//! `Busy` rather than disturbing the active mapping. The mapping survives until the callback returns
//! and is removed before this module returns. The supervisor translations of the buffer's alias pages
//! are invalidated with page-selective `PFLUSH` (supervisor function code) after mapping and clearing;
//! the user root's own translations are not changed, and the alias never applies to an unbuffered page.

use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;

pub const PAGE: u64 = 4096;
pub const ROOT_SHIFT: u32 = 25;
pub const USER_ALIAS_BASE: u64 = 0x8000_0000;
pub const USER_ALIAS_END: u64 = 0xc000_0000;

pub const ENTRIES: usize = 128;
const TABLE: u32 = 2;
const ADDRESS: u32 = 0xffff_f000;

/// The physical table storage this module may read and write.
pub trait Memory {
    /// A 4 KiB page-table frame as 128 32-bit entries (a leaf table uses its first 64).
    fn table(&mut self, phys: u64) -> &mut [u32; ENTRIES];
    /// A fresh zeroed page-table frame.
    fn alloc_zeroed(&mut self) -> Result<u64, Error>;
    fn free(&mut self, phys: u64);
    /// Invalidate this CPU's supervisor translation for the page at `va` (68040 `PFLUSH (An)` with
    /// DFC set to the supervisor function code). User translations are not changed by the hardware
    /// instruction; a model that over-invalidates that same page for both modes is also safe.
    fn flush_supervisor_page(&mut self, va: u64);
    /// Drop all translations for both roots (68040 `PFLUSHA`). Used only for failure rollback.
    fn flush_all(&mut self);
}

fn root_index(va: u64) -> usize {
    ((va >> 25) & 0x7f) as usize
}

fn pointer_index(va: u64) -> usize {
    ((va >> 18) & 0x7f) as usize
}

fn leaf_index(va: u64) -> usize {
    ((va >> 12) & 0x3f) as usize
}

fn is_valid(entry: u32) -> bool {
    entry & 3 != 0
}

fn is_table(entry: u32) -> bool {
    entry & TABLE != 0
}

fn child(entry: u32) -> u64 {
    u64::from(entry & ADDRESS)
}

/// Invalidate exactly the supervisor alias pages in `[alias_base, alias_base + span)`.
fn flush_alias_pages<M: Memory>(mem: &mut M, alias_base: u64, span: u64) {
    let end = alias_base + span;
    let mut va = alias_base;
    while va < end {
        debug_assert_eq!(va % PAGE, 0);
        mem.flush_supervisor_page(va);
        va += PAGE;
    }
}

/// The user leaf for `va`, validating every upper table entry exactly as the old alias walk did.
fn user_leaf<M: Memory>(mem: &mut M, user_root: u64, va: u64) -> Option<u32> {
    let root = mem.table(user_root)[root_index(va)];
    if !is_valid(root) || !is_table(root) {
        return None;
    }
    let l2 = mem.table(child(root))[pointer_index(va)];
    if !is_valid(l2) || !is_table(l2) {
        return None;
    }
    let leaf = mem.table(child(l2))[leaf_index(va)];
    is_valid(leaf).then_some(leaf)
}

fn ensure_child<M: Memory>(mem: &mut M, parent: u64, index: usize) -> Result<u64, Error> {
    let entry = mem.table(parent)[index];
    if is_valid(entry) && is_table(entry) {
        return Ok(child(entry));
    }
    if entry != 0 {
        return Err(Error::AccessDenied);
    }
    let frame = mem.alloc_zeroed()?;
    debug_assert!(frame < 1 << 32 && frame % PAGE == 0);
    let now = mem.table(parent)[index];
    if now != 0 {
        mem.free(frame);
        return Err(if is_valid(now) && is_table(now) { Error::Busy } else { Error::AccessDenied });
    }
    mem.table(parent)[index] = (frame as u32) | TABLE;
    Ok(frame)
}

fn map_inner<M: Memory>(
    mem: &mut M,
    kernel_root: u64,
    user_root: u64,
    first: u64,
    stop: u64,
    alias_base: u64,
) -> Result<(), Error> {
    let mut va = first;
    while va < stop {
        let leaf = user_leaf(mem, user_root, va).ok_or(Error::InvalidArgs)?;
        let alias = alias_base + (va - first);
        let l2 = ensure_child(mem, kernel_root, root_index(alias))?;
        let l1 = ensure_child(mem, l2, pointer_index(alias))?;
        mem.table(l1)[leaf_index(alias)] = leaf;
        va += PAGE;
    }
    Ok(())
}

/// Removes every alias table in the reserved window, flushes the ATC, then frees the frames.
/// Used only to roll back a failed mapping so no partially built cache or stale leaf survives.
pub(crate) fn reset<M: Memory>(mem: &mut M, kernel_root: u64) {
    let first = (USER_ALIAS_BASE >> ROOT_SHIFT) as usize;
    let last = (USER_ALIAS_END >> ROOT_SHIFT) as usize;
    let mut head = 0u32;
    let mut any = false;
    for idx in first..last {
        let entry = mem.table(kernel_root)[idx];
        if !is_valid(entry) || !is_table(entry) {
            continue;
        }
        mem.table(kernel_root)[idx] = 0;
        any = true;
        let l2 = child(entry);
        let mut slot = 0usize;
        while slot < ENTRIES {
            let entry = mem.table(l2)[slot];
            if is_valid(entry) && is_table(entry) {
                let l1 = child(entry);
                mem.table(l1)[0] = head;
                head = l1 as u32;
            }
            slot += 1;
        }
        mem.table(l2)[0] = head;
        head = l2 as u32;
    }
    if any {
        mem.flush_all();
        while head != 0 {
            let phys = u64::from(head);
            let next = mem.table(phys)[0];
            mem.free(phys);
            head = next;
        }
    }
}

/// Unmaps the alias leaves in `[alias_base, alias_base + span)` but keeps their reusable tables.
pub(crate) fn clear<M: Memory>(mem: &mut M, kernel_root: u64, alias_base: u64, span: u64) {
    let end = alias_base + span;
    let mut va = alias_base;
    let mut any = false;
    while va < end {
        let root = mem.table(kernel_root)[root_index(va)];
        if is_valid(root) && is_table(root) {
            let l2 = child(root);
            let pointer = mem.table(l2)[pointer_index(va)];
            if is_valid(pointer) && is_table(pointer) {
                let slot = &mut mem.table(child(pointer))[leaf_index(va)];
                if *slot != 0 {
                    *slot = 0;
                    any = true;
                }
            }
        }
        va += PAGE;
    }
    if any {
        flush_alias_pages(mem, alias_base, span);
    }
}

/// Maps the validated user pages `[first, stop)` to alias pages starting at `alias_base` and flushes.
/// Validation is a complete pass first, so an invalid user buffer does not disturb cached tables;
/// any later allocation failure rolls the whole alias cache back.
pub(crate) fn map<M: Memory>(
    mem: &mut M,
    kernel_root: u64,
    user_root: u64,
    first: u64,
    stop: u64,
    alias_base: u64,
) -> Result<(), Error> {
    if first == 0 || first % PAGE != 0 || stop <= first || stop % PAGE != 0 || alias_base % PAGE != 0 {
        return Err(Error::InvalidArgs);
    }
    let span = stop - first;
    let alias_end = alias_base.checked_add(span).ok_or(Error::InvalidArgs)?;
    if alias_base < USER_ALIAS_BASE || alias_end > USER_ALIAS_END {
        return Err(Error::NoMemory);
    }
    let mut va = first;
    while va < stop {
        if user_leaf(mem, user_root, va).is_none() {
            return Err(Error::InvalidArgs);
        }
        va += PAGE;
    }
    match map_inner(mem, kernel_root, user_root, first, stop, alias_base) {
        Ok(()) => {
            flush_alias_pages(mem, alias_base, span);
            Ok(())
        }
        Err(error) => {
            reset(mem, kernel_root);
            Err(error)
        }
    }
}

static OWNED: AtomicBool = AtomicBool::new(false);

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        OWNED.store(false, Ordering::Release);
    }
}

/// Serializes the one reserved alias window; no blocking, and reentry gets `Busy`.
fn lock() -> Option<Guard> {
    OWNED.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).ok().map(|_| Guard)
}

/// Runs `f` on a supervisor alias of the user buffer `[ptr, ptr + len)`. The caller has already
/// validated the range against `USER_TOP` and the owning address space's mappings; this module
/// validates the leaf entries again and aliases only these pages. The alias exists only for the
/// duration of `f`, and no alias leaf or ATC translation outlives this call.
pub(crate) fn with_alias<R, M: Memory>(
    mem: &mut M,
    kernel_root: u64,
    user_root: u64,
    first: u64,
    ptr: u64,
    len: u64,
    f: impl FnOnce(*mut u8) -> R,
) -> Result<R, Error> {
    if len == 0 {
        return Ok(f(ptr as *mut u8));
    }
    let end = ptr.checked_add(len).ok_or(Error::InvalidArgs)?;
    if ptr < first || first % PAGE != 0 {
        return Err(Error::InvalidArgs);
    }
    let stop = end.checked_add(PAGE - 1).map(|v| v & !(PAGE - 1)).ok_or(Error::InvalidArgs)?;
    let _guard = lock().ok_or(Error::Busy)?;
    map(mem, kernel_root, user_root, first, stop, USER_ALIAS_BASE)?;
    let alias = USER_ALIAS_BASE + (ptr - first);
    let result = f(alias as *mut u8);
    clear(mem, kernel_root, USER_ALIAS_BASE, stop - first);
    Ok(result)
}
