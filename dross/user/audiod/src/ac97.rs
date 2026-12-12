//! An AC'97 codec, whatever controller reaches it: its reset, identity, output volume, microphone and power, from
//! the registers every AC'97 2.x codec has (Intel, Audio Codec '97, revision 2.3, section 5.7; PROVENANCE.md). A
//! controller supplies the `Link` (the ALi M5451's AC-link handshake, `crate::m5451`); this holds no controller
//! detail.
//!
//! The codec runs at the AC-link's 48 kHz (variable rate stays off), so the controller sends and takes 48 kHz S16
//! stereo and nothing is resampled. The system volume (`stream::Volume`) is applied here, in the codec's
//! attenuators, rather than by scaling samples: 1.5 dB steps on the master (and headphone) output, then on the PCM
//! output once the master's range is used up.
use crate::stream::Volume;
use dross_abi::Error;

pub const RESET: u8 = 0x00;
pub const MASTER: u8 = 0x02;
/// Headphone volume in 2.2 (where the reset register's bit 4 says it is there); "auxiliary out" in 2.3.
pub const HEADPHONE: u8 = 0x04;
pub const MONO: u8 = 0x06;
pub const MIC: u8 = 0x0e;
pub const PCM_OUT: u8 = 0x18;
pub const RECORD_SELECT: u8 = 0x1a;
pub const RECORD_GAIN: u8 = 0x1c;
pub const POWERDOWN: u8 = 0x26;
pub const EXTENDED_ID: u8 = 0x28;
pub const EXTENDED_STATUS: u8 = 0x2a;
pub const VENDOR_ID1: u8 = 0x7c;
pub const VENDOR_ID2: u8 = 0x7e;

/// Every volume register's mute bit.
pub const MUTE: u16 = 0x8000;
/// The reset register's capability bit for a headphone output.
pub const HAS_HEADPHONE: u16 = 1 << 4;
/// Powerdown register: the status bits (ADC, DAC, analogue mixer and reference ready) and the controls.
pub const ADC_READY: u16 = 1 << 0;
pub const READY: u16 = 0x000f;
/// PR0: the ADCs and the input multiplexer off.
pub const ADC_OFF: u16 = 1 << 8;
/// External amplifier power down: clear is the amplifier on.
pub const EAPD: u16 = 1 << 15;
/// The microphone's +20 dB boost (register 0x0e bit 6), ahead of both the record selector and the mixer.
pub const MIC_BOOST: u16 = 1 << 6;
/// PCM out at 0 dB: its 5-bit fields run from +12 dB (0) to -34.5 dB (0x1f).
pub const PCM_0DB: u16 = 0x08;
const PCM_STEPS: u8 = 0x1f - PCM_0DB as u8;
/// One 1.5 dB step as a Q16 gain: 10^(-1.5/20).
const STEP_Q16: u64 = 55_142;

/// How a controller reaches its codec: one register at a time, each read or write bounded by the controller's own
/// handshake (an `Err` is a codec that did not answer in time), and a way to wait.
pub trait Link {
    fn read(&mut self, register: u8) -> Result<u16, Error>;
    fn write(&mut self, register: u8, value: u16) -> Result<(), Error>;
    /// Waits about `us` microseconds.
    fn pause(&mut self, us: u32);
}

/// The codecs a log line can name; any other is named by its ID alone.
pub fn name(vendor: u32) -> &'static str {
    match vendor {
        0x594d_4803 => "Yamaha YMF753",
        0x594d_4802 => "Yamaha YMF752",
        0x8384_7600 => "SigmaTel STAC9700",
        _ if vendor >> 8 == 0x594d48 => "a Yamaha codec",
        _ => "an AC'97 codec",
    }
}

