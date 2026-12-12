//! The memory census (`initctl memory`: SYSTEM_THREADS with `what` 1): where the machine's RAM is, in the log, by
//! process and by what the kernel holds for it. For a small machine's budget (the VAIO's 112 MB), where the vitals
//! line's free memory says how much is left but not what took the rest.
//!
//! Every frame a process maps is counted once for the machine, however many map it: a frame only one process maps is
//! that process's (`private`), one that several map is `shared` (a surface, a fork's pages not yet written). A boot
//! module's frames (programs' text run from the bundle, the font and resource packs) are the bundle's, counted apart,
//! as is memory with no RAM behind it (device registers, a framebuffer). What the kernel holds for a process is its
//! page tables and its threads' kernel stacks. `charged` is its account's use, which includes everything charged to
//! accounts below it (what it started, unless started on another account).
//!
//! The summary line puts them together: what is free, the bundle, the processes' private and shared frames, page tables,
//! kernel stacks and the kernel heap, and the rest: the kernel's image and its own tables, and memory held but
//! mapped by no process (a channel's queued memory, an object only a handle holds).
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};

const PAGE: u64 = 4096;
/// The census marks frames in bitmaps of the machine's whole physical range: past this it says so and stops.
const MOST_RAM: u64 = 16 << 30;

/// The boot bundle's bytes, as the platform's boot gave them to init (0: not said).
static BOOT_MODULES: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(target_arch = "x86"), allow(dead_code))]
pub fn note_boot_modules(bytes: u64) {
    BOOT_MODULES.store(bytes, Ordering::Relaxed);
}

struct Bits(Vec<u64>);
impl Bits {
    fn new(frames: usize) -> Option<Self> {
        let mut v = Vec::new();
        v.try_reserve_exact(frames.div_ceil(64)).ok()?;
        v.resize(frames.div_ceil(64), 0);
        Some(Self(v))
    }
    /// Sets the bit; whether it was clear.
    fn set(&mut self, i: usize) -> bool {
        let (word, bit) = (i / 64, 1u64 << (i % 64));
        let clear = self.0[word] & bit == 0;
        self.0[word] |= bit;
        clear
    }
    fn get(&self, i: usize) -> bool {
        self.0[i / 64] & 1 << (i % 64) != 0
    }
    fn count(&self) -> u64 {
        self.0.iter().map(|w| u64::from(w.count_ones())).sum()
    }
    fn clear(&mut self) {
        self.0.iter_mut().for_each(|w| *w = 0);
    }
}

#[derive(Default, Clone, Copy)]
struct Tally {
    private: u64,
    shared: u64,
    module: u64,
    device: u64,
    /// Pages reclaim took into its compressed store (`memory/reclaim.rs`), as pages.
    stored: u64,
    /// The three largest mappings by their private bytes: (private bytes, flags).
    largest: [(u64, u64); 3],
}

/// What the census makes of a frame a process maps.
#[derive(PartialEq)]
enum Class {
    /// Seen already in this process, or only being marked.
    Skip,
    Module,
    Shared,
    Private,
}

/// Each RAM frame `p` maps to `visit(frame index, is a boot module's)`, which says what it is; device pages count in
/// `device`.
fn walk(p: &crate::process::Process, frames: usize, mut visit: impl FnMut(usize, bool) -> Class, tally: &mut Tally) {
    p.aspace.census_mappings(&mut |len, memory, offset, flags| {
        let first = (offset / PAGE) as usize;
        let mut private = 0;
        for i in 0..(len / PAGE) as usize {
            match memory.census_page(first + i) {
                None => tally.device += PAGE,
                Some((0, _)) => {
                    if memory.reclaim_stored(first + i).is_some() {
                        tally.stored += PAGE;
                    }
                }
                Some((phys, module)) => {
                    let frame = (phys / PAGE) as usize;
                    if frame >= frames {
                        continue;
                    }
                    match visit(frame, module) {
                        Class::Skip => {}
                        Class::Module => tally.module += PAGE,
                        Class::Shared => tally.shared += PAGE,
                        Class::Private => {
                            tally.private += PAGE;
                            private += PAGE;
                        }
                    }
                }
            }
        }
        if let Some(slot) = tally.largest.iter_mut().min_by_key(|(bytes, _)| *bytes) {
            if private > slot.0 {
                *slot = (private, flags);
            }
        }
    });
}

