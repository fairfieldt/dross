//! A Unix program's crash report: when a signal whose default action dumps core ends it (SIGSEGV from a fault, SIGABRT
//! from `abort`, ...), the log says which program, which signal, the fault address, every register, the return
//! addresses its frame pointers lead to and the code addresses on its stack. Each code address is shown with its
//! offset in the memory mapped there (`0x...(+0x...)`): a file offset for a library the dynamic linker mapped, which
//! places it in that position-independent object. Symbolize with the program's or library's unstripped ELF
//! (`tools/symbolize.py`). Without this, such a program ended in
//! silence: the kernel forwards its fault here, and a signal's default action is only an exit status.
//!
//! It runs on the dying thread's own call (`user_return`), reads its memory through that call and asks the kernel
//! which mapping holds an address: bounded, and nothing it can't read is waited for.
use super::*;
use alloc::string::String;
use core::fmt::Write;

const FRAMES: usize = 24;
/// Stack bytes searched for code addresses, and how many of those shown.
const STACK_BYTES: u64 = 4096;
const STACK_CODE: usize = 24;
/// Distinct mappings asked about; the rest of the stack's words are left out.
const LOOKUPS: usize = 32;

/// Signals whose default action on Linux ends the program with a core dump.
pub fn dumps_core(sig: u32) -> bool {
    matches!(sig, 3 | 4 | 5 | 6 | 7 | 8 | 11 | 24 | 25 | 31)
}

fn signal_name(sig: u32) -> &'static str {
    match sig {
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        11 => "SIGSEGV",
        24 => "SIGXCPU",
        25 => "SIGXFSZ",
        31 => "SIGSYS",
        _ => "signal",
    }
}

/// Mappings seen so far: (first address known to be in it, end, offset at that address if it is executable).
struct Code {
    known: Vec<(u64, u64, Option<u64>)>,
    lookups: usize,
}

impl Code {
    /// The file offset of `address` if executable code is mapped there.
    fn offset(&mut self, p: &Process, address: u64) -> Option<u64> {
        if let Some(&(start, _, offset)) = self.known.iter().find(|&&(s, e, _)| (s..e).contains(&address)) {
            return offset.map(|offset| offset + (address - start));
        }
        if address < 4096 || self.lookups >= LOOKUPS {
            return None;
        }
        self.lookups += 1;
        let (_, offset, flags, following) = p.aspace.lookup_mapping(address)?;
        let offset = (flags & dross_abi::vm::EXECUTE != 0).then_some(offset);
        // Only the part from here on is known; an address below it is looked up again.
        self.known.push((address, address + following, offset));
        offset
    }
    fn show(&mut self, p: &Process, out: &mut String, address: u64) {
        match self.offset(p, address) {
            Some(offset) => {
                let _ = write!(out, " {address:#x}(+{offset:#x})");
            }
            None => {
                let _ = write!(out, " {address:#x}");
            }
        }
    }
}

/// The size of a word on the program's stack.
const WORD: u64 = crate::compat::elf::CLASS.word() as u64;
fn words(p: &Process, at: u64, len: u64) -> Option<Vec<u64>> {
    let bytes = read_user(p, at, len).ok()?;
    Some(
        bytes
            .chunks_exact(WORD as usize)
            .map(|c| c.iter().rev().fold(0, |word, &byte| word << 8 | byte as u64))
            .collect(),
    )
}

