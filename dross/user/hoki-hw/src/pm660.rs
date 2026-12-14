// SPDX-License-Identifier: GPL-2.0-only
//! PM660 PMIC peripherals for Fossil Gen 6 (`hoki`):
//! - RTC (`sid=0, 0x6000`): hardware epoch clock (`0x6048..0x604b`)
//! - Fuel Gauge Gen3 (`sid=0, 0x4000` batt-soc, `0x4100` batt-info): SOC %, VBATT mV, IBATT mA, TEMP
//! - Power-On (`sid=0, 0x0800`): live crown (`KPDPWR`) / `RESIN` button status (`0x0810`)
//! - ERM Haptics (`sid=1, 0xc000`): bounded safe direct-play patterns & guaranteed quiesce

use crate::protocol::{HapticPattern, PmicTelemetry};
use crate::spmi_v2::{SpmiArbiter, SpmiError, SpmiRegs};

// PM660 slave IDs and peripheral addresses from sda429-hoki.dts & fossil kernel drivers.
pub const SID_PM660_0: u8 = 0;
pub const SID_PM660_1: u8 = 1;

// PON (`qcom,power-on@800`)
pub const PON_INT_RT_STS: u16 = 0x0810;
pub const PON_KPDPWR_BIT: u8 = 1 << 0;
pub const PON_RESIN_BIT: u8 = 1 << 1;

// RTC (`qcom,pm660_rtc_rw@6000`)
pub const RTC_READ_ADDR: u16 = 0x6048;

// Fuel Gauge Gen3 (`qpnp,fg`, `fg-reg.h` / `fg-util.c`)
pub const FG_MONOTONIC_SOC: u16 = 0x4009; // +0x0a is shadow copy
pub const FG_BATT_TEMP_LSB: u16 = 0x4150; // +0x51 MSB bits [2:0]
pub const FG_VBATT_LSB: u16 = 0x41a0;     // +0xa1 MSB; +0xa6..a7 shadow copy
pub const FG_VBATT_LSB_CP: u16 = 0x41a6;
pub const FG_IBATT_LSB: u16 = 0x41a2;     // +0xa3 MSB; +0xa8..a9 shadow copy
pub const FG_IBATT_LSB_CP: u16 = 0x41a8;

// SMB2 charger USBIN status (`qcom,qpnp-smb2` at 0x1300)
pub const SMB2_USBIN_RT_STS: u16 = 0x1310;
pub const SMB2_USBIN_PLUGIN_BIT: u8 = 1 << 4;

// PM660 Haptics (`qcom,pm660-haptics` at sid=1, 0xc000; `leds-qpnp-haptics.c`)
pub const HAP_STATUS_1: u16 = 0xc00a;
pub const HAP_EN_CTL: u16 = 0xc046;
pub const HAP_EN_BIT: u8 = 1 << 7;
pub const HAP_EN_CTL2: u16 = 0xc048;
pub const HAP_BRAKE_EN_BIT: u8 = 1 << 0;
pub const HAP_CFG1: u16 = 0xc04c;
pub const HAP_CFG1_ERM: u8 = 1 << 0;
pub const HAP_SEL: u16 = 0xc04e;
pub const HAP_VMAX_CFG: u16 = 0xc051;
pub const HAP_PLAY: u16 = 0xc070;
pub const HAP_PLAY_BIT: u8 = 1 << 7;

/// Safe Fossil Gen 6 ERM limits from `sda429-hoki.dts` (`qcom,vmax-mv = <3200>`).
pub const HAP_VMAX_MAX_MV: u16 = 3132; // 27 * 116 mV <= 3200 mV
pub const HAP_MAX_PULSE_MS: u32 = 240;

/// One step in a haptic pattern: vibrate for `on_ms`, then pause for `off_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HapticStep {
    pub on_ms: u32,
    pub off_ms: u32,
    pub vmax_scale_pct: u8,
}