fn kib(bytes: u64) -> u64 {
    bytes >> 10
}

/// How much of a thread's user stack it has used: the bytes from its top down to the lowest that isn't zero. Its
/// stack started zeroed, so that is the deepest it went, unless what it wrote there was zeroes. None if the stack's
/// memory can't be read as RAM.
fn user_stack_depth(p: &crate::process::Process, bounds: crate::arch::StackBounds) -> Option<u64> {
    let (memory, offset, _, follow, _) = p.aspace.lookup_mapping(bounds.limit)?;
    let len = bounds.top.checked_sub(bounds.limit)?;
    if follow < len || !memory.is_ram() || memory.has_pager() {
        return None;
    }
    let mut chunk = [0u8; 256];
    let mut at = 0;
    while at < len {
        // Not a page reclaim stored: reading it would bring it back. One of zeroes is zeroes; any other was written
        // to, the deepest that could be.
        let page = ((offset + at) / PAGE) as usize;
        if memory.page_phys(page) == 0 {
            match memory.reclaim_stored(page) {
                Some(false) => return Some(len - at),
                Some(true) => {
                    at += PAGE - (offset + at) % PAGE;
                    continue;
                }
                None => {}
            }
        }
        let n = (len - at).min(chunk.len() as u64).min(PAGE - (offset + at) % PAGE) as usize;
        memory.read(offset + at, &mut chunk[..n]).ok()?;
        if let Some(i) = chunk[..n].iter().position(|&b| b != 0) {
            return Some(len - at - i as u64);
        }
        at += n as u64;
    }
    Some(0)
}

