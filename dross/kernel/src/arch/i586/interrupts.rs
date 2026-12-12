//! Interrupt, exception and system call entry on 32-bit x86. The stubs (build.rs) push an error code (zero when
//! the CPU gives none) and the vector; `isr_common` saves the registers and calls `isr_dispatch`. `isr_return` is
//! also how new threads leave the kernel.
//!
//! System calls come in on `int 0x80`, native ones and a Linux program's alike. A native call has six 64-bit
//! arguments and seven registers to pass them in, so it passes one: EAX is the number and EDX the address of the
//! six words, which are copied into the frame here. Its status comes back in EAX and its value in EDX:ECX. A Linux
//! call's arguments are its registers, as that system's convention has them.

use core::arch::global_asm;

use crate::arch::reg;
use crate::{cpu, println, sched};

global_asm!(include_str!(concat!(env!("OUT_DIR"), "/isr.s")));
// The frame is `Frame`, lowest address first. EBX keeps its address across the call: the stack pointer is aligned
// for the C code, and a thread switched away from in there comes back with its own EBX.
//
// The segment registers go through EAX: written as `push ds`, this assembler makes them 16-bit pushes, two bytes
// each, and the frame is 32-bit words. Their upper halves are whatever the CPU leaves there (`Frame::registers`).
global_asm!(
    r#"
isr_common:
    push eax
    push ecx
    push edx
    push ebx
    push ebp
    push esi
    push edi
    mov eax, ds
    push eax
    mov eax, es
    push eax
    mov eax, fs
    push eax
    mov eax, gs
    push eax
    sub esp, 48
    mov eax, 0x10
    mov ds, eax
    mov es, eax
    cld
    mov ebx, esp
    and esp, -16
    sub esp, 12
    push ebx
    call isr_dispatch
    mov esp, ebx
.global isr_return
isr_return:
    add esp, 48
    pop eax
    mov gs, eax
    pop eax
    mov fs, eax
    pop eax
    mov es, eax
    pop eax
    mov ds, eax
    pop edi
    pop esi
    pop ebp
    pop ebx
    pop edx
    pop ecx
    pop eax
    add esp, 8
    iretd
"#
);

/// The PIC's sixteen lines, moved off the exception vectors where the BIOS leaves the first eight.
pub const IRQ_BASE: u8 = 0x20;
/// Never sent: there is one CPU. Named because the scheduler's cross-CPU paths are.
pub const RESCHED: u8 = 0xf1;

#[repr(C)]
pub struct Frame {
    /// A system call's six arguments (private: not registers, and filled in only for vector 0x80).
    pub args: [u64; 6],
    pub gs: u32,
    pub fs: u32,
    pub es: u32,
    pub ds: u32,
    pub edi: u32,
    pub esi: u32,
    pub ebp: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub vector: u32,
    pub error: u32,
    pub eip: u32,
    pub cs: u32,
    pub eflags: u32,
    /// The CPU pushes these two only for a trap from user mode: in a kernel trap's frame they are whatever the
    /// interrupted code had on its stack.
    pub esp: u32,
    pub ss: u32,
}
const _: () = assert!(size_of::<Frame>() == 48 + 18 * 4 && core::mem::offset_of!(Frame, gs) == 48);

