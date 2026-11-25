//! Interrupt and exception entry. The stubs (build.rs) push an error code (zero when the CPU gives none) and
//! the vector; `isr_common` swaps GS if it came from user mode, saves the registers and calls `isr_dispatch`.
//! `isr_return` is also how system calls and new threads leave the kernel.

use core::arch::global_asm;

use crate::{apic, cpu, println, sched, smp};
#[cfg(feature = "audit-test")]
use core::sync::atomic::Ordering;

global_asm!(include_str!(concat!(env!("OUT_DIR"), "/isr.s")));
global_asm!(
    r#"
isr_common:
    test byte ptr [rsp + 24], 3
    jz 1f
    swapgs
1:
    // Neither path may run on with the wrong GS under a mispredicted branch (CVE-2019-1125).
    lfence
    // A user program can set RFLAGS.AC, which would lift SMAP in the kernel; IRET restores it.
    cmp byte ptr [rip + SMAP_ON], 0
    je 3f
    clac
3:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    cld
    call isr_dispatch
.global isr_return
isr_return:
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    test byte ptr [rsp + 8], 3
    jz 2f
    swapgs
2:
    iretq
"#
);

pub const TIMER: u8 = 0x30;
// Lower APIC priority class than every device vector.
pub const IRQ_DRAIN: u8 = 0x31;
pub const IPI_TEST: u8 = 0xf0;
pub const RESCHED: u8 = 0xf1;
pub const SHOOTDOWN: u8 = 0xf2;
pub const IOMMU_FAULT: u8 = 0xf3;
pub const PM_PARK: u8 = 0xf4;
pub const APIC_ERROR: u8 = 0xfe;
pub const SPURIOUS: u8 = 0xff;

#[repr(C)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// SYSCALL: build the same frame an interrupt would, as if it had vector 0x100, and leave through isr_return.
global_asm!(
    r#"
.global syscall_entry
syscall_entry:
    swapgs
    mov gs:[16], rsp
    mov rsp, gs:[8]
    push 0x1b
    push qword ptr gs:[16]
    push r11
    push 0x23
    push rcx
    push 0
    push 0x100
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    cld
    call syscall_dispatch
    jmp isr_return
"#
);

#[unsafe(no_mangle)]
extern "C" fn syscall_dispatch(f: &mut Frame) {
    crate::trap::handle_syscall(f);
    crate::trap::return_to_user(f);
}

impl crate::trap::UserFrame for Frame {
    fn syscall_number(&self) -> u64 {
        self.rax
    }
    fn syscall_args(&self) -> [u64; 6] {
        [self.rdi, self.rsi, self.rdx, self.r10, self.r8, self.r9]
    }
    fn user_pc_sp(&self) -> (u64, u64) {
        (self.rip, self.rsp)
    }
    fn frame_link(&self) -> (u64, u64) {
        (self.rbp, 0)
    }
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64)) {
        for (name, value) in [("rax", self.rax), ("rbx", self.rbx), ("rcx", self.rcx), ("rdx", self.rdx),
            ("rsi", self.rsi), ("rdi", self.rdi), ("rbp", self.rbp), ("rsp", self.rsp), ("r8", self.r8), ("r9", self.r9),
            ("r10", self.r10), ("r11", self.r11), ("r12", self.r12), ("r13", self.r13), ("r14", self.r14),
            ("r15", self.r15), ("rflags", self.rflags), ("error", self.error)] {
            each(name, value);
        }
    }
    fn set_native_result(&mut self, status: u64, value: u64) {
        self.rax = status;
        self.rdx = value;
    }
    fn return_value(&self) -> u64 {
        self.rax
    }
    fn set_return_value(&mut self, value: u64) {
        self.rax = value;
    }
    fn save_original_syscall(&mut self) {
        self.error = self.rax;
    }
    fn original_syscall_number(&self) -> u64 {
        self.error
    }
    fn fault_number(&self) -> u64 {
        self.vector
    }
    fn fault_error(&self) -> u64 {
        self.error
    }
    fn user_tls(&self) -> u64 {
        sched::current().tls.load(core::sync::atomic::Ordering::Relaxed)
    }
    /// FS base is a register the scheduler loads; the frame doesn't hold it.
    fn return_tls(&mut self) {}
}

const EXCEPTIONS: [&str; 32] = [
    "divide error", "debug", "NMI", "breakpoint", "overflow", "bound range", "invalid opcode", "device not available",
    "double fault", "coprocessor segment overrun", "invalid TSS", "segment not present", "stack fault",
    "general protection", "page fault", "reserved", "x87 floating point", "alignment check", "machine check",
    "SIMD floating point", "virtualization", "control protection", "reserved", "reserved", "reserved", "reserved",
    "reserved", "reserved", "hypervisor injection", "VMM communication", "security", "reserved",
];

