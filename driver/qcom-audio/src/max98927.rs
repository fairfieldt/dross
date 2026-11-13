// SPDX-License-Identifier: GPL-2.0-only
//! Actual stock MAX98927L register transport: 16-bit BE address, 8-bit value.
//! `Amplifier`: identity, inherited enable-state reads and muted serial setup.
//! The tone functions below: the fixed R11 setup table with the speaker gain
//! 12 dB under R11, then enable and disable for one short test tone. No DSM or calibration.
//! The reset GPIO belongs to the kernel's pad owner, not to this module.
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

/// Register writes for the speaker test tone, all made while GLOBAL_EN and
/// SPK_EN are 0. R11 max98927_i2c_probe applies reg_channel_map[0] (mono)
/// then reg_common_map after the reset pulse; this keeps that order and those
/// values except: the amplifier's PCM transmit (V/I feedback on SD0) stays
/// disabled and high-Z and the V/I measurement is off, so nothing is captured;
/// speaker gain is code 1 (+3 dB, R11 "Speaker Volume" lowest non-mute) instead
/// of 5 (+15 dB). Digital gain is R11's 0x38 (-2 dB; Linux max98927_probe
/// writes the same): the listening test tone-listen-1 used code 0 (-16 dB)
/// with -20 dBFS samples (36 dB under digital full scale into the lowest
/// speaker gain, 26 dB under R11's gains) and nobody heard it. The flag marks values read back and compared.
pub const TONE_SETUP: [(u16, u8, bool); 51] = [
    // reg_channel_map[0], mono
    (0x0041, 0x01, false), // Boost_Control_3
    // PCM_Tx_Channel_Sources_A (R11 0x01) not written: nothing is transmitted
    (0x0018, 0x03, true),  // PCM_Rx_Enables_A: slots 0 and 1
    (0x001a, 0x00, true),  // PCM_Tx_Enables_A (R11 0x03): no feedback transmit
    (0x001c, 0xff, true),  // PCM_Tx_HiZ_Control_A (R11 0xfc): all slots high-Z
    (0x0025, 0x80, true),  // PCM_to_speaker_monomix_A: (L+R)/2
    (0x0026, 0x00, true),  // PCM_to_speaker_monomix_B
    // reg_common_map
    (0x0053, 0x00, false), // Brownout_level_infinite_hold
    (0x0055, 0x00, false), // Brownout_level_hold
    (0x0072, 0x14, false), // Brownout level 1 current limit, amp controls 1-3
    (0x0073, 0x00, false),
    (0x0074, 0x0c, false),
    (0x0075, 0x00, false),
    (0x0076, 0x10, false), // level 2
    (0x0077, 0x00, false),
    (0x0078, 0x0c, false),
    (0x0079, 0x00, false),
    (0x007a, 0x0c, false), // level 3
    (0x007b, 0x06, false),
    (0x007c, 0x18, false),
    (0x007d, 0x0c, false),
    (0x007e, 0x08, false), // level 4
    (0x007f, 0x0e, false),
    (0x0080, 0x80, false),
    (0x0081, 0x00, false),
    (0x005e, 0x00, false), // Brownout_threshold_hysterysis
    (0x005f, 0x00, false), // Brownout_AMP_limiter_attack_release
    (0x0060, 0x00, false), // Brownout_AMP_gain_attack_release
    (0x0061, 0x00, false), // Brownout_AMP1_clip_mode
    (0x0043, 0x07, false), // Meas_ADC_Config
    (0x0014, 0x78, false), // Meas_ADC_Thermal_Warning_Threshhold
    (0x0015, 0xff, false), // Meas_ADC_Thermal_Shutdown_Threshhold
    (0x0017, 0x55, false), // Pin_Config
    (0x003f, 0xf7, false), // Measurement_DSP_Config
    (0x001b, 0x00, true),  // PCM_Tx_Enables_B
    (0x0019, 0x00, true),  // PCM_Rx_Enables_B
    (0x001f, 0x00, false), // PCM_Tx_Channel_Sources_B
    (0x001d, 0xff, true),  // PCM_Tx_HiZ_Control_B
    (0x003e, 0x00, true),  // Measurement_enables (R11 0x03): V/I sense off
    (0x0035, 0x00, true),  // PDM_Rx_Enable
    (0x0036, 0x38, true),  // AMP_volume_control: -2 dB, as R11
    (0x0037, 0x33, false), // AMP_DSP_Config
    (0x0039, 0x01, false), // DRE_Control
    (0x003c, 0x01, true),  // Speaker_Gain (R11 0x05): +3 dB
    (0x003d, 0x85, false), // SSM_Configuration
    (0x0040, 0x0c, false), // Boost_Control_0
    (0x0042, 0x3e, false), // Boost_Control_1
    (0x0044, 0x00, false), // Meas_ADC_Base_Divide_MSByte
    (0x0045, 0x00, false), // Meas_ADC_Base_Divide_LSByte
    (0x0016, 0x00, false), // Meas_ADC_Thermal_Hysteresis
    (0x0082, 0x08, false), // Env_Tracker_Vout_Headroom
    (0x0086, 0x01, false), // Env_Tracker_Control
];
/// R11 Brownout_enables, the last row of reg_common_map.
pub const BROWNOUT_ENABLES: (u16, u8) = (0x0052, 0x00);
/// R11 set_fmt (I2S, normal polarity, amp slave), hw_params (16-bit; 48 kHz
/// for the interface, speaker and IV ADC rate fields) and set_clock (BCLK =
/// 32 x LRCLK): (register, mask, value), read-modify-write.
pub const TONE_SERIAL: [(u16, u8, u8); 5] =
    [(0x0020, 0xfc, 0x40), (0x0021, 0x03, 0x00), (0x0022, 0x0f, 0x02), (0x0023, 0x0f, 0x08), (0x0024, 0xff, 0x88)];