/// The codec as the reset found it and this set it up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Codec {
    pub vendor: u32,
    /// The reset register's capabilities.
    pub capabilities: u16,
    pub extended: u16,
    /// The master attenuator's last step: 31 for a 5-bit codec, 63 for a 6-bit one.
    pub master_steps: u8,
    /// The headphone attenuator's, where there is one.
    pub headphone_steps: Option<u8>,
    /// Whether the powerdown register said every section was ready after the reset.
    pub ready: bool,
    pub capturing: bool,
}

/// Whether the codec takes register writes: Linux's test (ac97_codec.c, `ac97_reset_wait`), record gain being a
/// register no driver has set yet.
fn answers(link: &mut impl Link) -> bool {
    link.write(RECORD_GAIN, 0x8a05).is_ok() && link.read(RECORD_GAIN).is_ok_and(|value| value & 0x7fff == 0x0a05)
}

/// A volume register's last step: the widest of 6, 5 and 4 bits that keeps a value written to it (the codec
/// fills the lower bits of a step it lacks). Probed muted, so nothing is heard; read twice, as some codecs answer
/// the first read with what was written (Linux's `check_volume_resolution`).
fn steps(link: &mut impl Link, register: u8) -> Result<u8, Error> {
    for (bit, last) in [(0x20u16, 63u8), (0x10, 31), (0x01, 15)] {
        link.write(register, MUTE | bit << 8 | bit)?;
        link.read(register)?;
        if link.read(register)? & 0x7f == bit {
            return Ok(last);
        }
    }
    Err(Error::NotSupported)
}

/// The steps of 1.5 dB below full scale that come nearest the volume's gain (`Volume::gain_q16`), at most `limit`;
/// None is silence (level 0, or muted).
pub fn attenuation(volume: Volume, limit: u8) -> Option<u8> {
    if volume.muted || volume.level == 0 {
        return None;
    }
    let target = volume.gain_q16() as u64;
    // Below a Q16 step (levels 1 to 3, under -96 dB): as quiet as the codec goes.
    if target == 0 {
        return Some(limit);
    }
    let (mut gain, mut steps) = (65_536u64, 0u8);
    while gain > target && steps < limit {
        let next = gain * STEP_Q16 >> 16;
        // The nearer of the two in decibels: below the geometric mean of `gain` and `next`, take `next`.
        if target * target >= gain * next {
            break;
        }
        gain = next;
        steps += 1;
    }
    Some(steps)
}

impl Codec {
    /// Resets the codec's registers and sets it up: outputs at `volume`, the microphone selected for recording but
    /// its converters off, and kept out of the output mix (a laptop's microphone beside its speakers would howl).
    pub fn open(link: &mut impl Link, volume: Volume) -> Result<Self, Error> {
        link.write(RESET, 0)?;
        // Up to 500 ms for the registers to take writes again (Linux allows the same).
        let mut tries = 0;
        while !answers(link) {
            tries += 1;
            if tries >= 100 {
                return Err(Error::TimedOut);
            }
            link.pause(5_000);
        }
        link.write(RECORD_GAIN, MUTE)?;
        let vendor = (link.read(VENDOR_ID1)? as u32) << 16 | link.read(VENDOR_ID2)? as u32;
        if vendor == 0 || vendor == u32::MAX {
            return Err(Error::NotFound);
        }
        // The sections report ready within a second of a cold reset on the codecs Linux knows (200 x 5 ms); a codec
        // that never says so is used all the same, as Linux does.
        let mut ready = false;
        for _ in 0..200 {
            if link.read(POWERDOWN)? & READY == READY {
                ready = true;
                break;
            }
            link.pause(5_000);
        }
        let capabilities = link.read(RESET)?;
        let extended = link.read(EXTENDED_ID)?;
        let master_steps = steps(link, MASTER)?;
        let headphone_steps = if capabilities & HAS_HEADPHONE != 0 { Some(steps(link, HEADPHONE)?) } else { None };
        // 48 kHz on the link: variable rate off.
        if extended & 1 != 0 {
            let status = link.read(EXTENDED_STATUS)?;
            link.write(EXTENDED_STATUS, status & !1)?;
        }
        link.write(MONO, MUTE)?;
        link.write(MIC, MUTE | MIC_BOOST | PCM_0DB)?;
        link.write(RECORD_SELECT, 0)?;
        // The ADCs off until something records; the external amplifier on.
        link.write(POWERDOWN, ADC_OFF)?;
        let mut codec = Self { vendor, capabilities, extended, master_steps, headphone_steps, ready, capturing: false };
        codec.set_volume(link, volume)?;
        Ok(codec)
    }