impl Frame {
    /// The registers as the supervisor interface carries them (`arch::reg`).
    pub fn registers(&self) -> crate::arch::UserRegisters {
        // A selector is 16 bits, and a CPU may store only those.
        let selector = |word: u32| word & 0xffff;
        [
            selector(self.gs), selector(self.fs), selector(self.es), selector(self.ds),
            self.edi, self.esi, self.ebp, self.ebx, self.edx, self.ecx, self.eax,
            self.vector, self.error, self.eip, selector(self.cs), self.eflags, self.esp, selector(self.ss),
        ]
        .map(u64::from)
    }
    /// Takes registers `arch::sanitize_registers` has seen.
    pub fn set_registers(&mut self, r: &crate::arch::UserRegisters) {
        let word = |index: usize| r[index] as u32;
        self.gs = word(reg::GS);
        self.fs = word(reg::FS);
        self.es = word(reg::ES);
        self.ds = word(reg::DS);
        self.edi = word(reg::EDI);
        self.esi = word(reg::ESI);
        self.ebp = word(reg::EBP);
        self.ebx = word(reg::EBX);
        self.edx = word(reg::EDX);
        self.ecx = word(reg::ECX);
        self.eax = word(reg::EAX);
        self.vector = word(reg::VECTOR);
        self.error = word(reg::ERROR);
        self.eip = word(reg::EIP);
        self.cs = word(reg::CS);
        self.eflags = word(reg::EFLAGS);
        self.esp = word(reg::ESP);
        self.ss = word(reg::SS);
    }
    fn from_user(&self) -> bool {
        self.cs & 3 != 0
    }
    /// The stack pointer at the trap: pushed by the CPU from user mode, and in the kernel where its frame ends.
    fn stack_pointer(&self) -> u32 {
        if self.from_user() { self.esp } else { &raw const self.esp as u32 }
    }
}

impl crate::trap::UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.eax as u64
    }
    fn syscall_args(&self) -> [u64; 6] {
        self.args
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.eip as u64, self.esp as u64)
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.ebp as u64, 0)
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        for (name, value) in [("eax", self.eax), ("ebx", self.ebx), ("ecx", self.ecx), ("edx", self.edx),
            ("esi", self.esi), ("edi", self.edi), ("ebp", self.ebp), ("esp", self.esp), ("eflags", self.eflags),
            ("error", self.error)] {
            each(name, value as u64);
        }
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.eax = status as u32;
        self.ecx = value as u32;
        self.edx = (value >> 32) as u32;
    }
    fn return_value(&self) -> u64 {
        self.eax as u64
    }
    fn set_return_value(&mut self, value: u64) {
        self.eax = value as u32;
    }
    fn save_original_syscall(&mut self) {
        self.error = self.eax;
    }
    fn original_syscall_number(&self) -> u64 {
        self.error as u64
    }
    fn fault_number(&self) -> u64 {
        self.vector as u64
    }
    fn fault_error(&self) -> u64 {
        self.error as u64
    }
    fn user_tls(&self) -> u64 {
        sched::current().tls.load(core::sync::atomic::Ordering::Relaxed)
    }
    /// The thread segment's base is in the GDT, which the scheduler writes; the frame doesn't hold it.
    fn return_tls(&mut self) {}
}

const EXCEPTIONS: [&str; 32] = [
    "divide error", "debug", "NMI", "breakpoint", "overflow", "bound range", "invalid opcode", "device not available",
    "double fault", "coprocessor segment overrun", "invalid TSS", "segment not present", "stack fault",
    "general protection", "page fault", "reserved", "x87 floating point", "alignment check", "machine check",
    "SIMD floating point", "virtualization", "control protection", "reserved", "reserved", "reserved", "reserved",
    "reserved", "reserved", "hypervisor injection", "VMM communication", "security", "reserved",
];

fn cr2() -> u32 {
    let address: u32;
    // SAFETY: reading a control register.
    unsafe { core::arch::asm!("mov {}, cr2", out(reg) address, options(nomem, nostack)) };
    address
}