/// Logs the census. Takes each process's mappings' lock in turn, never two at once.
pub fn log() {
    let total = crate::mem::total_bytes();
    let end = crate::mem::ram_end();
    if end > MOST_RAM {
        crate::println!("memory: census: RAM reaches {:#x}, past the census's {} GiB", end, MOST_RAM >> 30);
        return;
    }
    let frames = (end / PAGE) as usize;
    let (Some(mut once), Some(mut more), Some(mut mine), Some(mut modules)) =
        (Bits::new(frames), Bits::new(frames), Bits::new(frames), Bits::new(frames))
    else {
        crate::println!("memory: census: no memory for its bitmaps");
        return;
    };
    let processes = crate::process::live();
    // First, which frames more than one process maps.
    for p in &processes {
        mine.clear();
        let mut scratch = Tally::default();
        walk(p, frames, |frame, module| {
            if module {
                modules.set(frame);
            } else {
                mine.set(frame);
            }
            Class::Skip
        }, &mut scratch);
        for (i, word) in mine.0.iter().enumerate() {
            more.0[i] |= once.0[i] & word;
            once.0[i] |= word;
        }
    }
    let stack_bytes = crate::sched::KSTACK_BYTES;
    // With one CPU no thread can exit while this system call runs, so their stacks can be read.
    let single = crate::smp::online() == 1;
    let mut deepest: (u64, Option<&crate::process::Process>) = (0, None);
    let (mut private, mut tables, mut stacks) = (0, 0, 0);
    let mut line = alloc::string::String::new();
    for p in &processes {
        let mut tally = Tally::default();
        mine.clear();
        walk(p, frames, |frame, module| {
            if !mine.set(frame) {
                Class::Skip
            } else if module {
                Class::Module
            } else if more.get(frame) {
                Class::Shared
            } else {
                Class::Private
            }
        }, &mut tally);
        if single {
            for thread in p.threads_snapshot().unwrap_or_default() {
                let depth = thread.kstack_depth();
                if depth > deepest.0 {
                    deepest = (depth, Some(p));
                }
            }
        }
        // Each thread's user stack: all of them, and the one that went deepest, with its size.
        let (mut user_stacks, mut user_count, mut user_deepest) = (0u64, 0u32, (0u64, 0u64));
        for thread in p.threads_snapshot().unwrap_or_default() {
            let Ok(bounds) = thread.stack_bounds() else { continue };
            user_stacks += bounds.top - bounds.limit;
            user_count += 1;
            if let Some(depth) = user_stack_depth(p, bounds)
                && depth >= user_deepest.0 {
                user_deepest = (depth, bounds.top - bounds.limit);
            }
        }
        let table_bytes = p.aspace.table_frames() as u64 * PAGE;
        let thread_bytes = u64::from(p.live_threads()) * stack_bytes;
        private += tally.private;
        tables += table_bytes;
        stacks += thread_bytes;
        line.clear();
        let _ = write!(
            line,
            "memory: census: {} {}: private {} KiB, shared {}, bundle {}, page tables {}, kernel stacks {} ({} threads), charged {}",
            p.pid(),
            p.name,
            kib(tally.private),
            kib(tally.shared),
            kib(tally.module),
            kib(table_bytes),
            kib(thread_bytes),
            p.live_threads(),
            kib(p.account.stats()[0]),
        );
        let mut largest = tally.largest;
        largest.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut first = true;
        for (bytes, flags) in largest.iter().filter(|(bytes, _)| *bytes >= 64 << 10) {
            let rights = |bit, c| if flags & bit != 0 { c } else { '-' };
            let _ = write!(
                line,
                "{}{} {}{}{}",
                if first { "; largest private mappings " } else { ", " },
                kib(*bytes),
                rights(dross_abi::vm::READ, 'r'),
                rights(dross_abi::vm::WRITE, 'w'),
                rights(dross_abi::vm::EXECUTE, 'x'),
            );
            first = false;
        }
        if tally.device != 0 {
            let _ = write!(line, "; device {} KiB", kib(tally.device));
        }
        if tally.stored != 0 {
            let _ = write!(line, "; stored compressed {} KiB", kib(tally.stored));
        }
        if user_count != 0 {
            let _ = write!(
                line,
                "; user stacks {} KiB ({}), the deepest {} bytes of {} KiB",
                kib(user_stacks),
                user_count,
                user_deepest.0,
                kib(user_deepest.1),
            );
        }
        crate::println!("{line}");
    }
    if single {
        let gone = crate::sched::DEEPEST_KSTACK.load(Ordering::Relaxed);
        crate::println!(
            "memory: census: kernel stacks of {} KiB: the deepest now {} bytes ({}), of any thread gone {}",
            kib(stack_bytes),
            deepest.0,
            deepest.1.map_or("none", |p| p.name.as_str()),
            if cfg!(target_arch = "x86") { alloc::format!("{gone} bytes") } else { alloc::string::String::from("not kept") },
        );
    }
    let shared = more.count() * PAGE;
    let mapped_modules = modules.count() * PAGE;
    let free = crate::mem::free_bytes();
    let (heap_committed, heap_used, _) = crate::heap::stats();
    let bundle = BOOT_MODULES.load(Ordering::Relaxed).next_multiple_of(PAGE).max(mapped_modules);
    let (_, _, store) = crate::memory::store::stats();
    let stored = crate::memory::reclaim::STATS.stored.load(Ordering::Relaxed) * PAGE;
    let known = free + bundle + private + shared + tables + stacks + heap_committed + store;
    crate::println!(
        "memory: census: {} processes in {} KiB: free {}, boot bundle {} ({} mapped), private {}, shared {}, page tables {}, \
         kernel stacks {}, kernel heap {} ({} used), compressed store {} (holding {} of pages), the rest {} (the kernel's \
         image and tables, memory no process maps)",
        processes.len(),
        kib(total),
        kib(free),
        kib(bundle),
        kib(mapped_modules),
        kib(private),
        kib(shared),
        kib(tables),
        kib(stacks),
        kib(heap_committed),
        kib(heap_used),
        kib(store),
        kib(stored),
        kib(total.saturating_sub(known)),
    );
}