    /// The output at `volume`: master (and headphone) first, PCM out for what is left; mute for silence.
    pub fn set_volume(&mut self, link: &mut impl Link, volume: Volume) -> Result<(), Error> {
        let both = |steps: u8| (steps as u16) << 8 | steps as u16;
        let (master, pcm) = match attenuation(volume, self.master_steps + PCM_STEPS) {
            None => (MUTE | both(self.master_steps), MUTE | both(PCM_0DB as u8)),
            Some(steps) => {
                let master = steps.min(self.master_steps);
                (both(master), both(PCM_0DB as u8 + (steps - master)))
            }
        };
        link.write(MASTER, master)?;
        if let Some(last) = self.headphone_steps {
            let steps = (master & 0x7f) as u8;
            link.write(HEADPHONE, master & MUTE | both(steps.min(last)))?;
        }
        link.write(PCM_OUT, pcm)
    }

    /// The microphone recording (its ADCs on, at 0 dB record gain) or not (off, the record gain muted).
    pub fn capture(&mut self, link: &mut impl Link, on: bool) -> Result<(), Error> {
        if on {
            link.write(POWERDOWN, 0)?;
            // The ADCs report ready once they have settled: up to 100 ms.
            let mut tries = 0;
            while link.read(POWERDOWN)? & ADC_READY == 0 {
                tries += 1;
                if tries >= 100 {
                    link.write(POWERDOWN, ADC_OFF)?;
                    return Err(Error::TimedOut);
                }
                link.pause(1_000);
            }
            link.write(RECORD_GAIN, 0)?;
        } else {
            link.write(RECORD_GAIN, MUTE)?;
            link.write(POWERDOWN, ADC_OFF)?;
        }
        self.capturing = on;
        Ok(())
    }

    /// Silence on every output and the microphone off: for a driver that stops.
    pub fn quiet(&mut self, link: &mut impl Link) -> Result<(), Error> {
        link.write(MASTER, MUTE | (self.master_steps as u16) << 8 | self.master_steps as u16)?;
        if self.headphone_steps.is_some() {
            link.write(HEADPHONE, MUTE)?;
        }
        link.write(PCM_OUT, MUTE | (PCM_0DB << 8) | PCM_0DB)?;
        self.capture(link, false)
    }
}

#[cfg(test)]
pub mod model {
    //! An AC'97 codec's registers as the spec describes them, for host tests: what reset restores, which bits each
    //! volume register keeps, and the powerdown status.
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[derive(Clone, Debug)]
    pub struct Model {
        pub registers: [u16; 64],
        pub vendor: u32,
        /// The master register's attenuation bits: 5 (0x1f) or 6 (0x3f).
        pub master_bits: u16,
        pub headphone: bool,
        /// Writes that change nothing until this many reads have passed since the reset (a codec still waking).
        pub waking: u32,
        /// Every write, in order.
        pub writes: Vec<(u8, u16)>,
    }

