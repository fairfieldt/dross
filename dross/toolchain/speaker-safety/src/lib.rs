// SPDX-License-Identifier: GPL-2.0-only
//! Pinned Asahi thermal model with native owner metadata and staged reductions.
//! This library contains no audio transport, hardware protection or unlock.
mod helpers {
    include!(concat!(env!("OUT_DIR"), "/helpers.rs"));
}
mod upstream {
    include!(concat!(env!("OUT_DIR"), "/model.rs"));
}
mod platform;
mod session;
#[cfg(target_os = "dross")]
pub use session::qualify_ipc;
pub use session::{ProtectionModel, modeled_service, qualify_boundary};

use configparser::ini::Ini;
use platform::Ctl;

pub const SPEAKERS: usize = 4;
pub const CHANNELS: usize = 8;
pub const FRAMES: usize = 4096;
/// Our initial native PCM profile, rather than an upstream hardware invariant.
pub const RATE: u32 = 48_000;
pub const PROFILE: &str = "apple,j413";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Calibration,
    Shape,
    Rate,
    Clock,
    NonFinite,
    ModelFailed,
}

/// One model instance per protection session. Always uses the upstream warm
/// start assumption; a daemon restart cannot reset the thermal estimate cold.
pub struct Model {
    control: Ctl,
    speakers: Vec<upstream::Speaker>,
    last_ns: u64,
    failed: bool,
}
impl Model {
    pub fn j413(owner_amp_gain_millibel: [i32; SPEAKERS], now_ns: u64) -> Result<Self, Error> {
        let control = Ctl::new(owner_amp_gain_millibel)?;
        let mut config = Ini::new_cs();
        config
            .read(include_str!(concat!(env!("OUT_DIR"), "/j413.conf")).into())
            .expect("qualified fixed J413 config");
        let globals = upstream::Globals::parse(&config);
        assert_eq!((globals.channels, globals.period), (CHANNELS, FRAMES));
        assert_eq!(globals.visense_pcm, 2);
        // Preserve profile values; Linux uclamp is outside the native model.
        assert_eq!((globals.uclamp_min, globals.uclamp_max), (None, Some(64)));
        let speakers: Vec<_> = platform::NAMES
            .iter()
            .map(|name| upstream::Speaker::new(&globals, name, &config, &control, false))
            .collect();
        if speakers
            .iter()
            .any(|speaker| !speaker.s.min_gain.is_finite() || speaker.s.min_gain > 0.0)
        {
            return Err(Error::Calibration);
        }
        Ok(Self {
            control,
            speakers,
            last_ns: now_ns,
            failed: false,
        })
    }

    /// Compute reductions for one complete interleaved V/I block. The native
    /// owner separately validates capture epoch/sequence/freshness and applies
    /// the complete result under its independent protection deadline.
    pub fn process(
        &mut self,
        samples: &[i16],
        rate: u32,
        now_ns: u64,
    ) -> Result<[i32; SPEAKERS], Error> {
        if self.failed {
            return Err(Error::ModelFailed);
        }
        // Upstream intentionally panics on unsafe temperatures or bad V/I.
        // A host that catches that panic must still discard this model.
        self.failed = true;
        let result = self.process_block(samples, rate, now_ns);
        if result.is_ok() {
            self.failed = false;
        }
        result
    }
    fn process_block(
        &mut self,
        samples: &[i16],
        rate: u32,
        now_ns: u64,
    ) -> Result<[i32; SPEAKERS], Error> {
        if samples.len() != CHANNELS * FRAMES {
            return Err(Error::Shape);
        }
        if rate != RATE {
            return Err(Error::Rate);
        }
        let dt_ns = now_ns
            .checked_sub(self.last_ns)
            .filter(|dt| *dt > 0)
            .ok_or(Error::Clock)?;
        let dt = dt_ns as f64 / 1_000_000_000.0;
        let period = FRAMES as f64 / RATE as f64;
        if dt > 4.0 * period {
            for speaker in &mut self.speakers {
                speaker.skip_model(dt - period);
            }
        }
        self.last_ns = now_ns;
        // Upstream links group0's tweeters and group1's woofers by min gain.
        let mut groups = [0.0f32; 2];
        for speaker in &mut self.speakers {
            let gain = speaker.run_model(samples, RATE as f32);
            if !gain.is_finite() || gain > 0.0 || speaker.group >= groups.len() {
                return Err(Error::NonFinite);
            }
            groups[speaker.group] = groups[speaker.group].min(gain);
        }
        for speaker in &mut self.speakers {
            speaker.update(&self.control, groups[speaker.group]);
        }
        let gains = self.control.reductions();
        let mut result = [0; SPEAKERS];
        for (value, gain) in result.iter_mut().zip(gains) {
            // Floor toward more attenuation, including negative fractional dB.
            let millibel = (gain * 100.0).floor();
            if !millibel.is_finite() || millibel > 0.0 || millibel < i32::MIN as f32 {
                return Err(Error::NonFinite);
            }
            *value = millibel as i32;
        }
        Ok(result)
    }
    /// Diagnostics only; never substitute model temperature for owner interlocks.
    pub fn temperatures(&self) -> [(f64, f64); SPEAKERS] {
        core::array::from_fn(|index| {
            let state = &self.speakers[index].s;
            (state.t_coil, state.t_magnet)
        })
    }
}

