// SPDX-License-Identifier: GPL-2.0-only
//! Native register adapter over the existing bounded GENI FIFO engine.
//! Resource acquisition stays with the single kernel platform owner.
use crate::{Result, max98927::Amplifier};
use core::mem::ManuallyDrop;
use qcom_geni::{Registers, Result as GeniResult};
struct HeldRegisters<R: Registers, P> {
    registers: ManuallyDrop<R>,
    _owners: ManuallyDrop<P>,
}
impl<R: Registers, P> Registers for HeldRegisters<R, P> {
    fn read32(&self, offset: u32) -> GeniResult<u32> {
        self.registers.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> GeniResult<()> {
        self.registers.write32(offset, value)
    }
    fn now_us(&self) -> u64 {
        self.registers.now_us()
    }
    fn pause(&mut self) {
        self.registers.pause()
    }
}
/// Opaque adapter retains real register and platform owners before the first
/// GENI setup write, even if engine admission or a later I2C transaction fails.
pub struct NativeAmplifier<R: Registers, P> {
    amplifier: Amplifier<qcom_geni::i2c::Controller<HeldRegisters<R, P>>, ()>,
}
impl<R: Registers, P> NativeAmplifier<R, P> {
    /// # Safety
    /// Actual board admission must match GENI4 0x890000+0x4000, exclusive
    /// source-qualified 19.2MHz SE/wrapper clocks, GPIO89/90 qup4 pinmux,
    /// amplifier supplies and deasserted resetGPIO69. `owners` must retain
    /// those acknowledged resources until reset. No such platform profile is
    /// currently published; callers must fail closed until it exists.
    pub unsafe fn from_platform_owner(registers: R, owners: P) -> Result<Self> {
        let held = HeldRegisters { registers: ManuallyDrop::new(registers), _owners: ManuallyDrop::new(owners) };
        let bus = qcom_geni::i2c::Controller::attach_powered(held, 19_200_000)?;
        // SAFETY: ownership contract above is retained inside the bus itself.
        let amplifier = unsafe { Amplifier::from_powered_geni(bus, ()) };
        Ok(Self { amplifier })
    }
    pub fn inspect(&mut self) -> Result<crate::max98927::Identity> {
        self.amplifier.inspect()
    }
    pub fn configure_muted_48k16(&mut self) -> Result<()> {
        self.amplifier.configure_muted_48k16()
    }
    pub fn state(&self) -> crate::max98927::State {
        self.amplifier.state()
    }
}
