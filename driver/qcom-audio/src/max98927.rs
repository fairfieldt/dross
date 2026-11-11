// SPDX-License-Identifier: GPL-2.0-only
//! Actual stock MAX98927L register transport: 16-bit BE address, 8-bit value.
//! Only identity, inherited enable-state reads and muted serial-format setup.
//! No reset, global/amp enable, gain, boost, DSM or calibration writes.
use crate::{Error, Result};
use core::mem::ManuallyDrop;
use qcom_geni::I2c;
pub const ADDRESS: u8 = 0x3a;
pub const RESET_GPIO: u32 = 69;
const REVISION: u16 = 0x01ff;
const GLOBAL: u16 = 0x00ff;
const AMPLIFIER: u16 = 0x003a;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub revision: u8,
    pub global_enabled: bool,
    pub amplifier_enabled: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    New,
    Inspected,
    SerialConfiguredMuted,
    Uncertain,
}
pub struct Amplifier<I: I2c, P> {
    bus: ManuallyDrop<I>,
    _owners: ManuallyDrop<P>,
    state: State,
}
impl<I: I2c, P> Amplifier<I, P> {
    /// # Safety
    /// The caller must own the real exclusive GENI4 powered bus, wrapper/SE
    /// clocks and pins, amp supplies and deasserted GPIO69 reset. The owners
    /// must remain valid until reset; they are deliberately never dropped here.
    /// Source-qualified board admission must establish MAX98927L@3a. There is
    /// no constructor from a bootstrap "powered" boolean or raw physical PA.
    pub unsafe fn from_powered_geni(bus: I, owners: P) -> Self {
        Self { bus: ManuallyDrop::new(bus), _owners: ManuallyDrop::new(owners), state: State::New }
    }
    pub fn state(&self) -> State {
        self.state
    }
    fn fail<T>(&mut self, e: Error) -> Result<T> {
        self.state = State::Uncertain;
        Err(e)
    }
    fn read(&mut self, register: u16) -> Result<u8> {
        if self.state == State::Uncertain {
            return Err(Error::Poisoned);
        }
        let mut value = [0];
        if let Err(e) = self.bus.write_read(ADDRESS, &register.to_be_bytes(), &mut value) {
            return self.fail(e.into());
        }
        Ok(value[0])
    }
    fn disabled(&mut self) -> Result<()> {
        if self.read(GLOBAL)? & 1 != 0 || self.read(AMPLIFIER)? & 1 != 0 {
            return self.fail(Error::Active);
        }
        Ok(())
    }
    /// A successful register read is inventory, not a cryptographic device ID.
    /// Both Linux and stock log any readable revision without a whitelist.
    pub fn inspect(&mut self) -> Result<Identity> {
        let revision = self.read(REVISION)?;
        let global_enabled = self.read(GLOBAL)? & 1 != 0;
        let amplifier_enabled = self.read(AMPLIFIER)? & 1 != 0;
        if self.state == State::New {
            self.state = State::Inspected;
        }
        Ok(Identity { revision, global_enabled, amplifier_enabled })
    }
    fn update_serial(&mut self, register: u16, mask: u8, value: u8) -> Result<()> {
        // Private allowlist: no caller-supplied arbitrary register or mask.
        if !matches!((register, mask), (0x20, 0xfc) | (0x21, 3) | (0x22, 15) | (0x23, 15) | (0x24, 0xf0))
            || value & !mask != 0
        {
            return self.fail(Error::Invalid);
        }
        self.disabled()?;
        let old = self.read(register)?;
        let desired = (old & !mask) | value;
        if old != desired {
            let [hi, lo] = register.to_be_bytes();
            if let Err(e) = self.bus.write(ADDRESS, &[hi, lo, desired]) {
                return self.fail(e.into());
            }
            if self.read(register)? != desired {
                return self.fail(Error::Readback);
            }
        }
        self.disabled()
    }
    /// R11 hw_params/set_fmt/set_clock intersection: 48kHz, two16-bit I2S
    /// slots, normal polarity, amp slave, BCLK/LRCLK32. This configures no
    /// sample source, speaker mixer, power stage or measurement/calibration.
    pub fn configure_muted_48k16(&mut self) -> Result<()> {
        if self.state != State::Inspected {
            return Err(Error::Invalid);
        }
        self.disabled()?;
        self.update_serial(0x20, 0xfc, 0x40)?;
        self.update_serial(0x21, 0x03, 0)?;
        self.update_serial(0x22, 0x0f, 2)?;
        self.update_serial(0x23, 0x0f, 8)?;
        self.update_serial(0x24, 0xf0, 0x80)?;
        self.disabled()?;
        self.state = State::SerialConfiguredMuted;
        Ok(())
    }
    /// Playback has no implementation until the shared platform/ADSP owner,
    /// exact route and DSM protection profile are validated on this handset.
    pub fn enable_playback(&mut self) -> Result<()> {
        Err(Error::Unsupported)
    }
}
