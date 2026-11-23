// SPDX-License-Identifier: GPL-2.0-only
//! Owner-side amplifier sequencing. A platform cutoff owns reset and expiry
//! independently of this state machine and the I2C owner.
use crate::{Error, Result, max98927, speaker_bus::Amp, tfa9894};
use qcom_geni::I2c;

/// The native cutoff must retain this guarantee after the caller disappears.
/// The model backend implements it for protocol tests. Physical qualification
/// uses the existing kernel-owned reset hold and no I2C adapter.
pub trait Cutoff {
    /// Check a live, independent, prearmed cutoff before enabling.
    fn armed(&self) -> Result<()>;
    /// Assert the model's reset and check readback, independent of I2C.
    fn reset(&mut self) -> Result<()>;
    /// MAX98927 power-up wait, bounded by the independent cutoff.
    fn settle(&mut self, wait_us: u64) -> Result<()>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Cold,
    Muted,
    Active,
    Stopped,
}

pub struct Codec {
    amp: Amp,
    state: State,
}

impl Codec {
    pub fn new(amp: Amp) -> Self {
        Self { amp, state: State::Cold }
    }

    /// Muted initialization and readback, with the model's qualified gain
    /// and no feedback. Failure immediately invokes independent reset.
    pub fn prepare(&mut self, bus: &mut impl I2c, cutoff: &mut impl Cutoff) -> Result<u16> {
        if self.state != State::Cold {
            return Err(Error::Busy);
        }
        let result = cutoff.armed().and_then(|()| match self.amp {
            Amp::Max98927 => max98927::prepare_tone(bus).map(u16::from),
            Amp::Tfa9894 => tfa9894::prepare_bypass(bus),
        });
        match result.and_then(|revision| cutoff.armed().map(|()| revision)) {
            Ok(revision) => {
                self.state = State::Muted;
                Ok(revision)
            }
            Err(error) => {
                self.reset(cutoff)?;
                Err(error)
            }
        }
    }

    /// Invoke only after APR RUN is acknowledged.
    pub fn enable(&mut self, bus: &mut impl I2c, cutoff: &mut impl Cutoff) -> Result<()> {
        if self.state != State::Muted {
            return Err(Error::Busy);
        }
        let result = cutoff.armed().and_then(|()| match self.amp {
            Amp::Max98927 => {
                max98927::enable(bus)?;
                cutoff.settle(10_000)?;
                max98927::enabled(bus)
            }
            Amp::Tfa9894 => tfa9894::enable(bus).map(|_| ()),
        });
        match result.and_then(|()| cutoff.armed()) {
            Ok(()) => {
                self.state = State::Active;
                Ok(())
            }
            Err(error) => {
                self.reset(cutoff)?;
                Err(error)
            }
        }
    }

    /// Mute the codec over I2C, then assert reset even if I2C fails.
    pub fn stop(&mut self, bus: &mut impl I2c, cutoff: &mut impl Cutoff) -> Result<()> {
        let i2c = if matches!(self.state, State::Active | State::Muted) {
            match self.amp {
                Amp::Max98927 => max98927::disable(bus),
                Amp::Tfa9894 => tfa9894::disable(bus),
            }
        } else {
            Ok(())
        };
        self.reset(cutoff)?;
        i2c
    }

    fn reset(&mut self, cutoff: &mut impl Cutoff) -> Result<()> {
        self.state = State::Stopped;
        cutoff.reset()
    }
}