pub const SPEAKER_GAIN: u16 = 0x003c;
pub const DIGITAL_GAIN: u16 = 0x0036;
/// OUTPUT CAP, until speaker protection (the board's DSM profile) exists:
/// these two codes are the loudest the amplifier may be set to, with the
/// tone's PEAK (-12 dBFS, tone::MAX_PEAK) as the loudest signal. `write` and
/// the kernel's bus fence refuse anything above them, and TONE_SETUP is checked
/// against them at compile time. Raising any of the three needs a new
/// measurement under results/oneplus-6/port-20261111/audio/: tone-diag-1/reading.md
/// (the user heard 5 s at -12 dBFS with these codes; tone-listen-1 at -20 dBFS
/// with digital code 0 was not heard) and audio2-source-comparison-1.json
/// (digital 0x38 is Linux max98927_probe and R11 reg_common_map; speaker +3 dB
/// instead of their +15 dB on purpose).
pub const SPEAKER_GAIN_CODE: u8 = 0x01;
pub const DIGITAL_GAIN_CODE: u8 = 0x38;

/// Whether `(register, value)` is a write the tone path makes. The kernel's
/// bus fence refuses every other three-byte write.
pub fn tone_write_allowed(register: u16, value: u8) -> bool {
    within_cap(register, value)
        && TONE_SETUP.iter().any(|&(r, v, _)| (r, v) == (register, value))
        || (register, value) == BROWNOUT_ENABLES
        || TONE_SERIAL.iter().any(|&(r, m, v)| r == register && value & m == v)
        || ([AMPLIFIER, GLOBAL].contains(&register) && value & !1 == 0)
}
/// Interrupt_Raw_1..3 (R11 max98927.h): live thermal/brownout, clock
/// start/stop, power-up done/fail and boost status. Read only.
pub const RAW_STATUS: [u16; 3] = [0x0001, 0x0002, 0x0003];
/// Registers the tone path reads.
pub fn tone_read_allowed(register: u16) -> bool {
    [REVISION, GLOBAL, AMPLIFIER].contains(&register)
        || RAW_STATUS.contains(&register)
        || TONE_SETUP.iter().any(|&(r, _, _)| r == register)
        || TONE_SERIAL.iter().any(|&(r, _, _)| r == register)
}

