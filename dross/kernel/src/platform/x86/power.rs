//! Ending a run: under QEMU, its debug-exit device (`qemu.rs`); on hardware, a platform reset through the FADT's
//! reset register after a second (so ethd's network log can send the last lines), which on a test machine returns
//! to Linux (dross is booted once with `grub-reboot`).

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::instructions::port::Port;

/// The FADT reset register if it is an I/O port: port << 8 | value.
static RESET: AtomicU64 = AtomicU64::new(0);

pub fn set_reset(port: u16, value: u8) {
    RESET.store((port as u64) << 8 | value as u64, Ordering::Relaxed);
}

/// Ends the run, which passed if `ok`.
pub fn off(ok: bool) -> ! {
    end(if ok { "done" } else { "failed" }, ok, 1000)
}

/// The reason the firmware gets with the next `reset` (`dross_abi::restart`): nothing here can carry one.
pub fn set_restart_reason(reason: u64) -> Result<(), dross_abi::Error> {
    if reason == dross_abi::restart::NORMAL { Ok(()) } else { Err(dross_abi::Error::NotSupported) }
}

/// Restarts the machine for the supervisor.
pub fn reset() -> ! {
    end("supervisor reset", true, 300)
}

/// Resets the machine after `delay_ms` (or ends QEMU with `success`).
fn end(why: &str, success: bool, delay_ms: u64) -> ! {
    if crate::cpu::Features::detect().hypervisor {
        crate::qemu::debug_exit(success);
    }
    let r = RESET.load(Ordering::Relaxed);
    if r != 0 {
        crate::log::emergency(format_args!("resetting in {delay_ms} ms ({why})"));
        x86_64::instructions::interrupts::enable();
        crate::time::delay_us(delay_ms * 1000);
        x86_64::instructions::interrupts::disable();
        // SAFETY: the reset register the firmware describes; this ends everything.
        unsafe { Port::<u8>::new((r >> 8) as u16).write(r as u8) };
    }
    crate::cpu::halt_forever()
}
