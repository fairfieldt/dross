//! The two pieces of hardware access this crate needs, and nothing more.
//!
//! A userspace IPA owner maps its registers and shares one DMA arena with the
//! kernel; this crate never picks an address, never maps anything and never
//! touches a clock. The service that owns the device supplies both.

/// A mapped register window: the IPA registers or the GSI registers.
pub trait Regs {
    /// Read a 32-bit register at `offset` in the window.
    fn read(&mut self, offset: u32) -> u32;
    /// Write a 32-bit register at `offset` in the window.
    fn write(&mut self, offset: u32, value: u32);
}

/// The IPA's local, IPA-resident memory window (`ipa-shared`, 0x01e47000 +
/// 0x2000). Canaries live there and the driver reads and writes them; the IPA
/// itself reads and writes the regions through its own pipeline.
pub trait Mem {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
}

/// Bounded waiting for hardware commands.
///
/// There is no clock in this crate: the service supplies a delay and the crate
/// bounds every wait by a count of microseconds it asks for, so a command that
/// never completes ends in [`crate::Error::Timeout`] instead of a hang. Linux
/// bounds the same waits at 50 ms (`gsi.c` L91, `GSI_CMD_TIMEOUT`).
pub trait Delay {
    /// Ask the platform to wait at least `micros` microseconds.
    fn delay_us(&mut self, micros: u32);
}