/// Set by an error-code stub (build.rs) when the CPU pushed no error code: the vector came from a device or IPI.
const EXTERNAL: u64 = 1 << 8;
static STRAY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// A device wrote an MSI (or a CPU sent an IPI) with a vector the CPU reserves for exceptions. The local APIC
/// accepted it like any interrupt, so it takes an EOI; it is never treated as the exception.
fn stray(vector: u8) {
    let n = STRAY.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        println!("cpu{}: interrupt on exception vector {vector} ignored ({n} so far)", cpu::index());
    }
    apic::eoi();
}

/// Whether an NMI came from the platform: system control port B (0x61) bit 7 (SERR: a memory or PCI error) or bit 6
/// (IOCHK). Neither is set for an NMI sent from outside on purpose (QEMU's monitor `nmi`).
fn nmi_has_reason() -> bool {
    // SAFETY: reading port B has no side effects.
    let b: u8 = unsafe { x86_64::instructions::port::Port::new(0x61).read() };
    b & 0xc0 != 0
}

#[unsafe(no_mangle)]
extern "C" fn isr_dispatch(f: &mut Frame) {
    let from_user = f.cs & 3 != 0;
    match f.vector as u8 {
        v if f.vector & EXTERNAL != 0 => stray(v),
        v @ 16..32 if apic::in_service(v) => stray(v),
        // An audit NMI that found the kernel: touch nothing (GS may still be the user's) and let it try again.
        #[cfg(feature = "audit-test")]
        2 if !from_user && AUDIT_NMI.compare_exchange(1, 3, Ordering::AcqRel, Ordering::Acquire).is_ok() => return,
        // Not the program's doing. Return at once: this runs on the NMI stack, where nothing may switch threads, and
        // the line is queued, not printed: printing waits for the console, which another CPU may hold for tens of ms.
        2 if from_user => {
            #[cfg(feature = "audit-test")]
            let audit = AUDIT_NMI.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire).is_ok();
            #[cfg(not(feature = "audit-test"))]
            let audit = false;
            crate::log_ring::queued_kernel_line(format_args!("cpu{}: NMI in user mode at {:#x}", cpu::index(), f.rip));
            // One from outside with no hardware reason (not the audit's): an idle CPU logs the blocked threads.
            if !audit && !nmi_has_reason() {
                sched::DUMP_REQUESTED.store(true, core::sync::atomic::Ordering::Release);
            }
            return;
        }
        // From outside, landing in the kernel, with no hardware reason (QEMU's monitor `nmi` on a machine that stopped
        // making progress): an idle CPU logs the blocked threads. Nothing else here, and no thread switch after it: GS
        // may still be the user's, and this is the NMI stack. A memory, PCI or I/O check error stays fatal.
        2 if !nmi_has_reason() => {
            sched::DUMP_REQUESTED.store(true, core::sync::atomic::Ordering::Release);
            return;
        }
        18 => machine_check(f),
        14 if from_user && sched::current_process().aspace.fault(x86_64::registers::control::Cr2::read_raw(), f.error) => {}
        v @ 0..32 if from_user => user_fault(f, EXCEPTIONS[v as usize]),
        v @ 0..32 => fatal(f, EXCEPTIONS[v as usize]),
        TIMER => {
            apic::TIMER_IRQS[cpu::index() as usize].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            apic::timer_fired();
            apic::eoi();
            sched::timer_interrupt();
        }
        IRQ_DRAIN => {
            crate::irq::drain_retirements();
            apic::eoi();
        }
        RESCHED => {
            apic::eoi();
            crate::barrier::acknowledge();
            sched::request_resched();
        }
        SHOOTDOWN => {
            apic::eoi();
            crate::paging::serve_shootdown();
        }
        IOMMU_FAULT => {
            crate::iommu::fault_interrupt();
            apic::eoi();
        }
        IPI_TEST => {
            smp::ipi_received();
            apic::eoi();
        }
        PM_PARK => {
            apic::eoi();
            crate::pm::park_ipi(from_user);
        }
        APIC_ERROR => {
            println!("cpu{}: local APIC error {:#x}", cpu::index(), apic::error_status());
            apic::eoi();
        }
        // Spurious interrupts take no EOI.
        SPURIOUS => {}
        v => {
            if !crate::irq::dispatch(v) {
                println!("cpu{}: unexpected interrupt {:#x}", cpu::index(), v);
            }
            apic::eoi();
        }
    }
    // Reset also enables interrupts during its final delay. It is still kernel work: only the idle thread may
    // switch away from a kernel-mode interrupt, not an arbitrary interrupted syscall or shutdown path.
    if from_user {
        crate::trap::return_to_user(f);
    } else if sched::current().process.is_none() {
        sched::preempt_point();
    }
}

