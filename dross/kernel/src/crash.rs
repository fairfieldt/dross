//! Crash reports: what the log says when a program dies of a fault, or the kernel panics, so the report alone is enough
//! to find where (with the program's or kernel's unstripped ELF: `tools/symbolize.py`).
//!
//! A program's report is a few `crash:` lines: who, what and where; every register; the return addresses its frame
//! pointers lead to; the words on its stack that point into its code (for code built without frame pointers); and its
//! code mappings, which place a position-independent object. It reads the program's memory only without waiting
//! (`AddressSpace::peek_words`), so a report is never what hangs a machine; what it can't read it leaves out.
use alloc::string::String;
use core::fmt::Write;

use crate::interrupts::Frame;
use crate::trap::UserFrame;

/// A report line: `println`, but never waiting on a console another CPU may hold forever (`log::print_nowait`).
#[macro_export]
macro_rules! report {
    ($($t:tt)*) => { $crate::log::print_nowait(format_args!($($t)*)) };
}

/// Return addresses followed through frame records.
const FRAMES: usize = 24;
/// Words from the stack pointer searched for code addresses, and how many of those shown.
const STACK_WORDS: usize = 1024;
const STACK_CODE: usize = 24;
const MAPPINGS: usize = 16;

/// A program in user mode took a fault it doesn't come back from: `what` says which, `outcome` what became of it.
pub fn user_fault(f: &Frame, address: u64, what: &str, outcome: &str) {
    let me = crate::sched::current();
    let Some(p) = me.process.as_ref() else { return };
    let (pc, sp) = f.user_pc_sp();
    crate::report!(
        "crash: pid {} {} tid {}: {what} at pc {pc:#x}, address {address:#x}; {outcome}",
        p.pid(),
        p.name,
        me.tid
    );
    let mut line = String::new();
    let mut count = 0;
    f.general_registers(&mut |name, value| {
        let _ = write!(line, " {name} {value:#x}");
        count += 1;
        if count % 8 == 0 {
            crate::report!("crash:   registers{line}");
            line.clear();
        }
    });
    if !line.is_empty() {
        crate::report!("crash:   registers{line}");
    }
    // Frame records: x86 and AArch64 keep [previous frame pointer, return address] at the frame pointer; RISC-V
    // keeps them just below it.
    let (mut fp, lr) = f.frame_link();
    line.clear();
    let _ = write!(line, " {pc:#x}");
    if lr != 0 {
        let _ = write!(line, " {lr:#x}");
    }
    for _ in 0..FRAMES {
        let record = if cfg!(target_arch = "riscv64") {
            fp.wrapping_sub(16)
        } else if cfg!(target_arch = "riscv32") {
            fp.wrapping_sub(8)
        } else {
            fp
        };
        let Some(words) = p.aspace.peek_words(record, 2) else { break };
        let [previous, ret] = words[..] else { break };
        if ret == 0 {
            break;
        }
        let _ = write!(line, " {ret:#x}");
        // The stack grows down: an older frame is higher. Anything else is not a frame chain.
        if previous <= fp {
            break;
        }
        fp = previous;
    }
    crate::report!("crash:   frames:{line}");
    line.clear();
    let words = p.aspace.peek_code_words(sp & !7, STACK_WORDS, STACK_CODE);
    for w in words.iter().flatten() {
        let _ = write!(line, " {w:#x}");
    }
    crate::report!("crash:   code on its stack ({}):{line}", words.as_ref().map_or(0, |w| w.len()));
    line.clear();
    for (start, len, offset) in p.aspace.code_mappings(MAPPINGS).iter().flatten() {
        let _ = write!(line, " {start:#x}-{:#x}@{offset:#x}", start + len);
    }
    crate::report!("crash:   code mapped:{line}");
}

/// The fault a user frame took, as words, from its architecture's number for it (`UserFrame::fault_number`).
pub fn fault_name(f: &Frame) -> &'static str {
    let n = f.fault_number();
    #[cfg(target_arch = "aarch64")]
    return describe_esr(n);
    #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
    return describe_cause(n);
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    return match n {
        0 => "divide error",
        3 => "breakpoint",
        6 => "invalid opcode",
        12 => "stack fault",
        13 => "general protection fault",
        14 => "page fault",
        16 | 19 => "floating point exception",
        17 => "alignment check",
        _ => "exception",
    };
}

