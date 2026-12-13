// SPDX-License-Identifier: GPL-2.0-only
//! Pure, trait-abstracted NXP TFA9897 Smart PA speaker amplifier driver (`0x34` on `i2c2`)
//! for Fossil Gen 6 (`hoki`), operating in manufacturer-safe CoolFlux DSP bypass mode
//! matching upstream Linux `sound/soc/codecs/tfa989x.c` (no proprietary `.cnt` blobs required).

pub const TFA9897_I2C_ADDR: u8 = 0x34;
pub const TFA9897_REVISION_LOW: u8 = 0x97;

// 16-bit big-endian register addresses
pub const REG_STATUS: u8 = 0x00;
pub const REG_BATTERY_V: u8 = 0x01;
pub const REG_TEMPERATURE: u8 = 0x02;
pub const REG_REVISION: u8 = 0x03;
pub const REG_I2SREG: u8 = 0x04;
pub const REG_AUDIO_CTR: u8 = 0x06;
pub const REG_SYS_CTRL: u8 = 0x09;
pub const REG_I2S_SEL: u8 = 0x0a;
pub const REG_TDM_CFG: u8 = 0x14;
pub const REG_CURRENTSENSE3: u8 = 0x48;
pub const REG_CURRENTSENSE4: u8 = 0x49;

// REG_STATUS (0x00) bits
pub const STATUS_VDDS: u16 = 1 << 0;
pub const STATUS_PLLS: u16 = 1 << 1;
pub const STATUS_OTDS: u16 = 1 << 2;
pub const STATUS_OVDS: u16 = 1 << 3;
pub const STATUS_UVDS: u16 = 1 << 4;
pub const STATUS_CLKS: u16 = 1 << 6;
pub const STATUS_AMPS: u16 = 1 << 12;
pub const STATUS_DCCS: u16 = 1 << 14;

// REG_SYS_CTRL (0x09) bits
pub const SYS_CTRL_PWDN: u16 = 1 << 0;
pub const SYS_CTRL_I2CR: u16 = 1 << 1;
pub const SYS_CTRL_CFE: u16 = 1 << 2;
pub const SYS_CTRL_AMPE: u16 = 1 << 3;
pub const SYS_CTRL_DCA: u16 = 1 << 4;
pub const SYS_CTRL_SBSL: u16 = 1 << 5;
pub const SYS_CTRL_AMPC: u16 = 1 << 6;

// REG_I2SREG (0x04) fields
pub const I2SREG_CHSA_MASK: u16 = 0x00c0; // bits [7:6] = 0 -> Left I2S bypass directly to amp
pub const I2SREG_I2SSR_MASK: u16 = 0xf000; // bits [15:12]: 3 = 16 kHz, 8 = 48 kHz
pub const I2SREG_I2SSR_16KHZ: u16 = 3 << 12;
pub const I2SREG_I2SSR_48KHZ: u16 = 8 << 12;

// REG_I2S_SEL (0x0a) fields
pub const I2S_SEL_SPKR_8OHM: u16 = 0x0600; // bits [10:9] = 3 (8 ohm)
pub const I2S_SEL_DCFG_MASK: u16 = 0x7800; // bits [14:11] = 0 (DCDC comp off)

