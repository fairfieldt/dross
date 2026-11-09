use core::arch::{asm, global_asm};
pub const RESCHED: u8 = 1;
pub const SHOOTDOWN: u8 = 2;
#[repr(C)]
pub struct Frame {
    pub x: [u64; 32],
    pub pc: u64,
    pub status: u64,
    pub cause: u64,
    /// Native trap-owned FP registers followed by FCSR. Never imported from guest bytes.
    _fp_padding: u64,
    pub fp: [u64; 33],
}
const _: () = assert!(core::mem::offset_of!(Frame,fp) == 288);
global_asm!(
    include_str!("trap.S"),
    PANIC_STACK = const core::mem::offset_of!(crate::cpu::PerCpu, panic_stack),
    STACK_LIMIT = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, limit),
    STACK_TOP = const core::mem::offset_of!(crate::cpu::PerCpu, stack) + core::mem::offset_of!(crate::arch::StackBounds, top),
    PANIC_STACK_BYTES = const crate::cpu::PANIC_STACK_PAGES * 4096,
);
/// trap.S found a trap taken in the kernel whose frame wouldn't fit on the stack it runs on: below it, or with the
/// stack pointer above its top.
#[unsafe(no_mangle)]
extern "C" fn rv_kernel_stack_fault(pc: u64, value: u64, sp: u64, cause: u64, above: u64, limit: u64) -> ! {
    let what = if above != 0 { "kernel stack pointer above its stack" } else { "kernel stack overflow" };
    panic!("{what}: sepc {pc:#x} stval {value:#x} sp {sp:#x} limit {limit:#x} scause {cause:#x}")
}
#[unsafe(no_mangle)]
extern "C" fn rv_trap(f: &mut Frame) {
    let user = f.status & (1 << 8) == 0;
    if user { crate::sched::observe_user_tls(f.x[4]); }
    match f.cause {
        0x8000_0000_0000_0009 => crate::irq::dispatch(),
        0x8000_0000_0000_0005 => {
            crate::apic::timer_fired();
            crate::sched::timer_interrupt();
        }
        0x8000_0000_0000_0001 => {
            unsafe {
                asm!("csrci sip, 2");
            }
            crate::barrier::acknowledge();
            crate::sched::request_resched();
        }
        8 if user => {
            f.pc += 4;
            let nr = f.x[17];
            crate::cpu::this().sched.last_syscall.store(nr, core::sync::atomic::Ordering::Relaxed);
            let supervised = crate::sched::current_process().supervisor.lock().is_some();
            if supervised && nr & dross_abi::NATIVE == 0 {
                f.x[10] = crate::supervisor::syscall(f);
            } else {
                match crate::syscall::dispatch(nr & !dross_abi::NATIVE,
                    [f.x[10], f.x[11], f.x[12], f.x[13], f.x[14], f.x[15]]) {
                    Ok(v) => { f.x[10] = 0; f.x[11] = v; }
                    Err(e) => { f.x[10] = e as i64 as u64; f.x[11] = 0; }
                }
            }
        }
        _ if user => {
            let value: u64;
            unsafe {
                asm!("csrr {}, stval",out(reg) value);
            }
            if matches!(f.cause,12|13|15) && crate::paging::fault(value,f.cause) {
                crate::supervisor::user_return(f);
                crate::syscall::complete();
                f.x[4] = crate::sched::return_user_tls(f.x[4]);
                return;
            }
            #[cfg(feature = "audit-test")]
            crate::println!("rv64: user fault cause {} pc {:#x} address {:#x}", f.cause, f.pc, value);
            if crate::supervisor::fault(f,value) {
                crate::supervisor::user_return(f);
                crate::syscall::complete();
                f.x[4] = crate::sched::return_user_tls(f.x[4]);
                return;
            }
            crate::println!(
                "fault: {} cause {} pc {:#x} address {:#x}",
                crate::sched::current_process().name,
                f.cause,
                f.pc,
                value
            );
            crate::sched::current_process().kill(-1);
        }
        _ => {
            let value: u64;
            unsafe {
                asm!("csrr {}, stval",out(reg) value);
            }
            panic!(
                "supervisor trap {} pc {:#x} stval {:#x}",
                f.cause, f.pc, value
            );
        }
    }
    if user {
        crate::supervisor::user_return(f);
        crate::syscall::complete();
        f.x[4] = crate::sched::return_user_tls(f.x[4]);
    } else {
        crate::sched::preempt_point();
    }
}