    impl Model {
        pub fn new(vendor: u32, master_bits: u16, headphone: bool) -> Self {
            let mut model = Self { registers: [0; 64], vendor, master_bits, headphone, waking: 0, writes: Vec::new() };
            model.reset();
            model
        }
        fn reset(&mut self) {
            self.registers = [0; 64];
            let r = &mut self.registers;
            // Defaults from the spec's register table: every volume muted, the converters ready.
            r[MASTER as usize / 2] = 0x8000;
            r[HEADPHONE as usize / 2] = 0x8000;
            r[MONO as usize / 2] = 0x8000;
            for at in (0x0c..=0x18).step_by(2) {
                r[at / 2] = 0x8808;
            }
            r[MIC as usize / 2] = 0x8008;
            r[RECORD_GAIN as usize / 2] = 0x8000;
            r[POWERDOWN as usize / 2] = READY;
            r[RESET as usize / 2] = if self.headphone { HAS_HEADPHONE } else { 0 } | 0x0d40;
            r[EXTENDED_ID as usize / 2] = 0x0001;
            r[VENDOR_ID1 as usize / 2] = (self.vendor >> 16) as u16;
            r[VENDOR_ID2 as usize / 2] = self.vendor as u16;
        }
        pub fn get(&self, register: u8) -> u16 {
            self.registers[register as usize / 2]
        }
        pub fn read(&mut self, register: u8) -> u16 {
            self.waking = self.waking.saturating_sub(1);
            self.get(register)
        }
        pub fn write(&mut self, register: u8, value: u16) {
            self.writes.push((register, value));
            if register == RESET {
                self.reset();
                return;
            }
            if self.waking > 0 {
                return;
            }
            let bits = self.master_bits;
            let kept = |value: u16, bits: u16| {
                // A step the register lacks reads back with its lower bits all set.
                let side = |v: u16| if v & !bits & 0x3f != 0 { bits } else { v & bits };
                value & MUTE | side(value >> 8 & 0x3f) << 8 | side(value & 0x3f)
            };
            let value = match register {
                MASTER => kept(value, bits),
                HEADPHONE if self.headphone => kept(value, bits),
                HEADPHONE => return,
                PCM_OUT => value & 0x9f1f,
                RECORD_GAIN => value & 0x8f0f,
                MIC => value & 0x805f,
                // The status bits are the codec's: the ADCs are ready unless they are off.
                POWERDOWN => value & 0xff00 | if value & ADC_OFF != 0 { READY & !ADC_READY } else { READY },
                RESET | VENDOR_ID1 | VENDOR_ID2 | EXTENDED_ID => return,
                _ => value,
            };
            self.registers[register as usize / 2] = value;
        }
    }

    /// A model reached directly, as a controller's link would reach it.
    pub struct Direct<'a>(pub &'a mut Model);
    impl Link for Direct<'_> {
        fn read(&mut self, register: u8) -> Result<u16, Error> {
            Ok(self.0.read(register))
        }
        fn write(&mut self, register: u8, value: u16) -> Result<(), Error> {
            self.0.write(register, value);
            Ok(())
        }
        fn pause(&mut self, _: u32) {}
    }
}

#[cfg(test)]
mod tests {
    use super::model::{Direct, Model};
    use super::*;

    #[test]
    fn open_reads_the_codec_and_sets_it_up_quiet_for_recording() {
        let mut model = Model::new(0x594d_4803, 0x1f, true);
        model.waking = 7;
        let codec = Codec::open(&mut Direct(&mut model), Volume::DEFAULT).unwrap();
        assert_eq!((codec.vendor, name(codec.vendor)), (0x594d_4803, "Yamaha YMF753"));
        assert_eq!((codec.master_steps, codec.headphone_steps, codec.ready), (31, Some(31), true));
        // The microphone is selected but kept out of the mix, its ADCs off; record gain muted; mono muted.
        assert_eq!(model.get(MIC), MUTE | MIC_BOOST | 0x08);
        assert_eq!(model.get(RECORD_SELECT), 0);
        assert_eq!(model.get(RECORD_GAIN), MUTE);
        assert_eq!(model.get(POWERDOWN) & (ADC_OFF | EAPD), ADC_OFF);
        assert_eq!(model.get(MONO), MUTE);
        // Volume 50 is -18 dB: 12 steps on the master and headphone, PCM out at 0 dB.
        assert_eq!(model.get(MASTER), 0x0c0c);
        assert_eq!(model.get(HEADPHONE), 0x0c0c);
        assert_eq!(model.get(PCM_OUT), 0x0808);
        let six = Codec::open(&mut Direct(&mut Model::new(0x8384_7600, 0x3f, false)), Volume::DEFAULT).unwrap();
        assert_eq!((six.master_steps, six.headphone_steps), (63, None));
    }

