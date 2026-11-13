// SPDX-License-Identifier: GPL-2.0-only
//! The OnePlus 6T speaker amplifier: one NXP TFA9894 on GENI4 I2C at 0x34
//! (stock DTBO entry 21, tfa98xx@34, reset GPIO69). Transport as the stock
//! tfa98xx.c regmap: an 8-bit register and a 16-bit big-endian value.
//!
//! Reset (stock tfa98xx_ext_reset, reset-polarity HIGH by default): GPIO69
//! high 1 ms, then low; the amplifier runs with the pad low and is held in
//! reset with it high. The pad belongs to the kernel's owner, not this module.
//!
//! The tone path runs the amplifier with its CoolFlux DSP bypassed, as the
//! stock container's `dsp_bypass_P` profile does, in the stock start-up order
//! (OnePlus SDM845 kernel 1f584f0f, sound/soc/codecs):
//! 1. tfaRunStartup (tfa_dsp.c 2893): AUDFS/FRACTDEL read, tfa98xx_init
//!    (I2CR, DSP reset RST=1, tfa9894_specific: the unlock keys and the
//!    rev 0x1a94 table, tfa_init.c 1675-1724), AUDFS/FRACTDEL restored, the
//!    container's device-list bitfields (`DEVICE`), the profile's bitfields
//!    up to its default section (`BYPASS`).
//! 2. tfa_dev_set_state INIT_CF then OPERATING (tfa_dsp.c 3761): SBSL=0,
//!    MANSCONF=1, PWDN=0, wait for CLKS, MANAOOSC=0, SBSL=1.
//! 3. tfa_dev_stop: MANAOOSC=1, PWDN=1, AMPE=0 (tfa98xx_powerdown's
//!    PLMA5337 workaround).
//! Differences, all toward less output: the profile's DCA=1 (boost) is never
//! written, so the boost converter stays off and the output is limited to the
//! battery voltage; the profile's AMPE=1 is held back until the I2S clocks
//! run (step 2), so the amplifier stays disabled until then; MTPEX (an MTP
//! status flag) is never written; the CoolFlux soft mute (CFSM) is not
//! touched, the DSP being off. The speaker gain stays at the container's
//! device value TDMSPKG=4, the init table's value too; `write_allowed`
//! refuses any other gain, boost, CoolFlux or unknown write.
use crate::{Error, Result};
use qcom_geni::I2c;
pub const ADDRESS: u8 = 0x34;
pub const RESET_GPIO: u32 = 69;
/// REVISIONNUMBER. The stock probe matches its low byte.
pub const REVISION: u8 = 0x03;
/// The low byte of REVISIONNUMBER on a TFA9894.
pub const FAMILY: u8 = 0x94;
/// The revision whose table this module carries (the 6T's, console-amp-1).
pub const REVISION_1A94: u16 = 0x1a94;

/// A stock bitfield id (tfa9894_tfafieldnames.h): register, position, width - 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field(pub u16);
impl Field {
    pub const fn register(self) -> u8 {
        (self.0 >> 8) as u8
    }
    pub const fn position(self) -> u16 {
        (self.0 >> 4) & 0xf
    }
    /// As tfa_set_bf: ((1 << (len + 1)) - 1) << pos.
    pub const fn mask(self) -> u16 {
        (((1u32 << ((self.0 & 0xf) + 1)) - 1) << self.position()) as u16
    }
    pub const fn get(self, register: u16) -> u16 {
        (register & self.mask()) >> self.position()
    }
    pub const fn with(self, register: u16, value: u16) -> u16 {
        (register & !self.mask()) | ((value << self.position()) & self.mask())
    }
}
pub const PWDN: Field = Field(0x0000);
pub const I2CR: Field = Field(0x0010);
pub const CFE: Field = Field(0x0020);
pub const AMPE: Field = Field(0x0030);
pub const DCA: Field = Field(0x0040);
pub const SBSL: Field = Field(0x0050);
pub const AMPC: Field = Field(0x0060);
pub const HPFBYP: Field = Field(0x00d0);
pub const AMPINSEL: Field = Field(0x0101);
pub const MANSCONF: Field = Field(0x0120);
pub const AUDFS: Field = Field(0x0203);
pub const FRACTDEL: Field = Field(0x0255);
pub const MANAOOSC: Field = Field(0x0460);
pub const CLKS: Field = Field(0x1060);
pub const SWS: Field = Field(0x10b0);
pub const AMPS: Field = Field(0x10c0);
pub const MANSTATE: Field = Field(0x1433);
pub const TDMSPKG: Field = Field(0x5743);
pub const RST: Field = Field(0x9000);
/// 48 kHz (tfa_container.c tfa98xx_sr_from_field: 8).
pub const AUDFS_48K: u16 = 8;
/// The only speaker gain code written: the container's device value and the
/// rev 0x1a94 table's (0x57=0x0344).
pub const SPEAKER_GAIN: u16 = 4;