/// Audit NMI to another CPU: 0 none, 1 sent, 2 taken in user mode, 3 taken in the kernel.
#[cfg(feature = "audit-test")]
static AUDIT_NMI: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Sends an NMI to `t`'s CPU and says where it was taken (2 user mode, 3 kernel, 1 not seen in 100 ms).
#[cfg(feature = "audit-test")]
pub fn audit_nmi(t: &crate::sched::Thread) -> u64 {
    if t.cpu_index() == cpu::index() || AUDIT_NMI.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return 0;
    }
    apic::send_ipi(cpu::APIC_IDS[t.cpu_index() as usize].load(Ordering::Acquire), apic::ICR_NMI);
    let end = crate::time::now_ns() + 100_000_000;
    while AUDIT_NMI.load(Ordering::Acquire) == 1 && crate::time::now_ns() < end {
        core::hint::spin_loop();
    }
    AUDIT_NMI.swap(0, Ordering::AcqRel) as u64
}

/// An exception in user mode ends the process.
fn user_fault(f: &mut Frame, name: &str) {
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    let p = sched::current_process();
    if crate::supervisor::fault(f, cr2) { return; }
    println!(
        "{}: {} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}, rsp {:#x}: process killed",
        p.name, name, f.vector, f.error, f.rip, cr2, f.rsp
    );
    crate::crash::user_fault(f, cr2, name, "process killed");
    p.kill(-(f.vector as i64) - 1000);
}

/// Logs every bank holding an error, then stops the kernel: the hardware state can't be trusted.
fn machine_check(f: &Frame) -> ! {
    const MCG_CAP: u32 = 0x179;
    const MCG_STATUS: u32 = 0x17a;
    const MC0_STATUS: u32 = 0x401;
    crate::log::emergency(format_args!(
        "cpu{}: machine check at {:#x} (cs {:#x}), MCG_STATUS {:#x}",
        cpu::index(), f.rip, f.cs, cpu::rdmsr(MCG_STATUS)
    ));
    let banks = cpu::rdmsr(MCG_CAP) & 0xff;
    for bank in 0..banks as u32 {
        let status = cpu::rdmsr(MC0_STATUS + 4 * bank);
        if status >> 63 == 0 {
            continue;
        }
        let addr = if status >> 58 & 1 != 0 { cpu::rdmsr(MC0_STATUS + 4 * bank + 1) } else { 0 };
        let misc = if status >> 59 & 1 != 0 { cpu::rdmsr(MC0_STATUS + 4 * bank + 2) } else { 0 };
        crate::log::emergency(format_args!("  bank {bank}: status {status:#018x} addr {addr:#x} misc {misc:#x}"));
    }
    panic!("machine check on cpu {}", cpu::index())
}

/// Sends this CPU fixed IPIs on exception vectors, with and without a CPU error code; each must be taken as an
/// interrupt and acknowledged.
#[cfg(feature = "audit-test")]
pub fn audit_stray_vectors() {
    use core::sync::atomic::Ordering;
    for vector in [17u8, 19, 30] {
        let before = STRAY.load(Ordering::Relaxed);
        apic::send_ipi(apic::id(), vector as u64);
        let end = crate::time::now_ns() + 100_000_000;
        x86_64::instructions::interrupts::enable();
        while STRAY.load(Ordering::Relaxed) == before && crate::time::now_ns() < end {
            core::hint::spin_loop();
        }
        x86_64::instructions::interrupts::disable();
        assert_eq!(STRAY.load(Ordering::Relaxed), before + 1, "IPI on exception vector {vector} not handled");
        assert!(!apic::in_service(vector), "exception vector {vector} left in service");
    }
    println!("interrupts: IPIs on exception vectors 17, 19 and 30 acknowledged and ignored");
}

fn fatal(f: &Frame, name: &str) -> ! {
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    crate::log::emergency(format_args!(
        "cpu{}: {} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}, rsp {:#x}, rflags {:#x}\n  \
         rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rbp {:#x}\n  \
         r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
        cpu::index(), name, f.vector, f.error, f.rip, cr2, f.rsp, f.rflags,
        f.rax, f.rbx, f.rcx, f.rdx, f.rsi, f.rdi, f.rbp, f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15
    ));
    crate::power::off(false)
}