pub trait TfaBus {
    type Error;
    fn read_reg16(&mut self, reg: u8) -> Result<u16, Self::Error>;
    fn write_reg16(&mut self, reg: u8, val: u16) -> Result<(), Self::Error>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TfaStatus {
    pub raw: u16,
    pub rev: u16,
    pub vdds: bool,
    pub pll_locked: bool,
    pub clk_stable: bool,
    pub amp_switching: bool,
    pub dcdc_active: bool,
}

impl TfaStatus {
    pub const fn decode(rev: u16, raw: u16) -> Self {
        Self {
            raw,
            rev,
            vdds: (raw & STATUS_VDDS) != 0,
            pll_locked: (raw & STATUS_PLLS) != 0,
            clk_stable: (raw & STATUS_CLKS) != 0,
            amp_switching: (raw & STATUS_AMPS) != 0,
            dcdc_active: (raw & STATUS_DCCS) != 0,
        }
    }
}

/// Probe `TFA9897` revision register (`0x03`), returning `Ok(Some(rev))` if `low_byte == 0x97`.
pub fn probe<B: TfaBus>(bus: &mut B) -> Result<Option<u16>, B::Error> {
    let rev = bus.read_reg16(REG_REVISION)?;
    if (rev & 0xff) == TFA9897_REVISION_LOW as u16 {
        Ok(Some(rev))
    } else {
        Ok(None)
    }
}

/// Initialize `TFA9897` in safe CoolFlux DSP bypass mode (matching upstream Linux `tfa9897_init` +
/// `tfa989x_dsp_bypass`) configured for 16 kHz I2S Left-channel input, leaving amp powered down
/// until `set_power(bus, true)` is called with active I2S clocks.
pub fn init_bypass_16khz<B: TfaBus>(bus: &mut B) -> Result<(), B::Error> {
    // 1. Reduce boost slewrate to protect booster (required by TFA9897 silicon errata).
    bus.write_reg16(REG_CURRENTSENSE3, 0x0300)?;
    // 2. Enable clipping in CURRENTSENSE4.
    let cs4 = bus.read_reg16(REG_CURRENTSENSE4)?;
    bus.write_reg16(REG_CURRENTSENSE4, cs4 & !0x0001)?;
    // 3. Clear TDM register for standard I2S.
    bus.write_reg16(REG_TDM_CFG, 0x0000)?;
    // 4. Bypass CoolFlux DSP: CHSA=0 (Left I2S -> amp), I2SSR=3 (16 kHz).
    let i2s = bus.read_reg16(REG_I2SREG)?;
    let next_i2s = (i2s & !(I2SREG_CHSA_MASK | I2SREG_I2SSR_MASK)) | I2SREG_I2SSR_16KHZ;
    bus.write_reg16(REG_I2SREG, next_i2s)?;
    // 5. DCDC compensation off, speaker impedance = 8 ohm.
    let sel = bus.read_reg16(REG_I2S_SEL)?;
    let next_sel = (sel & !(I2S_SEL_DCFG_MASK | I2S_SEL_SPKR_8OHM)) | I2S_SEL_SPKR_8OHM;
    bus.write_reg16(REG_I2S_SEL, next_sel)?;
    // 6. Disable CoolFlux DSP + boost follower mode, keep PWDN=1 & AMPE=0 while idle.
    let sys = bus.read_reg16(REG_SYS_CTRL)?;
    let next_sys = (sys & !(SYS_CTRL_DCA | SYS_CTRL_CFE | SYS_CTRL_AMPC | SYS_CTRL_AMPE)) | SYS_CTRL_PWDN;
    bus.write_reg16(REG_SYS_CTRL, next_sys)?;
    Ok(())
}

/// Enable or disable the TFA9897 Class-D speaker output (call `enable=true` only while Quaternary MI2S BCLK is live).
pub fn set_power<B: TfaBus>(bus: &mut B, enable: bool) -> Result<u16, B::Error> {
    let sys = bus.read_reg16(REG_SYS_CTRL)?;
    let next = if enable {
        (sys & !(SYS_CTRL_PWDN | SYS_CTRL_CFE | SYS_CTRL_DCA | SYS_CTRL_AMPC)) | SYS_CTRL_AMPE
    } else {
        (sys & !SYS_CTRL_AMPE) | SYS_CTRL_PWDN
    };
    bus.write_reg16(REG_SYS_CTRL, next)?;
    bus.read_reg16(REG_STATUS)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockTfa {
        regs: [u16; 0x50],
    }

    impl MockTfa {
        fn new() -> Self {
            let mut regs = [0u16; 0x50];
            regs[REG_REVISION as usize] = 0x0b97;
            regs[REG_SYS_CTRL as usize] = 0x024d;
            regs[REG_I2SREG as usize] = 0x80c0;
            regs[REG_CURRENTSENSE4 as usize] = 0x0001;
            regs[REG_STATUS as usize] = STATUS_VDDS | STATUS_PLLS | STATUS_CLKS | STATUS_AMPS;
            Self { regs }
        }
    }

    impl TfaBus for MockTfa {
        type Error = ();
        fn read_reg16(&mut self, reg: u8) -> Result<u16, ()> {
            Ok(self.regs[reg as usize])
        }
        fn write_reg16(&mut self, reg: u8, val: u16) -> Result<(), ()> {
            self.regs[reg as usize] = val;
            Ok(())
        }
    }

    #[test]
    fn probes_and_configures_tfa9897_bypass_mode() {
        let mut dev = MockTfa::new();
        assert_eq!(probe(&mut dev), Ok(Some(0x0b97)));
        init_bypass_16khz(&mut dev).unwrap();
        assert_eq!(dev.regs[REG_CURRENTSENSE3 as usize], 0x0300);
        assert_eq!(dev.regs[REG_CURRENTSENSE4 as usize] & 1, 0);
        assert_eq!(dev.regs[REG_I2SREG as usize] & I2SREG_I2SSR_MASK, I2SREG_I2SSR_16KHZ);
        assert_eq!(dev.regs[REG_I2SREG as usize] & I2SREG_CHSA_MASK, 0);
        assert_ne!(dev.regs[REG_SYS_CTRL as usize] & SYS_CTRL_PWDN, 0);

        let st = TfaStatus::decode(0x0b97, set_power(&mut dev, true).unwrap());
        assert_eq!(dev.regs[REG_SYS_CTRL as usize] & SYS_CTRL_PWDN, 0);
        assert_ne!(dev.regs[REG_SYS_CTRL as usize] & SYS_CTRL_AMPE, 0);
        assert!(st.pll_locked && st.clk_stable && st.amp_switching);
    }
}
