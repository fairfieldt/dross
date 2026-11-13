//! The log's last lines kept across a reset, in the RAM the board's tree sets aside for Linux's ramoops (the OnePlus
//! phones' `ramoops@ac300000`, 4 MiB). A boot that ends in failure (a panic, or a failed exit, both of which hold the
//! result on the screen and then reset) writes them there; the next boot prints them and clears them. A warm reset
//! keeps RAM, so a failure that happens before the USB console is up can still be read from the boot after it.
use super::mem;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const MAGIC: u64 = u64::from_le_bytes(*b"DROSSLOG");
const HEADER: usize = 16;
/// The text kept: the end of the log, a few hundred lines.
const KEPT: usize = 64 << 10;
const BYTES: u64 = (HEADER + KEPT) as u64;
/// Where the region is mapped when it is not RAM the direct map has: Normal non-cacheable, past the framebuffer and
/// dma_noncached's window.
const VA: u64 = 0xffff_fff1_8000_0000;
/// The region's kernel address, 0 when the tree has none.
static ADDRESS: AtomicU64 = AtomicU64::new(0);
/// The region's physical address.
static PHYSICAL: AtomicU64 = AtomicU64::new(0);
/// Through the cacheable direct map: written back to RAM before a reset.
static CACHED: AtomicBool = AtomicBool::new(false);

/// Takes the tree's ramoops region (reserved without no-map, so never allocated): through the direct map if it is
/// RAM there, otherwise mapped here with `map(va, pa, bytes)` as Normal non-cacheable.
pub(super) fn admit(fdt: &fdt::Fdt<'_>, board: &super::board::Board, map: impl FnOnce(u64, u64, u64) -> bool) {
    let Some(reserved) = fdt.find_node("/reserved-memory") else { return };
    let Some(base) = reserved
        .children()
        .filter(|n| n.compatible().is_some_and(|c| c.all().any(|c| c == "ramoops")) && n.property("no-map").is_none())
        .find_map(|n| n.reg().and_then(|mut r| r.next()))
        .map(|r| (r.starting_address as u64, r.size.unwrap_or(0) as u64))
        .filter(|&(base, size)| base % 4096 == 0 && size >= BYTES)
        .map(|(base, _)| base)
    else {
        return;
    };
    let end = base + BYTES.next_multiple_of(4096);
    let direct = board.ram().iter().any(|&(start, stop)| start <= base && end <= stop)
        && !board.holes().iter().any(|&(start, stop)| start < end && base < stop);
    PHYSICAL.store(base, Ordering::Relaxed);
    if direct {
        CACHED.store(true, Ordering::Relaxed);
        ADDRESS.store(mem::virt(base), Ordering::Relaxed);
    } else if map(VA, base, end - base) {
        ADDRESS.store(VA, Ordering::Relaxed);
    }
}

fn clean(start: u64, bytes: u64) {
    if !CACHED.load(Ordering::Relaxed) {
        unsafe { asm!("dsb sy") };
        return;
    }
    let ctr: u64;
    unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let line = 4u64 << ((ctr >> 16) & 15);
    let mut at = start & !(line - 1);
    unsafe { asm!("dsb sy") };
    while at < start + bytes {
        unsafe { asm!("dc civac, {}", in(reg) at) };
        at += line;
    }
    unsafe { asm!("dsb sy") };
}

/// Prints what a failed boot before this one kept, then clears it.
pub(super) fn report() {
    let at = ADDRESS.load(Ordering::Relaxed);
    if at == 0 {
        return;
    }
    crate::println!("retained: ramoops at {:#x}, {}", PHYSICAL.load(Ordering::Relaxed),
        if CACHED.load(Ordering::Relaxed) { "in the direct map" } else { "mapped non-cacheable" });
    // SAFETY: the reserved region, mapped and never allocated; only this module writes it.
    let (magic, length) = unsafe { ((at as *const u64).read_volatile(), ((at + 8) as *const u64).read_volatile()) };
    if magic != MAGIC {
        return;
    }
    let length = (length as usize).min(KEPT);
    // SAFETY: as above.
    let text = unsafe { core::slice::from_raw_parts((at + HEADER as u64) as *const u8, length) };
    crate::println!("retained: the last {length} bytes of the log of the boot before, which failed:");
    for record in text.split(|&b| b == b'\n').filter(|r| !r.is_empty()) {
        // Records are "6,SEQ,USEC,-;MESSAGE".
        let (us, message) = core::str::from_utf8(record)
            .ok()
            .and_then(|r| r.split_once(';'))
            .and_then(|(head, message)| Some((head.split(',').nth(2)?.parse::<u64>().ok()?, message)))
            .unwrap_or((0, "(unreadable)"));
        crate::println!("retained: [{:5}.{:06}] {message}", us / 1_000_000, us % 1_000_000);
    }
    crate::println!("retained: end");
    // SAFETY: as above.
    unsafe { (at as *mut u64).write_volatile(0) };
    clean(at, 8);
}

/// Keeps the log's end for the next boot. Called once the machine is stopping after a failure.
pub(super) fn save() {
    let at = ADDRESS.load(Ordering::Relaxed);
    if at == 0 {
        return;
    }
    // SAFETY: the reserved region, KEPT bytes after the header, which nothing else uses.
    let text = unsafe { core::slice::from_raw_parts_mut((at + HEADER as u64) as *mut u8, KEPT) };
    let length = crate::log_ring::tail(text);
    // SAFETY: as above.
    unsafe {
        ((at + 8) as *mut u64).write_volatile(length as u64);
        (at as *mut u64).write_volatile(MAGIC);
    }
    clean(at, (HEADER + length) as u64);
}