/// Functional qualification against the actual upstream recurrence and config.
/// The data are synthetic and no audio hardware or output is available here.
pub fn qualify_model() {
    let silence = vec![0i16; FRAMES * CHANNELS];
    let mut model = Model::j413([2200; SPEAKERS], 0).unwrap();
    assert!(
        model
            .temperatures()
            .iter()
            .all(|(coil, magnet)| *coil == 140.0 && *magnet > 50.0)
    );
    let first = model.process(&silence, RATE, 85_333_333).unwrap();
    assert!(first.iter().all(|gain| *gain < 0));
    assert_eq!(first[0], first[1]);
    assert_eq!(first[2], first[3]);
    let mut last = first;
    for period in 2..=1200u64 {
        last = model.process(&silence, RATE, period * 85_333_333).unwrap();
    }
    assert_eq!(last, [0; SPEAKERS]);
    assert!(
        model
            .temperatures()
            .iter()
            .all(|(coil, magnet)| *coil < 120.0 && *magnet < 120.0)
    );
    let mut model = Model::j413([2200; SPEAKERS], 0).unwrap();
    let mut asymmetry = silence;
    for frame in asymmetry.chunks_exact_mut(CHANNELS) {
        frame[0] = 4000;
        frame[1] = 4000;
    }
    let gain = model.process(&asymmetry, RATE, 85_333_333).unwrap();
    let temperatures = model.temperatures();
    assert!(temperatures[0].0 > temperatures[1].0);
    assert_eq!(gain[0], gain[1]);
    let mut bad = Model::j413([2200; SPEAKERS], 0).unwrap();
    assert_eq!(bad.process(&[], RATE, 1), Err(Error::Shape));
    assert_eq!(
        bad.process(&asymmetry, RATE, 85_333_333),
        Err(Error::ModelFailed)
    );
    println!(
        "Asahi J413 model: warm start, V/I heat, linked gains, cooling, malformed-block latch PASS; synthetic feedback only"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_upstream_j413_recurrence_and_configuration() {
        qualify_model();
    }
    #[test]
    fn rate_clock_and_calibration_fail_without_a_reusable_model() {
        assert!(matches!(
            Model::j413([i32::MAX; SPEAKERS], 0),
            Err(Error::Calibration)
        ));
        for (rate, at, expected) in [
            (44_100, 1, Error::Rate),
            (RATE, 10, Error::Clock),
            (RATE, 9, Error::Clock),
        ] {
            let mut model = Model::j413([2200; SPEAKERS], 10).unwrap();
            assert_eq!(
                model.process(&vec![0; CHANNELS * FRAMES], rate, at),
                Err(expected)
            );
            assert_eq!(
                model.process(&vec![0; CHANNELS * FRAMES], RATE, 100),
                Err(Error::ModelFailed)
            );
        }
    }
    #[test]
    fn upstream_negative_power_panic_latches_the_same_model() {
        let mut model = Model::j413([2200; SPEAKERS], 0).unwrap();
        let mut samples = vec![0; CHANNELS * FRAMES];
        for frame in samples.chunks_exact_mut(CHANNELS) {
            frame[0] = 10_000;
            frame[1] = -10_000;
        }
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                model.process(&samples, RATE, 85_333_333)
            }))
            .is_err()
        );
        assert_eq!(
            model.process(&samples, RATE, 170_666_666),
            Err(Error::ModelFailed)
        );
    }
}