/// The frame pointer, the link register (0 where return addresses are only on the stack) and every register by name.
fn registers(f: &Frame) -> (u64, u64, Vec<(&'static str, u64)>) {
    #[cfg(target_arch = "aarch64")]
    {
        let mut all: Vec<(&'static str, u64)> = Vec::new();
        const NAMES: [&str; 31] = ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12",
            "x13", "x14", "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27",
            "x28", "fp", "lr"];
        all.extend(NAMES.iter().copied().zip(f.x));
        all.extend([("sp", f.sp), ("pstate", f.pstate), ("tpidr", f.tls)]);
        (f.x[29], f.x[30], all)
    }
    #[cfg(target_arch = "riscv64")]
    {
        const NAMES: [&str; 32] = ["zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2",
            "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
            "t5", "t6"];
        let mut all: Vec<(&'static str, u64)> = NAMES.iter().copied().zip(f.x).skip(1).collect();
        all.push(("status", f.status));
        (f.x[8], f.x[1], all)
    }
    #[cfg(target_arch = "x86_64")]
    {
        let all = alloc::vec![("rax", f.rax), ("rbx", f.rbx), ("rcx", f.rcx), ("rdx", f.rdx), ("rsi", f.rsi),
            ("rdi", f.rdi), ("rbp", f.rbp), ("rsp", f.rsp), ("r8", f.r8), ("r9", f.r9), ("r10", f.r10),
            ("r11", f.r11), ("r12", f.r12), ("r13", f.r13), ("r14", f.r14), ("r15", f.r15), ("rflags", f.rflags)];
        (f.rbp, 0, all)
    }
    #[cfg(target_arch = "x86")]
    {
        let all = alloc::vec![("eax", f.eax), ("ebx", f.ebx), ("ecx", f.ecx), ("edx", f.edx), ("esi", f.esi),
            ("edi", f.edi), ("ebp", f.ebp), ("esp", f.esp), ("eflags", f.eflags), ("gs", f.gs)];
        (f.ebp, 0, all)
    }
}

/// `p`'s thread `me` is ended by `sig`, with the registers it had then: the crash report. `fault` is the address and
/// architecture cause of the fault that raised it, if a fault did; `how` says what ends it.
pub fn report(p: &Process, me: &Thread, f: &Frame, sig: u32, fault: Option<(u64, u64)>, how: &str) {
    let mut code = Code { known: Vec::new(), lookups: 0 };
    let name = String::from(core::str::from_utf8(&*me.linux_name.lock()).unwrap_or("").trim_end_matches('\0'));
    // The thread's own name (prctl PR_SET_NAME), when it has one.
    let name = if name.is_empty() { name } else { alloc::format!(" ({name})") };
    let mut line = String::new();
    code.show(p, &mut line, f.pc());
    match fault {
        Some((address, cause)) => crate::println!(
            "crash: pid {} {}{name} tid {}: {} {how} at pc{line}, address {address:#x} (cause {cause:#x})",
            p.pid(), p.name, me.tid, signal_name(sig)
        ),
        None => crate::println!(
            "crash: pid {} {}{name} tid {}: {} {how} at pc{line}", p.pid(), p.name, me.tid, signal_name(sig)
        ),
    }
    let (mut fp, lr, all) = registers(f);
    for chunk in all.chunks(8) {
        line.clear();
        for (name, value) in chunk {
            let _ = write!(line, " {name} {value:#x}");
        }
        crate::println!("crash:   registers{line}");
    }
    // Frame records: [previous frame pointer, return address] at the frame pointer (RISC-V: just below it).
    line.clear();
    if lr != 0 {
        code.show(p, &mut line, lr);
    }
    for _ in 0..FRAMES {
        let record = if cfg!(target_arch = "riscv64") { fp.wrapping_sub(16) } else { fp };
        if record < 4096 || record % WORD != 0 {
            break;
        }
        let Some([previous, ret]) = words(p, record, 2 * WORD).and_then(|w| <[u64; 2]>::try_from(w).ok()) else { break };
        if ret == 0 {
            break;
        }
        code.show(p, &mut line, ret);
        if previous <= fp {
            break;
        }
        fp = previous;
    }
    crate::println!("crash:   frames:{line}");
    // Code addresses among the words above the stack pointer: return addresses in code built without frame pointers.
    line.clear();
    let sp = f.sp() & !(WORD - 1);
    let mut found = 0;
    // To the end of the next page, or of this one if the next isn't there (the top of the stack).
    let here = 4096 - (sp & 4095);
    let all = words(p, sp, here + STACK_BYTES).or_else(|| words(p, sp, here)).unwrap_or_default();
    for w in all {
        if found == STACK_CODE {
            break;
        }
        if w >= 4096 && code.offset(p, w).is_some() {
            code.show(p, &mut line, w);
            found += 1;
        }
    }
    crate::println!("crash:   code on its stack ({found}):{line}");
}