/// Bounded waveform step sequence for each named watch haptic pattern.
pub fn pattern_steps(pattern: HapticPattern) -> &'static [HapticStep] {
    match pattern {
        HapticPattern::Click => &[HapticStep { on_ms: 48, off_ms: 0, vmax_scale_pct: 100 }],
        HapticPattern::Tick => &[HapticStep { on_ms: 36, off_ms: 0, vmax_scale_pct: 90 }],
        HapticPattern::DoubleTap => &[
            HapticStep { on_ms: 38, off_ms: 55, vmax_scale_pct: 95 },
            HapticStep { on_ms: 42, off_ms: 0, vmax_scale_pct: 100 },
        ],
        HapticPattern::Heartbeat => &[
            HapticStep { on_ms: 45, off_ms: 70, vmax_scale_pct: 85 },
            HapticStep { on_ms: 65, off_ms: 0, vmax_scale_pct: 100 },
        ],
        HapticPattern::Buzz => &[HapticStep { on_ms: 160, off_ms: 0, vmax_scale_pct: 100 }],
    }
}

/// Encode ERM VMAX setting (`116 mV` steps in bits `[5:1]`, safely capped at `HAP_VMAX_MAX_MV`).
pub fn encode_vmax_reg(strength_pct: u8) -> u8 {
    let pct = strength_pct.clamp(15, 100) as u32;
    let target_mv = ((HAP_VMAX_MAX_MV as u32) * pct) / 100;
    let steps = (target_mv / 116).clamp(1, 27) as u8;
    steps << 1
}

/// Convert raw FG Gen3 `MONOTONIC_SOC` byte (`0..=255`) to `0..=100%` (exact `fg-util.c` formula).
pub fn decode_msoc(raw: u8) -> u8 {
    match raw {
        0 => 0,
        255 => 100,
        v => ((((v as u32 - 1) * 98) + 126) / 253 + 1).min(100) as u8,
    }
}

/// Convert raw 16-bit FG Gen3 VBATT register to millivolts (`raw * 122.070 uV`).
pub fn decode_vbatt_mv(raw: u16) -> u16 {
    let mv = ((raw as u64) * 122_070 + 500_000) / 1_000_000;
    mv.min(u16::MAX as u64) as u16
}

/// Convert raw signed 16-bit FG Gen3 IBATT register to milliamps (`raw * 488.281 uA`).
pub fn decode_ibatt_ma(raw: i16) -> i16 {
    let ua = (raw as i64) * 488_281;
    let ma = if ua >= 0 {
        (ua + 500_000) / 1_000_000
    } else {
        (ua - 500_000) / 1_000_000
    };
    ma.clamp(i16::MIN as i64, i16::MAX as i64) as i16
}

/// Convert raw 11-bit FG Gen3 BATT_TEMP register (0.25 K LSB) to tenths of a degree C.
pub fn decode_batt_temp_deci_c(lsb: u8, msb: u8) -> i16 {
    let raw = (((msb & 0x07) as i32) << 8) | (lsb as i32);
    // 0.25 K per count -> deci-Celsius = raw * 10 / 4 - 2731.5
    let deci_k = (raw * 10 + 2) / 4;
    (deci_k - 2732).clamp(-400, 1250) as i16
}

/// Read PM660 RTC epoch seconds with rollover re-read guard (`qpnp-rtc.c`).
pub fn read_rtc_secs<R: SpmiRegs>(arb: &mut SpmiArbiter<R>) -> Result<u64, SpmiError> {
    let mut b1 = [0u8; 4];
    arb.read(SID_PM660_0, RTC_READ_ADDR, &mut b1)?;
    let mut b2 = [0u8; 4];
    arb.read(SID_PM660_0, RTC_READ_ADDR, &mut b2)?;
    if b1[0] != b2[0] {
        // LSB ticked between reads; use the coherent second snapshot.
        Ok(u32::from_le_bytes(b2) as u64)
    } else {
        Ok(u32::from_le_bytes(b1) as u64)
    }
}

fn read_shadow_u16<R: SpmiRegs>(arb: &mut SpmiArbiter<R>, primary: u16, shadow: u16) -> Result<u16, SpmiError> {
    let mut a = [0u8; 2];
    let mut b = [0u8; 2];
    for _ in 0..5 {
        arb.read(SID_PM660_0, primary, &mut a)?;
        arb.read(SID_PM660_0, shadow, &mut b)?;
        if a == b {
            return Ok(u16::from_le_bytes(a));
        }
    }
    Ok(u16::from_le_bytes(a))
}

