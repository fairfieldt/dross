//! QEMU Quadra 800 clean power-off signal and end-of-run handling.
//!
//! The VIA2 6522's port B bit 2 is the board's clean power-off handshake: a write that makes bit 2 an output
//! (`DDRB & 0x04 != 0`) and drives it low (`PRB & 0x04 == 0`) tells QEMU's q800 machine to shut down, and the VAIO
//! runtime's stage-2 VIA2 handler to run its RTC S4 cold stop. `PRB` is at `0x5000_2000` and `DDRB` at
//! `0x5000_2400` (the 6522 register stride is `0x200`); both lie in the supervisor-only VIA2 window mapped by
//! `paging::init_kernel_space`, which userspace never receives.
//!
//! This handshake is only for a passed, fully drained run. A panic, a nonzero exit, an incomplete storage drain
//! or a reset must never emit it, so `off(false)` and `reset()` only flush the log and halt.

/// Supervisor-owned VIA2 register window (two 4 KiB pages, like VIA1).
pub const VIA2_BASE: u64 = 0x5000_2000;
pub const VIA2_BYTES: u64 = 0x2000;
/// VIA2 port B output register (PRB) and data-direction register B (DDRB).
pub const PRB: u64 = VIA2_BASE;
pub const DDRB: u64 = VIA2_BASE + 0x400;
/// Port B bit 2: configured as an output, then driven low for the clean power-off handshake.
pub const POWER_BIT: u8 = 1 << 2;

/// Register access behind the clean-shutdown handshake, so its exact write order and bit preservation can be
/// checked by a host test with a pure mock.
pub trait Registers {
    fn read(&mut self, address: u64) -> u8;
    fn write(&mut self, address: u64, value: u8);
}

/// Signals a clean power-off: make port B bit 2 an output in DDRB first, then clear it in PRB, preserving every
/// other bit at both registers. The 68040 mapping is cache-inhibited and serialized, so the two writes reach the
/// VIA in this order before the machine stops.
pub fn signal_clean_shutdown<R: Registers>(registers: &mut R) {
    let direction = registers.read(DDRB);
    registers.write(DDRB, direction | POWER_BIT);
    let port = registers.read(PRB);
    registers.write(PRB, port & !POWER_BIT);
}

/// Volatile access to the fixed supervisor VIA2 pages.
pub struct Mmio;

impl Registers for Mmio {
    fn read(&mut self, address: u64) -> u8 {
        // SAFETY: paging::init_kernel_space maps the VIA2 window cache-inhibited in the supervisor root, and only
        // off(true)'s clean path calls this after boot.
        unsafe { (address as *const u8).read_volatile() }
    }
    fn write(&mut self, address: u64, value: u8) {
        // SAFETY: as for `read`.
        unsafe { (address as *mut u8).write_volatile(value) }
    }
}

pub fn set_restart_reason(_: u64) -> Result<(), dross_abi::Error> {
    Err(dross_abi::Error::NotSupported)
}

/// Restarts the machine for the supervisor. No boot/firmware work provides a restart line here, and a reset must
/// never look like the clean power-off handshake: flush the log, say so, and halt.
pub fn reset() -> ! {
    crate::log_ring::finish();
    crate::println!("q800: restart unavailable; halted without a clean power-off signal");
    crate::cpu::halt_forever()
}

/// Ends the run, which passed if `ok`. Only a passed run signals the clean power-off handshake; every other caller
/// (panic, failed exit, incomplete storage drain) flushes its log and halts without touching VIA2.
pub fn off_with<R: Registers>(ok: bool, registers: &mut R) -> ! {
    crate::log_ring::finish();
    if ok {
        signal_clean_shutdown(registers);
    }
    crate::cpu::halt_forever()
}

/// Ends a run, which passed if `ok`; a failed run never signals clean shutdown.
pub fn off(ok: bool) -> ! {
    let mut registers = Mmio;
    off_with(ok, &mut registers)
}

/// A clean power-off request (the SYSTEM_EXIT clean path only).
pub fn soft_off() -> ! {
    let mut registers = Mmio;
    soft_off_with(&mut registers)
}

/// Clean power-off through an injected register interface, for host checks.
pub fn soft_off_with<R: Registers>(registers: &mut R) -> ! {
    off_with(true, registers)
}