/// tfa9894_specific, rev 0x1a94 ("V17"), tfa_init.c 1707-1723.
pub const INIT_1A94: [(u8, u16); 15] = [
    (0x00, 0xa245),
    (0x01, 0x15da),
    (0x02, 0x5288),
    (0x52, 0xbe17),
    (0x53, 0x0dbe),
    (0x56, 0x05c3),
    (0x57, 0x0344),
    (0x61, 0x0032),
    (0x71, 0x00cf),
    (0x72, 0x34a9),
    (0x73, 0x38c8),
    (0x76, 0x0067),
    (0x80, 0x0000),
    (0x81, 0x5799),
    (0x82, 0x0104),
];
/// tfa9894_specific's unlock: 0x0F=0x5A6B, then 0xA0 = (0xFB) ^ 0x005A.
pub const KEY: (u8, u16) = (0x0f, 0x5a6b);
pub const KEY_SOURCE: u8 = 0xfb;
pub const KEY_TARGET: u8 = 0xa0;
pub const KEY_XOR: u16 = 0x005a;
/// tfa98xx_init: I2CR set with every other bit 0, written whole.
pub const I2C_RESET: (u8, u16) = (0x00, 0x0002);

/// The device list of the 6T's own tfa98xx.cnt (11.1.2.2 vendor
/// /etc/firmware, sha256 43df73e9..b7a7), in order, up to its patch item.
pub const DEVICE: [(Field, u16); 21] = [
    (Field(0x2103), 0),  // TDMNBCK
    (Field(0x2204), 15), // TDMSLLN
    (Field(0x22a4), 15), // TDMSSIZE
    (Field(0x2010), 1),  // TDMSPKE
    (Field(0x2020), 1),  // TDMDCE
    (Field(0x2060), 1),  // TDMCF2E
    (Field(0x2303), 0),  // TDMSPKS
    (Field(0x2343), 1),  // TDMDCS
    (Field(0x24c3), 1),  // TDMCF2S
    (Field(0x2050), 1),  // TDMCFE
    (Field(0x2381), 1),  // TDMCFSEL
    (Field(0x2483), 0),  // TDMCFS
    (TDMSPKG, SPEAKER_GAIN),
    (Field(0x5703), 4),  // TDMDCG
    (Field(0x7204), 9),  // DCTRIP
    (Field(0x7254), 5),  // DCTRIP2
    (Field(0x72a4), 13), // DCTRIPT
    (Field(0x7005), 30), // DCVOF
    (Field(0x7065), 63), // DCVOS
    (Field(0x70c3), 15), // DCMCC
    (Field(0x5023), 4),  // BSST
];
/// The container's dsp_bypass_P profile up to its default section, without
/// DCA=1 (boost stays off), AMPE=1 (held back to `enable`) and MTPEX=1.
pub const BYPASS: [(Field, u16); 7] = [
    (AMPINSEL, 0),
    (Field(0x5781), 0), // DCINSEL
    (HPFBYP, 1),
    (CFE, 0),
    (AMPC, 0),
    (Field(0x5ac1), 0), // LPM1MODE
    (Field(0x5881), 0), // LNMODE
];
/// Fields `enable` and `disable` change, with the values they may take.
const RUN: [(Field, &[u16]); 6] =
    [(PWDN, &[0, 1]), (SBSL, &[0, 1]), (MANSCONF, &[1]), (MANAOOSC, &[0, 1]), (AMPE, &[0, 1]), (RST, &[1])];