/// AArch64 ESR_EL1, as words.
#[cfg(target_arch = "aarch64")]
pub fn describe_esr(esr: u64) -> &'static str {
    let write = esr & (1 << 6) != 0;
    match esr >> 26 {
        0x00 => "undefined instruction",
        0x07 => "floating point access",
        0x0e => "illegal execution state",
        0x20 => "instruction abort",
        0x22 => "pc alignment fault",
        0x24 if write => "data abort (write)",
        0x24 => "data abort (read)",
        0x26 => "sp alignment fault",
        0x2c => "floating point exception",
        0x30 | 0x32 | 0x34 => "debug exception",
        0x3c => "breakpoint (brk)",
        _ => "exception",
    }
}

/// RISC-V scause, as words.
#[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
pub fn describe_cause(cause: u64) -> &'static str {
    match cause {
        0 => "instruction address misaligned",
        1 => "instruction access fault",
        2 => "illegal instruction",
        3 => "breakpoint",
        4 => "load address misaligned",
        5 => "load access fault",
        6 => "store address misaligned",
        7 => "store access fault",
        12 => "instruction page fault",
        13 => "load page fault",
        15 => "store page fault",
        _ => "exception",
    }
}

/// For a kernel panic, after its message: the words on this CPU's kernel stack that point into the kernel's code,
/// innermost first, and where that code is (the image may run at another address than its ELF links it to).
/// Reads only this CPU's own stack, through its bounds; never a lock.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "riscv32"))]
pub fn kernel_stack(emit: &mut dyn FnMut(core::fmt::Arguments)) {
    unsafe extern "C" {
        #[cfg(not(target_arch = "riscv32"))]
        static _start: u8;
        #[cfg(target_arch = "riscv32")]
        static __text_start: u8;
        static __text_end: u8;
    }
    #[cfg(not(target_arch = "riscv32"))]
    let start = &raw const _start as usize as u64;
    #[cfg(target_arch = "riscv32")]
    let start = &raw const __text_start as usize as u64;
    let end = &raw const __text_end as usize as u64;
    let sp: usize;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("mov {}, sp", out(reg) sp);
    }
    #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
    unsafe {
        core::arch::asm!("mv {}, sp", out(reg) sp);
    }
    let sp = sp as u64;
    let stack = crate::cpu::this().stack;
    // On the panic stack (a kernel exception), the whole stack it came from.
    let from = if (stack.limit..stack.top).contains(&sp) { sp } else { stack.limit };
    let mut line = Fixed { bytes: [0; 640], used: 0 };
    let mut found = 0;
    let step = core::mem::size_of::<usize>() as u64;
    let mut at = from.next_multiple_of(step);
    // A run of one address (a recursion) is shown once with its count, leaving room for its callers.
    let (mut last, mut repeats) = (0u64, 0u32);
    while at + step <= stack.top && found < 32 {
        // SAFETY: inside this CPU's mapped kernel stack.
        let w = unsafe { (at as usize as *const usize).read_volatile() } as u64;
        at += step;
        if !(start..end).contains(&w) {
            continue;
        }
        if w == last {
            repeats += 1;
            continue;
        }
        if repeats != 0 {
            let _ = write!(line, " x{}", repeats + 1);
        }
        let _ = write!(line, " {w:#x}");
        (last, repeats) = (w, 0);
        found += 1;
    }
    if repeats != 0 {
        let _ = write!(line, " x{}", repeats + 1);
    }
    let line = core::str::from_utf8(&line.bytes[..line.used]).unwrap_or("");
    emit(format_args!("panic stack: kernel text {start:#x}-{end:#x}, sp {sp:#x}, code on the stack ({found}):{line}"));
}

/// Text in a fixed buffer, cut off when full: a panic may come from the allocator.
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "riscv32"))]
struct Fixed {
    bytes: [u8; 640],
    used: usize,
}
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "riscv32"))]
impl Write for Fixed {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let n = text.len().min(self.bytes.len() - self.used);
        self.bytes[self.used..self.used + n].copy_from_slice(&text.as_bytes()[..n]);
        self.used += n;
        Ok(())
    }
}