/// A system call's arguments into the frame: a native call's six words from the caller's memory, a Linux call's
/// six registers. False if a native call's block isn't readable memory of the caller's.
fn load_arguments(f: &mut Frame) -> bool {
    if f.eax as u64 & dross_abi::NATIVE == 0 {
        f.args = [f.ebx, f.ecx, f.edx, f.esi, f.edi, f.ebp].map(u64::from);
        return true;
    }
    let at = f.edx as u64;
    let mut bytes = [0u8; 48];
    // Almost always the block is on the caller's stack, mapped: read it as it is. Nothing can unmap it meanwhile,
    // with interrupts off on the only CPU.
    if crate::paging::user_readable(at, 48) {
        // SAFETY: both ends are in pages the caller can read, so all of it is.
        unsafe { core::ptr::copy_nonoverlapping(at as usize as *const u8, bytes.as_mut_ptr(), 48) };
    } else if sched::current_process()
        .aspace
        // SAFETY: with_user checked the range is mapped readable while the lock is held.
        .with_user(at, 48, false, |source| unsafe { core::ptr::copy_nonoverlapping(source, bytes.as_mut_ptr(), 48) })
        .is_err()
    {
        return false;
    }
    for (argument, word) in f.args.iter_mut().zip(bytes.chunks_exact(8)) {
        *argument = u64::from_le_bytes(word.try_into().unwrap());
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn isr_dispatch(f: &mut Frame) {
    let from_user = f.from_user();
    match f.vector as u8 {
        0x80 if from_user => {
            if load_arguments(f) {
                crate::trap::handle_syscall(f);
            } else {
                use crate::trap::UserFrame;
                f.set_native_result(dross_abi::Error::InvalidArgs as i64 as u64, 0);
            }
        }
        // Nothing here can say why. Port B's SERR and IOCHK bits would, on a machine that reports them.
        2 => {
            // SAFETY: reading system control port B has no side effects.
            let b = unsafe { cpu::inb(0x61) };
            crate::log_ring::queued_kernel_line(format_args!("NMI at {:#x} (port B {b:#x})", f.eip));
            if !from_user {
                return;
            }
        }
        14 if from_user && sched::current_process().aspace.fault(cr2() as u64, f.error as u64) => {}
        // An instruction the kernel tried, knowing the CPU might refuse it (`cpu::try_rdmsr` and the like). Tried
        // at boot too, before there is a thread to ask about below.
        6 | 13 if !from_user && cpu::recover(f.eip).map(|resume| f.eip = resume).is_some() => return,
        v @ 0..32 if from_user => user_fault(f, EXCEPTIONS[v as usize]),
        v @ 0..32 => fatal(f, EXCEPTIONS[v as usize]),
        v if (IRQ_BASE..IRQ_BASE + 16).contains(&v) => crate::irq::dispatch(v - IRQ_BASE),
        v => println!("unexpected interrupt {v:#x} at {:#x} (cs {:#x}, eflags {:#x}); {}", f.eip, f.cs, f.eflags, crate::irq::Controllers),
    }
    // Only the idle thread may switch away from a kernel-mode interrupt, not an arbitrary interrupted system call.
    if from_user {
        crate::trap::return_to_user(f);
    } else if sched::current().process.is_none() {
        sched::preempt_point();
    }
}

/// An exception in user mode goes to the process's supervisor, or ends the process.
fn user_fault(f: &mut Frame, name: &str) {
    let cr2 = cr2() as u64;
    let p = sched::current_process();
    if crate::supervisor::fault(f, cr2) {
        return;
    }
    println!(
        "{}: {} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}, esp {:#x}: process killed",
        p.name, name, f.vector, f.error, f.eip, cr2, f.esp
    );
    crate::crash::user_fault(f, cr2, name, "process killed");
    p.kill(-(f.vector as i64) - 1000);
}

fn fatal(f: &Frame, name: &str) -> ! {
    crate::log::emergency(format_args!(
        "{} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}, esp {:#x}, eflags {:#x}\n  \
         eax {:#x} ebx {:#x} ecx {:#x} edx {:#x} esi {:#x} edi {:#x} ebp {:#x}",
        name, f.vector, f.error, f.eip, cr2(), f.stack_pointer(), f.eflags,
        f.eax, f.ebx, f.ecx, f.edx, f.esi, f.edi, f.ebp
    ));
    crate::power::off(false)
}
