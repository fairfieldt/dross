//! What common code needs from a trapped user context, and the one path every architecture's system calls and
//! returns to user mode take. Each architecture's `interrupts.rs` saves its `Frame`, decodes the trap and calls in
//! here; it implements `UserFrame` for that frame.
use core::sync::atomic::Ordering;

use crate::interrupts::Frame;

/// A user context saved by a trap.
pub trait UserFrame {
    /// The system call number register.
    fn syscall_number(&self) -> u64;
    /// The six argument registers.
    fn syscall_args(&self) -> [u64; 6];
    /// Where the user was: its program counter and stack pointer.
    fn user_pc_sp(&self) -> (u64, u64);
    /// The frame pointer and the link register (0 on x86, which keeps return addresses on the stack), for a crash
    /// report's frame-pointer walk (`crash::user_fault`).
    fn frame_link(&self) -> (u64, u64);
    /// Every general register by its architectural name, for a crash report.
    fn general_registers(&self, each: &mut dyn FnMut(&'static str, u64));
    /// A native call's two result registers: status (0 or a negative `Error`), then value.
    fn set_native_result(&mut self, status: u64, value: u64);
    /// A forwarded call's one result register.
    fn return_value(&self) -> u64;
    fn set_return_value(&mut self, value: u64);
    /// Keeps the number a forwarded call came in with, which its result may overwrite: in the serialized frame
    /// (x86's error word, RISC-V's cause) or, on AArch64, whose result register isn't the number register and
    /// whose frame has no spare serialized word, in the private cause word.
    fn save_original_syscall(&mut self);
    fn original_syscall_number(&self) -> u64;
    /// The architecture's number for a fault (x86 vector, RISC-V scause, AArch64 ESR_EL1) and its detail (x86
    /// error code, RISC-V stval, AArch64 ESR_EL1's ISS), for a supervisor.
    fn fault_number(&self) -> u64;
    fn fault_error(&self) -> u64;
    /// The thread pointer the user had at the trap.
    fn user_tls(&self) -> u64;
    /// Gives the user a thread pointer set while it was in the kernel.
    fn return_tls(&mut self);
}

/// A system call from user mode: forwarded to the process's supervisor, or run natively.
pub fn handle_syscall(f: &mut Frame) {
    #[cfg(all(feature="cold-progress-fixture",target_arch="aarch64"))]
    crate::board::pcie_dma::progress_fixture::svc();
    let number = f.syscall_number();
    crate::cpu::this().sched.last_syscall.store(number, Ordering::Relaxed);
    // What this thread is doing, for a dump of blocked threads (sched::dump_blocked). The thread's reference is let go
    // at once: an exit never comes back here, and one kept across the call would keep the dead thread (its stack and
    // its account's charge) for good.
    {
        let me = crate::sched::current();
        me.syscall.store(number.wrapping_add(1), Ordering::Relaxed);
        me.syscall_arg.store(f.syscall_args()[0], Ordering::Relaxed);
        let (pc, sp) = f.user_pc_sp();
        me.syscall_pc.store(pc, Ordering::Relaxed);
        me.syscall_sp.store(sp, Ordering::Relaxed);
    }
    let forwarded = if number & dross_abi::NATIVE == 0 {
        crate::supervisor::syscall(f)
    } else {
        None
    };
    if let Some(value) = forwarded {
        f.set_return_value(value);
    } else {
        let (status, value) = match crate::syscall::dispatch(number & !dross_abi::NATIVE, f.syscall_args()) {
            Ok(value) => (0, value),
            Err(e) => (e as i64 as u64, 0),
        };
        f.set_native_result(status, value);
    }
    crate::sched::current().syscall.store(0, Ordering::Relaxed);
}

/// Everything between a trap from user mode and going back there.
pub fn return_to_user(f: &mut Frame) {
    crate::watch::beat();
    crate::supervisor::user_return(f);
    crate::syscall::complete();
    f.return_tls();
}