/// Status registers the start-up reads.
const STATUS: [u8; 2] = [CLKS.register(), MANSTATE.register()];

/// Registers the bypass start-up reads: those it changes, the revision,
/// the key source and the status registers.
pub fn read_allowed(register: u8) -> bool {
    register == REVISION
        || register == KEY_SOURCE
        || STATUS.contains(&register)
        || INIT_1A94.iter().any(|(r, _)| *r == register)
        || fields().any(|(f, _)| f.register() == register)
}
fn fields() -> impl Iterator<Item = (Field, &'static [u16])> {
    DEVICE
        .iter()
        .chain(BYPASS.iter())
        .map(|(f, v)| (*f, core::slice::from_ref(v)))
        .chain(RUN.iter().copied())
        .chain([(AUDFS, &[AUDFS_48K][..]), (FRACTDEL, &[][..])])
}

/// What the register fence has seen of the amplifier: the last value read
/// or written per register. An I2C reset forgets everything.
#[derive(Clone, Copy, Debug)]
pub struct Shadow([Option<u16>; 256]);
impl Default for Shadow {
    fn default() -> Self {
        Self([None; 256])
    }
}
impl Shadow {
    pub fn seen(&mut self, register: u8, value: u16) {
        self.0[register as usize] = Some(value);
    }
    pub fn get(&self, register: u8) -> Option<u16> {
        self.0[register as usize]
    }
    /// Whether this write is one the start-up makes: a raw write of the
    /// I2C reset, the keys or the rev 0x1a94 table, or a change, from the
    /// value last seen, only of fields listed above to the values listed.
    /// FRACTDEL takes any value (tfaRunStartup restores what it read); every
    /// other field has a fixed value, so DCA (boost), CFE and any speaker gain
    /// but SPEAKER_GAIN are refused.
    pub fn write_allowed(&self, register: u8, value: u16) -> bool {
        if (register, value) == I2C_RESET || (register, value) == KEY || INIT_1A94.contains(&(register, value)) {
            return true;
        }
        if register == KEY_TARGET {
            return self.get(KEY_SOURCE).is_some_and(|k| value == k ^ KEY_XOR);
        }
        let Some(old) = self.get(register) else { return false };
        let changed = old ^ value;
        let mut covered = 0;
        for (field, values) in fields().filter(|(f, _)| f.register() == register) {
            if changed & field.mask() == 0 {
                continue;
            }
            if field != FRACTDEL && !values.contains(&field.get(value)) {
                return false;
            }
            covered |= field.mask();
        }
        changed & !covered == 0
    }
    /// After an approved write.
    pub fn wrote(&mut self, register: u8, value: u16) {
        if (register, value) == I2C_RESET {
            *self = Self::default();
        } else {
            self.seen(register, value);
        }
    }
}

/// REVISIONNUMBER, whole.
pub fn revision(bus: &mut impl I2c) -> Result<u16> {
    read(bus, REVISION)
}
/// Whether a REVISIONNUMBER value names a TFA9894, as the stock probe decides.
pub fn is_tfa9894(revision: u16) -> bool {
    revision as u8 == FAMILY
}
fn read(bus: &mut impl I2c, register: u8) -> Result<u16> {
    let mut value = [0; 2];
    bus.write_read(ADDRESS, &[register], &mut value)?;
    Ok(u16::from_be_bytes(value))
}
fn write(bus: &mut impl I2c, register: u8, value: u16) -> Result<()> {
    let [hi, lo] = value.to_be_bytes();
    bus.write(ADDRESS, &[register, hi, lo])?;
    Ok(())
}
/// tfa_set_bf: read, and write only if the register changes.
fn set(bus: &mut impl I2c, field: Field, value: u16) -> Result<()> {
    let old = read(bus, field.register())?;
    let new = field.with(old, value);
    if new != old {
        write(bus, field.register(), new)?;
    }
    Ok(())
}
fn get(bus: &mut impl I2c, field: Field) -> Result<u16> {
    Ok(field.get(read(bus, field.register())?))
}

