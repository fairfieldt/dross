//! Ending a run: under QEMU, its debug-exit device (`qemu.rs`); on hardware, a platform reset through the FADT's
//! reset register after a second (so ethd's network log can send the last lines), which on a test machine returns
//! to Linux (dross is booted once with `grub-reboot`).
//!
//! Powering off (`soft_off`) is ACPI S5: the DSDT's `\_S5` sleep types written with SLP_EN to the FADT's PM1a and
//! PM1b control ports, after the log is out. A machine whose firmware doesn't describe them resets instead.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::instructions::port::Port;

/// The FADT reset register if it is an I/O port: port << 8 | value.
static RESET: AtomicU64 = AtomicU64::new(0);

pub fn set_reset(port: u16, value: u8) {
    RESET.store((port as u64) << 8 | value as u64, Ordering::Relaxed);
}

/// S5's PM1 control writes, if the firmware describes them: PM1a port in bits 0-15, PM1b port (0 for none) in
/// 16-31, SLP_TYPa in 32-39, SLP_TYPb in 40-47, and bit 63 set.
static SOFT_OFF: AtomicU64 = AtomicU64::new(0);
const SLP_TYP_SHIFT: u16 = 10;
const SLP_TYP_MASK: u16 = 7 << SLP_TYP_SHIFT;
const SLP_EN: u16 = 1 << 13;

pub fn set_soft_off(pm1a: u16, pm1b: u16, type_a: u8, type_b: u8) {
    if pm1a != 0 {
        let value = 1 << 63 | (type_b as u64) << 40 | (type_a as u64) << 32 | (pm1b as u64) << 16 | pm1a as u64;
        SOFT_OFF.store(value, Ordering::Relaxed);
    }
}

/// Powers the machine off (ACPI S5) once the log is out; where S5 isn't described, or the machine is still running
/// a second after it, resets as `off` does.
pub fn soft_off() -> ! {
    let s5 = SOFT_OFF.load(Ordering::Relaxed);
    if s5 == 0 && !crate::cpu::Features::detect().hypervisor {
        crate::log::emergency(format_args!("power off: no ACPI S5 described; resetting instead"));
        end("power off", true, 1000);
    }
    if s5 != 0 {
        crate::log::emergency(format_args!("power off: ACPI S5"));
        crate::log_ring::finish();
        // A second for a network log's last lines, as `end` allows.
        x86_64::instructions::interrupts::enable();
        crate::time::delay_us(1_000_000);
        x86_64::instructions::interrupts::disable();
        let ports = [(s5 as u16, (s5 >> 32) as u8), ((s5 >> 16) as u16, (s5 >> 40) as u8)];
        // SAFETY: the PM1 control ports and sleep types the firmware describes; this ends everything. SLP_TYP is set
        // first, then SLP_EN with it, as ACPI orders the writes; PM1b (if any) with PM1a.
        unsafe {
            core::arch::asm!("wbinvd", options(nostack));
            for (port, kind) in ports.into_iter().filter(|(port, _)| *port != 0) {
                let mut control = Port::<u16>::new(port);
                let value = (control.read() & !(SLP_TYP_MASK | SLP_EN)) | ((kind as u16) << SLP_TYP_SHIFT & SLP_TYP_MASK);
                control.write(value);
            }
            for (port, kind) in ports.into_iter().filter(|(port, _)| *port != 0) {
                let mut control = Port::<u16>::new(port);
                let value = (control.read() & !(SLP_TYP_MASK | SLP_EN)) | ((kind as u16) << SLP_TYP_SHIFT & SLP_TYP_MASK);
                control.write(value | SLP_EN);
            }
        }
        crate::time::delay_us(1_000_000);
        crate::log::emergency(format_args!("power off: still running a second after S5; resetting"));
    }
    end("power off", true, 0)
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
    crate::log_ring::finish();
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