/// Read live PM660 telemetry snapshot (best-effort across sub-peripherals).
pub fn read_telemetry<R: SpmiRegs>(arb: &mut SpmiArbiter<R>, haptics_count: u32) -> PmicTelemetry {
    let mut t = PmicTelemetry { hw_present: true, haptics_count, ..PmicTelemetry::default() };

    if let Ok(secs) = read_rtc_secs(arb) {
        t.rtc_epoch_secs = secs;
    }

    // Shadow-verified monotonic SOC
    let mut soc = [0u8; 2];
    for _ in 0..5 {
        if arb.read(SID_PM660_0, FG_MONOTONIC_SOC, &mut soc).is_ok() && soc[0] == soc[1] {
            t.soc_pct = decode_msoc(soc[0]);
            break;
        }
    }

    if let Ok(raw_v) = read_shadow_u16(arb, FG_VBATT_LSB, FG_VBATT_LSB_CP) {
        t.vbatt_mv = decode_vbatt_mv(raw_v);
    }

    if let Ok(raw_i) = read_shadow_u16(arb, FG_IBATT_LSB, FG_IBATT_LSB_CP) {
        t.ibatt_ma = decode_ibatt_ma(raw_i as i16);
    }

    let mut tb = [0u8; 2];
    if arb.read(SID_PM660_0, FG_BATT_TEMP_LSB, &mut tb).is_ok() {
        t.temp_deci_c = decode_batt_temp_deci_c(tb[0], tb[1]);
    }

    if let Ok(pon) = arb.read_u8(SID_PM660_0, PON_INT_RT_STS) {
        t.pon_keys = pon & (PON_KPDPWR_BIT | PON_RESIN_BIT);
    }

    let usbin_present = arb
        .read_u8(SID_PM660_0, SMB2_USBIN_RT_STS)
        .is_ok_and(|v| (v & SMB2_USBIN_PLUGIN_BIT) != 0);
    t.charging = usbin_present || t.ibatt_ma < -15;
    t
}

/// Pulse PM660 GPIO 5 (`0xc400`, `GPIO_LV`, `qcom,bg-reset-gpio`) LOW then HIGH
/// to bring the Blackghost `QCC1110` co-processor out of clean hardware reset.
/// Returns the resulting `STATUS1` (`0xc408`) byte on success.
pub fn pulse_bg_reset<R: SpmiRegs, F: FnMut(u32)>(
    arb: &mut SpmiArbiter<R>,
    mut sleep_ms: F,
) -> Result<u8, SpmiError> {
    const BG_RST_BASE: u16 = 0xc400;
    // Drive LOW for 20 ms, then release back to stock input/pull-up HIGH state (STATUS1=0x81).
    arb.write_u8(SID_PM660_0, BG_RST_BASE + 0x44, 0x00)?; // DIG_OUT_SRC_CTL = normal (LOW)
    arb.write_u8(SID_PM660_0, BG_RST_BASE + 0x40, 0x01)?; // MODE_CTL = OUTPUT
    arb.write_u8(SID_PM660_0, BG_RST_BASE + 0x46, 0x80)?; // EN_CTL = enabled
    sleep_ms(20);
    arb.write_u8(SID_PM660_0, BG_RST_BASE + 0x40, 0x00)?; // MODE_CTL = INPUT (external pull-up HIGH)
    sleep_ms(30);
    arb.read_u8(SID_PM660_0, BG_RST_BASE + 0x08)
}

/// Unconditionally stop the PM660 ERM haptic motor (called on startup, after each pulse, and on stop/quiesce).
pub fn haptics_stop<R: SpmiRegs>(arb: &mut SpmiArbiter<R>) -> Result<(), SpmiError> {
    arb.write_u8(SID_PM660_1, HAP_PLAY, 0x00)?;
    arb.write_u8(SID_PM660_1, HAP_EN_CTL, 0x00)?;
    Ok(())
}

/// Play a bounded haptic pattern on the PM660 ERM motor, sleeping with `sleep_ms`.
/// Always stops the motor before returning, even if an intermediate write fails.
pub fn haptics_play<R: SpmiRegs, F: FnMut(u32)>(
    arb: &mut SpmiArbiter<R>,
    pattern: HapticPattern,
    strength_pct: u8,
    sleep_ms: F,
) -> Result<(), SpmiError> {
    haptics_play_with_status(arb, pattern, strength_pct, sleep_ms).map(|_| ())
}

