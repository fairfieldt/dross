use core::arch::{asm, global_asm};
pub const RESCHED: u8 = 1;
pub const SHOOTDOWN: u8 = 2;
#[repr(C)]
pub struct Frame {
    pub x: [u64; 32],
    pub pc: u64,
    pub status: u64,
    pub cause: u64,
}
global_asm!(include_str!("trap.S"));
#[unsafe(no_mangle)]
extern "C" fn rv_trap(f: &mut Frame) {
    let user = f.status & (1 << 8) == 0;
    match f.cause {
        0x8000_0000_0000_0009 => crate::irq::dispatch(),
        0x8000_0000_0000_0005 => {
            crate::apic::timer_disarm();
            crate::sched::timer_interrupt();
        }
        0x8000_0000_0000_0001 => {
            unsafe {
                asm!("csrci sip, 2");
            }
            crate::sched::request_resched();
        }
        8 if user => {
            f.pc += 4;
            let nr = f.x[17];
            let result = if nr & dross_abi::NATIVE != 0 {
                crate::syscall::dispatch(
                    nr & !dross_abi::NATIVE,
                    [f.x[10], f.x[11], f.x[12], f.x[13], f.x[14], f.x[15]],
                )
            } else {
                Err(dross_abi::Error::BadSyscall)
            };
            match result {
                Ok(v) => {
                    f.x[10] = 0;
                    f.x[11] = v;
                }
                Err(e) => {
                    f.x[10] = e as i64 as u64;
                    f.x[11] = 0;
                }
            }
        }
        _ if user => {
            let value: u64;
            unsafe {
                asm!("csrr {}, stval",out(reg) value);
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
        crate::syscall::complete();
    } else {
        crate::sched::preempt_point();
    }
}
