// SPDX-License-Identifier: GPL-2.0-only
//! Model-side gain inputs and staged outputs, replacing upstream's ALSA Mixer.
//! Nothing here opens a device, acknowledges a timer, or enables an amplifier.
use crate::{Error, SPEAKERS, upstream::Globals};
use std::cell::Cell;

pub const NAMES: [&str; SPEAKERS] = [
    "Left Woofer",
    "Right Woofer",
    "Left Tweeter",
    "Right Tweeter",
];

pub struct Ctl {
    // Supplied by the actual trusted owner, using its read-back codec controls.
    // These are model inputs, never a substitute for hardware admission.
    amp_gain_dbv: [f32; SPEAKERS],
    reduction_db: Cell<[f32; SPEAKERS]>,
}
impl Ctl {
    pub fn new(gain_millibel: [i32; SPEAKERS]) -> Result<Self, Error> {
        // A numeric domain bound keeps pow/log math finite. It grants no
        // supported codec range; the actual owner must validate its controls.
        if gain_millibel.iter().any(|g| !(-6000..=6000).contains(g)) {
            return Err(Error::Calibration);
        }
        Ok(Self {
            amp_gain_dbv: gain_millibel.map(|g| g as f32 / 100.0),
            reduction_db: Cell::new([f32::NAN; SPEAKERS]),
        })
    }
    pub fn reductions(&self) -> [f32; SPEAKERS] {
        self.reduction_db.get()
    }
}

pub struct Mixer {
    index: usize,
}
impl Mixer {
    pub fn new(name: &str, _card: &Ctl, globals: &Globals) -> Self {
        assert_eq!(globals.ctl_vsense, "VSENSE Switch");
        assert_eq!(globals.ctl_isense, "ISENSE Switch");
        assert_eq!(globals.ctl_amp_gain, "Amp Gain Volume");
        assert_eq!(globals.ctl_volume, "Speaker Volume");
        Self {
            index: NAMES
                .iter()
                .position(|candidate| *candidate == name)
                .unwrap(),
        }
    }
    pub fn get_amp_gain(&mut self, card: &Ctl) -> f32 {
        card.amp_gain_dbv[self.index]
    }
    pub fn set_lvl(&mut self, card: &Ctl, level: f32) {
        let mut output = card.reduction_db.get();
        output[self.index] = level;
        card.reduction_db.set(output);
    }
}