/// Same as [`haptics_play`], also returning `(STATUS_1, EN_CTL, PLAY)` read mid-pulse on step 0.
pub fn haptics_play_with_status<R: SpmiRegs, F: FnMut(u32)>(
    arb: &mut SpmiArbiter<R>,
    pattern: HapticPattern,
    strength_pct: u8,
    mut sleep_ms: F,
) -> Result<(u8, u8, u8), SpmiError> {
    // Fossil Gen 6 PM660 ERM coin motor requires >=80% Vmax (~2.5 V) to overcome static friction.
    let base_pct = strength_pct.clamp(80, 100) as u32;
    let mut mid = (0u8, 0u8, 0u8);
    // Configure ERM mode, direct waveform source (0), preserve stock EN_CTL2 (0x03).
    let init_res = (|| -> Result<(), SpmiError> {
        arb.write_u8(SID_PM660_1, HAP_PLAY, 0x00)?;
        arb.write_u8(SID_PM660_1, HAP_CFG1, HAP_CFG1_ERM)?;
        arb.write_u8(SID_PM660_1, HAP_SEL, 0x00)?;
        arb.write_u8(SID_PM660_1, HAP_EN_CTL2, 0x03)?;
        for (idx, step) in pattern_steps(pattern).iter().enumerate() {
            let eff_pct = ((base_pct * (step.vmax_scale_pct as u32)) / 100).clamp(20, 100) as u8;
            let vmax = encode_vmax_reg(eff_pct);
            let dur = step.on_ms.min(HAP_MAX_PULSE_MS);
            arb.write_u8(SID_PM660_1, HAP_VMAX_CFG, vmax)?;
            arb.write_u8(SID_PM660_1, HAP_EN_CTL, HAP_EN_BIT)?;
            arb.write_u8(SID_PM660_1, HAP_PLAY, HAP_PLAY_BIT)?;
            if idx == 0 {
                mid = (
                    arb.read_u8(SID_PM660_1, HAP_STATUS_1).unwrap_or(0xff),
                    arb.read_u8(SID_PM660_1, HAP_EN_CTL).unwrap_or(0xff),
                    arb.read_u8(SID_PM660_1, HAP_PLAY).unwrap_or(0xff),
                );
            }
            sleep_ms(dur);
            arb.write_u8(SID_PM660_1, HAP_PLAY, 0x00)?;
            arb.write_u8(SID_PM660_1, HAP_EN_CTL, 0x00)?;
            if step.off_ms > 0 {
                sleep_ms(step.off_ms.min(200));
            }
        }
        Ok(())
    })();
    let _ = haptics_stop(arb);
    init_res.map(|()| mid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spmi_v2::{APID_STRIDE, CNFG_OWNERSHIP, CORE_CHANNEL_MAP, CORE_VERSION, MAX_APIDS, REG_CMD, REG_RDATA0, REG_STATUS, REG_WDATA0, Region, STATUS_DONE};
    use std::{collections::BTreeMap, vec::Vec};

    struct MockPm660 {
        map: [u32; MAX_APIDS],
        mem: BTreeMap<(u16, u8), u8>,
        writes: Vec<(u16, u8, u8)>,
        rdata0: u32,
        wdata0: u32,
    }

    impl MockPm660 {
        fn new() -> Self {
            let mut m = Self {
                map: [0; MAX_APIDS],
                mem: BTreeMap::new(),
                writes: Vec::new(),
                rdata0: 0,
                wdata0: 0,
            };
            m.add(0, 0, 0x08); // PON
            m.add(1, 0, 0x13); // SMB2 USBIN
            m.add(2, 0, 0x40); // FG batt-soc
            m.add(3, 0, 0x41); // FG batt-info
            m.add(4, 0, 0x60); // RTC
            m.add(5, 1, 0xc0); // Haptics
            m
        }
        fn add(&mut self, apid: usize, sid: u8, periph: u8) {
            self.map[apid] = ((sid as u32) << 16) | ((periph as u32) << 8);
        }
        fn set(&mut self, sid: u8, addr: u16, bytes: &[u8]) {
            let ppid = ((sid as u16) << 8) | (addr >> 8);
            let off = (addr & 0xff) as u8;
            for (i, &b) in bytes.iter().enumerate() {
                self.mem.insert((ppid, off.wrapping_add(i as u8)), b);
            }
        }
    }

    impl SpmiRegs for MockPm660 {
        fn read32(&mut self, region: Region, offset: u64) -> u32 {
            match region {
                Region::Core if offset == CORE_VERSION => 0x2001_0000,
                Region::Core if offset >= CORE_CHANNEL_MAP => self.map[((offset - CORE_CHANNEL_MAP) / 4) as usize],
                Region::Cnfg if offset >= CNFG_OWNERSHIP => 0,
                Region::Obsrvr => match offset % APID_STRIDE {
                    REG_STATUS => STATUS_DONE,
                    REG_RDATA0 => self.rdata0,
                    _ => 0,
                },
                Region::Chnls => match offset % APID_STRIDE {
                    REG_STATUS => STATUS_DONE,
                    _ => 0,
                },
                _ => 0,
            }
        }
        fn write32(&mut self, region: Region, offset: u64, value: u32) {
            let apid = (offset / APID_STRIDE) as usize;
            let reg = offset % APID_STRIDE;
            match (region, reg) {
                (Region::Obsrvr, REG_CMD) => {
                    let ppid = ((self.map[apid] >> 8) & 0xfff) as u16;
                    let off = ((value >> 4) & 0xff) as u8;
                    let len = ((value & 7) + 1) as usize;
                    let mut buf = [0u8; 4];
                    for i in 0..len.min(4) {
                        buf[i] = *self.mem.get(&(ppid, off.wrapping_add(i as u8))).unwrap_or(&0);
                    }
                    self.rdata0 = u32::from_le_bytes(buf);
                }
                (Region::Chnls, REG_WDATA0) => self.wdata0 = value,
                (Region::Chnls, REG_CMD) => {
                    let ppid = ((self.map[apid] >> 8) & 0xfff) as u16;
                    let off = ((value >> 4) & 0xff) as u8;
                    let val = (self.wdata0 & 0xff) as u8;
                    self.mem.insert((ppid, off), val);
                    self.writes.push((ppid, off, val));
                }
                _ => {}
            }
        }
        fn pause(&mut self) {}
    }

    #[test]
    fn fuel_gauge_unit_conversions() {
        assert_eq!(decode_msoc(0), 0);
        assert_eq!(decode_msoc(255), 100);
        assert_eq!(decode_msoc(128), 50);
        assert_eq!(decode_vbatt_mv(32768), 4000);
        assert_eq!(decode_ibatt_ma(-512), -250);
        assert_eq!(decode_ibatt_ma(205), 100);
        // 300.0 K = 1200 raw (0x4b0) -> 26.8 C = 268 deci-C
        assert_eq!(decode_batt_temp_deci_c(0xb0, 0x04), 268);
    }

    #[test]
    fn telemetry_and_haptics_sequence() {
        let mut mock = MockPm660::new();
        mock.set(0, RTC_READ_ADDR, &1_765_550_400u32.to_le_bytes());
        mock.set(0, FG_MONOTONIC_SOC, &[200, 200]);
        mock.set(0, FG_VBATT_LSB, &33997u16.to_le_bytes()); // ~4150 mV
        mock.set(0, FG_VBATT_LSB_CP, &33997u16.to_le_bytes());
        mock.set(0, FG_IBATT_LSB, &(-205i16).to_le_bytes()); // -100 mA
        mock.set(0, FG_IBATT_LSB_CP, &(-205i16).to_le_bytes());
        mock.set(0, FG_BATT_TEMP_LSB, &[0xc8, 0x04]); // 1224 * 0.25K = 306K -> 32.8 C
        mock.set(0, PON_INT_RT_STS, &[PON_KPDPWR_BIT]);
        mock.set(0, SMB2_USBIN_RT_STS, &[SMB2_USBIN_PLUGIN_BIT]);

        let mut arb = SpmiArbiter::init(mock, 0);
        let t = read_telemetry(&mut arb, 3);
        assert!(t.hw_present);
        assert_eq!(t.rtc_epoch_secs, 1_765_550_400);
        assert_eq!(t.soc_pct, decode_msoc(200));
        assert_eq!(t.vbatt_mv, 4150);
        assert_eq!(t.ibatt_ma, -100);
        assert_eq!(t.temp_deci_c, 328);
        assert!(t.charging);
        assert_eq!(t.pon_keys, PON_KPDPWR_BIT);

        let mut slept = Vec::new();
        haptics_play(&mut arb, HapticPattern::DoubleTap, 100, |ms| slept.push(ms)).unwrap();
        assert_eq!(slept, std::vec![38, 55, 42]);
        // Motor must be off at end of play
        assert_eq!(arb.read_u8(SID_PM660_1, HAP_PLAY).unwrap(), 0);
        assert_eq!(arb.read_u8(SID_PM660_1, HAP_EN_CTL).unwrap(), 0);
    }
}