fn read(bus: &mut impl I2c, register: u16) -> Result<u8> {
    let mut value = [0];
    bus.write_read(ADDRESS, &register.to_be_bytes(), &mut value)?;
    Ok(value[0])
}
/// Whether a write of `value` to `register` stays inside the output cap.
pub const fn within_cap(register: u16, value: u8) -> bool {
    match register {
        SPEAKER_GAIN => value <= SPEAKER_GAIN_CODE,
        DIGITAL_GAIN => value <= DIGITAL_GAIN_CODE,
        _ => true,
    }
}
const _: () = {
    let mut i = 0;
    while i < TONE_SETUP.len() {
        assert!(within_cap(TONE_SETUP[i].0, TONE_SETUP[i].1));
        i += 1;
    }
};
fn write(bus: &mut impl I2c, register: u16, value: u8) -> Result<()> {
    if !within_cap(register, value) {
        return Err(Error::Invalid);
    }
    let [hi, lo] = register.to_be_bytes();
    bus.write(ADDRESS, &[hi, lo, value])?;
    Ok(())
}
fn both_disabled(bus: &mut impl I2c) -> Result<bool> {
    Ok(read(bus, GLOBAL)? & 1 == 0 && read(bus, AMPLIFIER)? & 1 == 0)
}
fn gains_expected(bus: &mut impl I2c) -> Result<()> {
    if read(bus, SPEAKER_GAIN)? & 7 != SPEAKER_GAIN_CODE || read(bus, DIGITAL_GAIN)? & 0x7f != DIGITAL_GAIN_CODE {
        return Err(Error::Readback);
    }
    Ok(())
}