/// Step 1, with the amplifier powered down (PWDN=1), disabled (AMPE=0) and
/// its boost off (DCA=0), all read back. Only for rev 0x1a94.
pub fn prepare_bypass(bus: &mut impl I2c) -> Result<u16> {
    let revision = revision(bus)?;
    if revision != REVISION_1A94 {
        return Err(Error::Unsupported);
    }
    let rates = read(bus, AUDFS.register())?;
    write(bus, I2C_RESET.0, I2C_RESET.1)?;
    set(bus, RST, 1)?;
    write(bus, KEY.0, KEY.1)?;
    let key = read(bus, KEY_SOURCE)?;
    write(bus, KEY_TARGET, key ^ KEY_XOR)?;
    for (register, value) in INIT_1A94 {
        write(bus, register, value)?;
    }
    set(bus, AUDFS, AUDFS.get(rates))?;
    set(bus, FRACTDEL, FRACTDEL.get(rates))?;
    for (field, value) in DEVICE.iter().chain(BYPASS.iter()) {
        set(bus, *field, *value)?;
    }
    let control = read(bus, PWDN.register())?;
    if PWDN.get(control) != 1 || AMPE.get(control) != 0 || DCA.get(control) != 0 || CFE.get(control) != 0 {
        return Err(Error::Readback);
    }
    if get(bus, AUDFS)? != AUDFS_48K || get(bus, TDMSPKG)? != SPEAKER_GAIN || get(bus, AMPINSEL)? != 0 {
        return Err(Error::Readback);
    }
    Ok(revision)
}

/// After `enable`: the status register (CLKS, SWS, AMPS ...), MANSTATE, and
/// how many reads CLKS took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    pub status: u16,
    pub manstate: u16,
    pub clock_polls: u32,
}
/// tfa_dev_set_state's 50 + 1 CLKS reads.
const CLOCK_POLLS: u32 = 51;
/// Step 2, once the I2S clocks run: leave powerdown, wait for CLKS, then
/// the amplifier on (AMPE=1, the profile's value held back until now).
pub fn enable(bus: &mut impl I2c) -> Result<Running> {
    set(bus, SBSL, 0)?;
    set(bus, MANSCONF, 1)?;
    set(bus, PWDN, 0)?;
    let mut clock_polls = 0;
    loop {
        clock_polls += 1;
        if get(bus, CLKS)? == 1 {
            break;
        }
        if clock_polls >= CLOCK_POLLS {
            return Err(Error::Timeout);
        }
    }
    set(bus, MANAOOSC, 0)?;
    set(bus, PWDN, 0)?;
    set(bus, MANSCONF, 1)?;
    set(bus, SBSL, 1)?;
    set(bus, AMPE, 1)?;
    let control = read(bus, PWDN.register())?;
    if AMPE.get(control) != 1 || DCA.get(control) != 0 || CFE.get(control) != 0 || get(bus, TDMSPKG)? != SPEAKER_GAIN {
        return Err(Error::Readback);
    }
    Ok(Running { status: read(bus, CLKS.register())?, manstate: get(bus, MANSTATE)?, clock_polls })
}
/// Step 3: amplifier off first, then powerdown and the oscillator; AMPE=0
/// and PWDN=1 read back. Every write is attempted even if one fails.
pub fn disable(bus: &mut impl I2c) -> Result<()> {
    let amplifier = set(bus, AMPE, 0);
    let power = set(bus, PWDN, 1);
    let oscillator = set(bus, MANAOOSC, 1);
    amplifier?;
    power?;
    oscillator?;
    let control = read(bus, PWDN.register())?;
    if AMPE.get(control) != 0 || PWDN.get(control) != 1 {
        return Err(Error::Active);
    }
    Ok(())
}