    #[test]
    fn no_codec_and_a_codec_that_never_answers_are_errors() {
        let mut absent = Model::new(0xffff_ffff, 0x1f, false);
        assert_eq!(Codec::open(&mut Direct(&mut absent), Volume::DEFAULT), Err(Error::NotFound));
        let mut asleep = Model::new(0x594d_4803, 0x1f, false);
        asleep.waking = u32::MAX;
        assert_eq!(Codec::open(&mut Direct(&mut asleep), Volume::DEFAULT), Err(Error::TimedOut));
    }

    #[test]
    fn volume_goes_to_the_master_then_pcm_out_and_mute_is_mute() {
        let mut model = Model::new(0x594d_4803, 0x1f, true);
        let mut codec = Codec::open(&mut Direct(&mut model), Volume::DEFAULT).unwrap();
        let mut set = |level, muted| {
            codec.set_volume(&mut Direct(&mut model), Volume { level, muted }).unwrap();
            (model.get(MASTER), model.get(HEADPHONE), model.get(PCM_OUT))
        };
        assert_eq!(set(100, false), (0x0000, 0x0000, 0x0808));
        // Level 10 is -60 dB: 40 steps, the master's 31 and 9 on PCM out.
        assert_eq!(set(10, false), (0x1f1f, 0x1f1f, 0x1111));
        // Level 1 is beyond the codec's range: as quiet as it goes, but not muted.
        assert_eq!(set(1, false), (0x1f1f, 0x1f1f, 0x1f1f));
        assert_eq!(set(80, true), (0x9f1f, 0x9f1f, 0x8808));
        assert_eq!(set(0, false).0 & MUTE, MUTE);
    }

    #[test]
    fn attenuation_is_the_nearest_step_to_the_cubic_curve() {
        let at = |level| attenuation(Volume { level, muted: false }, 94);
        assert_eq!(at(100), Some(0));
        // 20 log10(0.5^3) = -18.06 dB.
        assert_eq!(at(50), Some(12));
        // -60 dB, and -7.5 dB at 75 (-7.50).
        assert_eq!(at(10), Some(40));
        assert_eq!(at(75), Some(5));
        assert_eq!(at(1), Some(94));
        assert_eq!(attenuation(Volume { level: 0, muted: false }, 94), None);
        assert_eq!(attenuation(Volume { level: 70, muted: true }, 94), None);
    }

    #[test]
    fn capture_powers_the_adcs_only_while_recording() {
        let mut model = Model::new(0x594d_4803, 0x1f, false);
        let mut codec = Codec::open(&mut Direct(&mut model), Volume::DEFAULT).unwrap();
        codec.capture(&mut Direct(&mut model), true).unwrap();
        assert_eq!((model.get(POWERDOWN) & ADC_OFF, model.get(RECORD_GAIN)), (0, 0));
        codec.capture(&mut Direct(&mut model), false).unwrap();
        assert_eq!((model.get(POWERDOWN) & ADC_OFF, model.get(RECORD_GAIN)), (ADC_OFF, MUTE));
        codec.capture(&mut Direct(&mut model), true).unwrap();
        codec.quiet(&mut Direct(&mut model)).unwrap();
        assert_eq!(model.get(MASTER) & MUTE, MUTE);
        assert_eq!(model.get(PCM_OUT) & MUTE, MUTE);
        assert_eq!(model.get(POWERDOWN) & ADC_OFF, ADC_OFF);
        assert!(!codec.capturing);
    }
}
