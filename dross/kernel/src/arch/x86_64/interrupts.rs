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

const EXCEPTIONS: [&str; 32] = [
    "divide error", "debug", "NMI", "breakpoint", "overflow", "bound range", "invalid opcode", "device not available",
    "double fault", "coprocessor segment overrun", "invalid TSS", "segment not present", "stack fault",
    "general protection", "page fault", "reserved", "x87 floating point", "alignment check", "machine check",
    "SIMD floating point", "virtualization", "control protection", "reserved", "reserved", "reserved", "reserved",
    "reserved", "reserved", "hypervisor injection", "VMM communication", "security", "reserved",
];

#[unsafe(no_mangle)]
extern "C" fn isr_dispatch(f: &mut Frame) {
    let from_user = f.cs & 3 != 0;
    match f.vector as u8 {
        // An audit NMI that found the kernel: touch nothing (GS may still be the user's) and let it try again.
        #[cfg(feature = "audit-test")]
        2 if !from_user && AUDIT_NMI.compare_exchange(1, 3, Ordering::AcqRel, Ordering::Acquire).is_ok() => return,
        // Not the program's doing. Return at once: this runs on the NMI stack, where nothing may switch threads.
        2 if from_user => {
            #[cfg(feature = "audit-test")]
            let _ = AUDIT_NMI.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire);
            println!("cpu{}: NMI in user mode at {:#x}", cpu::index(), f.rip);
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
    // Only interrupts that arrive in user mode or in the idle loop (the kernel runs with interrupts off) get here,
    // so switching threads is safe.
    sched::preempt_point();
    if from_user {
        crate::supervisor::user_return(f);
        crate::syscall::complete();
    }
}

/// Audit NMI to another CPU: 0 none, 1 sent, 2 taken in user mode, 3 taken in the kernel.
#[cfg(feature = "audit-test")]
static AUDIT_NMI: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Sends an NMI to `t`'s CPU and says where it was taken (2 user mode, 3 kernel, 1 not seen in 100 ms).
#[cfg(feature = "audit-test")]
pub fn audit_nmi(t: &crate::sched::Thread) -> u64 {
    if t.cpu == cpu::index() || AUDIT_NMI.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return 0;
    }
    apic::send_ipi(cpu::APIC_IDS[t.cpu as usize].load(Ordering::Acquire), apic::ICR_NMI);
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

fn fatal(f: &Frame, name: &str) -> ! {
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    crate::log::emergency(format_args!(
        "cpu{}: {} (vector {}, error {:#x}) at {:#x}, cr2 {:#x}, rsp {:#x}, rflags {:#x}\n  \
         rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} rbp {:#x}\n  \
         r8 {:#x} r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x} r13 {:#x} r14 {:#x} r15 {:#x}",
        cpu::index(), name, f.vector, f.error, f.rip, cr2, f.rsp, f.rflags,
        f.rax, f.rbx, f.rcx, f.rdx, f.rsi, f.rdi, f.rbp, f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15
    ));
    crate::qemu::exit(false)
}