/// After the reset pulse: read REV_ID (R11 check_max98927_presence, any
/// value), require both enables 0, apply TONE_SETUP and TONE_SERIAL with
/// read-back of the flagged values, then require both enables still 0.
/// Returns the revision. The amplifier stays disabled.
pub fn prepare_tone(bus: &mut impl I2c) -> Result<u8> {
    let revision = read(bus, REVISION)?;
    if !both_disabled(bus)? {
        return Err(Error::Active);
    }
    for (register, value, verify) in TONE_SETUP {
        write(bus, register, value)?;
        if verify && read(bus, register)? != value {
            return Err(Error::Readback);
        }
    }
    write(bus, BROWNOUT_ENABLES.0, BROWNOUT_ENABLES.1)?;
    for (register, mask, value) in TONE_SERIAL {
        let old = read(bus, register)?;
        let desired = (old & !mask) | value;
        write(bus, register, desired)?;
        if read(bus, register)? != desired {
            return Err(Error::Readback);
        }
    }
    gains_expected(bus)?;
    if !both_disabled(bus)? {
        return Err(Error::Active);
    }
    Ok(revision)
}
/// R11 max98927_stream_mute(unmute), mono, after checking the gains are
/// still the tone codes: SPK_EN then GLOBAL_EN by regmap_update_bits. R11
/// and Linux use a cached regmap in which neither register is volatile, so
/// each is read at most once, before its write, and never right after the
/// amplifier powers up; this does the same. `enabled` checks afterwards.
pub fn enable(bus: &mut impl I2c) -> Result<()> {
    gains_expected(bus)?;
    for register in [AMPLIFIER, GLOBAL] {
        let old = read(bus, register)?;
        write(bus, register, old | 1)?;
    }
    Ok(())
}
/// Both enables set and the gains still the tone codes, read back after
/// the caller's power-up wait.
pub fn enabled(bus: &mut impl I2c) -> Result<()> {
    if read(bus, GLOBAL)? & 1 != 1 || read(bus, AMPLIFIER)? & 1 != 1 {
        return Err(Error::Readback);
    }
    gains_expected(bus)
}
/// Interrupt_Raw_1..3.
pub fn raw_status(bus: &mut impl I2c) -> Result<[u8; 3]> {
    Ok([read(bus, RAW_STATUS[0])?, read(bus, RAW_STATUS[1])?, read(bus, RAW_STATUS[2])?])
}
/// One amplifier register access, for naming the one that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read(u16),
    Write(u16, u8),
}
impl core::fmt::Display for Access {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Access::Read(r) => write!(f, "read {r:#06x}"),
            Access::Write(r, v) => write!(f, "write {r:#06x}={v:#04x}"),
        }
    }
}
/// A bus that remembers the access in flight (the failed one, on error) and
/// how many transfers it started.
pub struct Traced<I> {
    pub bus: I,
    pub last: Option<Access>,
    pub accesses: u32,
}
impl<I: I2c> Traced<I> {
    pub fn new(bus: I) -> Self {
        Self { bus, last: None, accesses: 0 }
    }
}
impl<I: I2c> I2c for Traced<I> {
    fn write(&mut self, address: u8, bytes: &[u8]) -> qcom_geni::Result<()> {
        if let [hi, lo, value] = *bytes {
            self.last = Some(Access::Write(u16::from_be_bytes([hi, lo]), value));
        }
        self.accesses += 1;
        self.bus.write(address, bytes)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], response: &mut [u8]) -> qcom_geni::Result<()> {
        if let [hi, lo] = *bytes {
            self.last = Some(Access::Read(u16::from_be_bytes([hi, lo])));
        }
        self.accesses += 1;
        self.bus.write_read(address, bytes, response)
    }
}
/// R11 max98927_stream_mute(mute): GLOBAL_EN then SPK_EN cleared (bit 0 only;
/// the stock callback's mask bug is not copied), both read back as 0. Both
/// writes are attempted even if the first fails.
pub fn disable(bus: &mut impl I2c) -> Result<()> {
    let global = write(bus, GLOBAL, 0);
    let amplifier = write(bus, AMPLIFIER, 0);
    global?;
    amplifier?;
    if !both_disabled(bus)? {
        return Err(Error::Active);
    }
    Ok(())
}

#[cfg(test)]
mod cap_tests {
    use super::*;
    #[derive(Default)]
    struct Log(Vec<Vec<u8>>);
    impl I2c for Log {
        fn write(&mut self, _: u8, bytes: &[u8]) -> qcom_geni::Result<()> {
            self.0.push(bytes.to_vec());
            Ok(())
        }
        fn write_read(&mut self, _: u8, _: &[u8], _: &mut [u8]) -> qcom_geni::Result<()> {
            Ok(())
        }
    }
    /// The output cap is enforced at the register write itself, not only by the
    /// kernel's fence: results/oneplus-6/port-20261111/audio/tone-diag-1/reading.md.
    #[test]
    fn write_refuses_gains_above_the_cap() {
        let mut bus = Log::default();
        assert_eq!(write(&mut bus, DIGITAL_GAIN, 0x39), Err(Error::Invalid));
        assert_eq!(write(&mut bus, DIGITAL_GAIN, 0x7f), Err(Error::Invalid));
        assert_eq!(write(&mut bus, SPEAKER_GAIN, 0x05), Err(Error::Invalid));
        assert!(bus.0.is_empty());
        write(&mut bus, DIGITAL_GAIN, 0x38).unwrap();
        write(&mut bus, SPEAKER_GAIN, 0x01).unwrap();
        assert_eq!(bus.0, [vec![0x00, 0x36, 0x38], vec![0x00, 0x3c, 0x01]]);
    }
}
