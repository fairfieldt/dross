// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2021 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RFE5 factory-calibrated TX power planning, independent of packet submission.
//! The unchanged Linux PHY/table subgraph calculates indices and the unchanged
//! RTL8822C writer records its masked writes. Applying a plan touches TXAGC only.
extern crate alloc;
use crate::{Error, Io, Result};
use alloc::vec;
use core::ffi::c_void;

pub const RATE_COUNT: usize = 84;
pub const WRITE_COUNT: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Explicit operating country. The first supported configuration is US.
    pub country: [u8; 2],
    pub rfe: u8,
    pub paths: u8,
    pub channel: u8,
    /// Upstream rtw_bandwidth encoding: 0 means20MHz.
    pub bandwidth: u8,
}
impl Config {
    fn valid(&self) -> bool {
        self.country == *b"US" && self.rfe == 5 && self.paths == 2 && self.channel == 48 && self.bandwidth == 0
    }
}

/// Index/offset units are chipset TX gain indices (factor2), not an EIRP
/// measurement. `limit` is the normalized type5 FCC table bound.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RatePower {
    pub base: u8,
    pub offset: i8,
    pub limit: i8,
    pub remnant: i8,
    pub sar: i8,
    pub dpd: i8,
    /// Per-path requested index before the shared TXAGC difference minimum.
    pub index: u8,
    valid: u8,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegisterWrite {
    pub register: u32,
    pub mask: u32,
    /// Unshifted value, using Linux rtw_write32_mask semantics.
    pub value: u32,
}
#[repr(C)]
#[derive(Debug)]
pub struct Plan {
    config: Config,
    reserved: [u8; 2],
    rates: [[RatePower; RATE_COUNT]; 2],
    write_count: u32,
    writes: [RegisterWrite; WRITE_COUNT],
}
impl Plan {
    pub fn config(&self) -> Config {
        self.config
    }
    pub fn rate(&self, path: usize, rate: u8) -> Option<&RatePower> {
        self.rates.get(path)?.get(rate as usize).filter(|p| p.valid == 1)
    }
    pub fn writes(&self) -> &[RegisterWrite] {
        &self.writes[..self.write_count as usize]
    }

    /// The writer uses the smaller A/B difference at each rate. A path may
    /// therefore be programmed lower than its individually calculated index.
    pub fn applied_index(&self, path: usize, rate: u8) -> Option<u8> {
        self.rate(path, rate)?;
        let reference_register = [0x18e8, 0x41e8].get(path)?;
        let reference = self.writes().iter().find(|w| w.register == *reference_register)?.value as i16;
        let reg = 0x3a00 + (rate as u32 & !3);
        let packed = self.writes().iter().find(|w| w.register == reg && w.mask == u32::MAX)?.value;
        let byte = (packed >> ((rate % 4) * 8)) as u8;
        let difference = ((byte << 1) as i8) >> 1; // signed7-bit TXAGC
        u8::try_from(reference + difference as i16).ok()
    }

    fn validate(&self) -> Result<()> {
        if !self.config.valid() || self.write_count as usize != WRITE_COUNT {
            return Err(Error::InvalidConfiguration);
        }
        let mut non_control_registers = [0u32; 16];
        let mut non_control_count = 0;
        for write in &self.writes {
            let allowed = match write.register {
                0x1c90 => write.mask == 1 << 15 && write.value == 0,
                0x18a0 | 0x41a0 => write.mask == 0x7f0000 && write.value == 0,
                0x18e8 | 0x41e8 => write.mask == 0x1fc00 && write.value <= 127,
                r if (0x3a00..=0x3a18).contains(&r) || (0x3a2c..=0x3a3c).contains(&r) => {
                    r % 4 == 0 && write.mask == u32::MAX && write.value & 0x80808080 == 0
                }
                _ => false,
            };
            if !allowed {
                return Err(Error::InvalidConfiguration);
            }
            if write.register != 0x1c90 {
                if non_control_registers.contains(&write.register) || non_control_count >= 16 {
                    return Err(Error::InvalidConfiguration);
                }
                non_control_registers[non_control_count] = write.register;
                non_control_count += 1;
            }
        }
        if non_control_count != 16 {
            return Err(Error::InvalidConfiguration);
        }
        for path in 0..2 {
            for rate in 0..RATE_COUNT as u8 {
                let supported = (4..=0x1b).contains(&rate) || (0x2c..=0x3f).contains(&rate);
                if self.rates[path][rate as usize].valid != u8::from(supported) {
                    return Err(Error::InvalidConfiguration);
                }
                if let Some(p) = self.rate(path, rate) {
                    let sum = p.base as i16 + p.offset.min(p.limit).min(p.sar) as i16 + p.dpd as i16 + p.remnant as i16;
                    let reference = self.rate(path, 0x13).ok_or(Error::InvalidConfiguration)?.index;
                    let difference = p.index as i16 - reference as i16;
                    if sum < 0
                        || p.index != sum.min(127) as u8
                        || !(-64..=63).contains(&difference)
                        || p.remnant != 0
                        || p.sar != 127
                        || self.applied_index(path, rate).is_none_or(|index| index > p.index || index > 127)
                    {
                        return Err(Error::InvalidEfuse);
                    }
                }
            }
        }
        Ok(())
    }
}

unsafe extern "C" {
    fn deck_txpower_workspace_size() -> usize;
    fn deck_txpower_calculate(
        logical: *const u8,
        config: *const Config,
        workspace: *mut c_void,
        bytes: usize,
        plan: *mut Plan,
    ) -> i32;
}

/// Pure calculation using the real logical efuse map and fixed board support.
/// An erased efuse country is accepted only with the explicit supported US
/// configuration; a programmed conflicting country is rejected.
pub fn calculate(logical: &[u8; 768], config: Config) -> Result<Plan> {
    if !config.valid() {
        return Err(Error::InvalidConfiguration);
    }
    // SAFETY: constant size query, independent of hardware and all input data.
    let bytes = unsafe { deck_txpower_workspace_size() };
    if bytes == 0 || bytes > 1 << 20 {
        return Err(Error::InvalidConfiguration);
    }
    // All full PHY limit tables and the native device live on the heap. u64
    // gives the alignment of the largest member; zeroing is part of this ABI.
    let mut workspace = vec![0u64; bytes.div_ceil(8)];
    let mut plan = Plan {
        config,
        reserved: [0; 2],
        rates: [[RatePower::default(); RATE_COUNT]; 2],
        write_count: 0,
        writes: [RegisterWrite::default(); WRITE_COUNT],
    };
    // SAFETY: the C function checks this exact size/configuration, uses only
    // owned heap tables and fills a repr(C) fixed-size plan without I/O.
    let status =
        unsafe { deck_txpower_calculate(logical.as_ptr(), &config, workspace.as_mut_ptr().cast(), bytes, &mut plan) };
    match status {
        0 => {
            plan.validate()?;
            Ok(plan)
        }
        -22 => Err(Error::InvalidConfiguration),
        -34 => Err(Error::InvalidEfuse),
        other => Err(Error::HardwareInit(other)),
    }
}

fn verify_difference<I: Io>(io: &mut I, write: &RegisterWrite, deadline: u64) -> Result<()> {
    const SELECTOR: u16 = 0x1c7c;
    const SELECT_MASK: u32 = 0x7f800000;
    let saved = io.read32(SELECTOR);
    if saved == u32::MAX {
        return Err(Error::DeviceGone);
    }
    let mut changed = false;
    let result = (|| {
        let mut actual = 0;
        for lane in 0..4 {
            if io.now_us() >= deadline {
                return Err(Error::Deadline);
            }
            let rate = write.register - 0x3a00 + lane;
            // The3a00 aperture writes packed signed7-bit differences. Direct
            // reads returned0 in results/deck-20261104/boot63. The report mux
            // selects rate[30:24] and is enabled bybit23.
            io.update32(SELECTOR, SELECT_MASK, rate << 24);
            changed = true;
            io.update32(SELECTOR, 1 << 23, 1 << 23);
            let report = io.read8(0x2de8) & 0x7f;
            io.update32(SELECTOR, 1 << 23, 0);
            actual |= (report as u32) << (lane * 8);
        }
        let mask = 0x7f7f7f7f;
        if actual != write.value & mask {
            return Err(Error::Timeout { register: write.register as u16, mask, expected: write.value & mask, actual });
        }
        Ok(())
    })();
    // Bounded cleanup restores the selector on success and validation failure.
    if changed {
        io.update32(SELECTOR, SELECT_MASK, saved & SELECT_MASK);
    }
    result
}

/// Apply and verify the bounded TXAGC write plan. The caller keeps all TX
/// queues paused and empty, owns radio serialization, and has completed RF
/// calibration/channel setup. This does not enable a queue or submit a frame.
pub fn apply<I: Io>(io: &mut I, plan: &Plan, deadline: u64) -> Result<()> {
    plan.validate()?;
    if io.now_us() >= deadline {
        return Err(Error::Deadline);
    }
    if io.read32(0xf0) == u32::MAX {
        return Err(Error::DeviceGone);
    }
    for write in plan.writes() {
        if io.now_us() >= deadline {
            return Err(Error::Deadline);
        }
        let register = write.register as u16;
        if write.mask == u32::MAX {
            io.write32(register, write.value);
            verify_difference(io, write, deadline)?;
            continue;
        }
        let old = io.read32(register);
        if old == u32::MAX {
            return Err(Error::DeviceGone);
        }
        let expected = write.value << write.mask.trailing_zeros();
        io.write32(register, (old & !write.mask) | (expected & write.mask));
        if io.now_us() >= deadline {
            return Err(Error::Deadline);
        }
        let actual = io.read32(register);
        if actual == u32::MAX {
            return Err(Error::DeviceGone);
        }
        if actual & write.mask != expected & write.mask {
            return Err(Error::Timeout { register, mask: write.mask, expected: expected & write.mask, actual });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_io::Mock;
    fn config() -> Config {
        Config { country: *b"US", rfe: 5, paths: 2, channel: 48, bandwidth: 0 }
    }
    fn factory() -> [u8; 768] {
        let mut logical = [0xff; 768];
        logical[0xca] = 5;
        for path in 0..2 {
            // A controlled factory base of60; OFDM/BW20 signed diffs are0.
            logical[0x10 + path * 42 + 18 + 1] = 60;
            logical[0x10 + path * 42 + 18 + 14] = 0;
            logical[0x10 + path * 42 + 18 + 15] = 0;
        }
        logical
    }
    #[test]
    fn unchanged_tables_apply_factory_base_fcc_bound_and_dpd_reduction() {
        let plan = calculate(&factory(), config()).unwrap();
        // PG OFDM base68 at54M; channel48 FCC limit76 becomes offset+8.
        // The6M PG value88 gives offset20, capped to8, then DPD subtracts12.
        let six = plan.rate(0, 4).unwrap();
        assert_eq!(
            *six,
            RatePower { base: 60, offset: 20, limit: 8, remnant: 0, sar: 127, dpd: -12, index: 56, valid: 1 }
        );
        assert_eq!(plan.rate(0, 0xb).unwrap().index, 60);
        assert_eq!(plan.applied_index(0, 4), Some(56));
        assert!(plan.rate(0, 0).is_none()); // CCK cannot be used on5GHz.
        assert!(plan.rate(0, 0x1c).is_none()); // unsupported3SS
        assert_eq!(plan.writes().len(), WRITE_COUNT);
        assert_eq!(core::mem::size_of::<Plan>(), 1740);
    }
    #[test]
    fn signed_factory_differences_and_shared_path_minimum_never_raise_a_path() {
        let mut logical = factory();
        logical[0x10 + 42 + 18 + 1] = 70;
        logical[0x10 + 42 + 18 + 14] = 0x0f; // OFDM signed nibble -1, factor2.
        let plan = calculate(&logical, config()).unwrap();
        assert_eq!(plan.rate(1, 4).unwrap().base, 68);
        assert_eq!(plan.rate(0, 4).unwrap().index, 56);
        assert_eq!(plan.rate(1, 4).unwrap().index, 64);
        // A reference60/difference-4, B reference70/difference-6: hardware
        // uses the shared minimum-6, reducing A while retaining B's bound.
        assert_eq!(plan.applied_index(0, 4), Some(54));
        assert_eq!(plan.applied_index(1, 4), Some(64));
    }
    #[test]
    fn rejects_missing_factory_base_country_conflict_and_unsupported_modes() {
        assert!(matches!(calculate(&[0xff; 768], config()), Err(Error::InvalidConfiguration)));
        let mut invalid = factory();
        invalid[0x23] = 0xff;
        assert!(matches!(calculate(&invalid, config()), Err(Error::InvalidEfuse)));
        invalid = factory();
        invalid[0xcb..0xcd].copy_from_slice(b"DE");
        assert!(matches!(calculate(&invalid, config()), Err(Error::InvalidConfiguration)));
        invalid = factory();
        invalid[0x23] = 0;
        assert!(matches!(calculate(&invalid, config()), Err(Error::InvalidEfuse)));
        for change in [
            Config { country: *b"00", ..config() },
            Config { rfe: 0, ..config() },
            Config { paths: 1, ..config() },
            Config { channel: 52, ..config() },
            Config { bandwidth: 2, ..config() },
        ] {
            assert!(matches!(calculate(&factory(), change), Err(Error::InvalidConfiguration)));
        }
    }
    #[test]
    fn apply_only_touches_txagc_preserves_other_bits_and_checks_deadline() {
        let plan = calculate(&factory(), config()).unwrap();
        let mut io = Mock { txagc_report: true, ..Default::default() };
        io.write32(0x1c90, 0x1234ffff);
        io.write32(0x18e8, 0xa5a002aa);
        io.write32(0x1c7c, 0x02012345);
        io.writes.clear();
        apply(&mut io, &plan, 100).unwrap();
        assert_eq!(io.writes.iter().filter(|&&(r, _, _)| r != 0x1c7c).count(), WRITE_COUNT);
        assert_eq!(io.read32(0x1c90), 0x12347fff);
        assert_eq!(io.read32(0x18e8) & !0x1fc00, 0xa5a002aa & !0x1fc00);
        assert_eq!(io.read32(0x1c7c), 0x02012345);
        assert_eq!(io.read32(0x3a04), 0); // Only the report mux exposes table values.
        assert!(io.writes.iter().all(|&(r, _, width)| width == 4
            && (matches!(r, 0x1c90 | 0x1c7c | 0x18a0 | 0x41a0 | 0x18e8 | 0x41e8) || (0x3a00..=0x3a3c).contains(&r))));
        io.writes.clear();
        assert_eq!(apply(&mut io, &plan, 0), Err(Error::Deadline));
        assert!(io.writes.is_empty());
        io.write32(0xf0, u32::MAX);
        io.writes.clear();
        assert_eq!(apply(&mut io, &plan, 100), Err(Error::DeviceGone));
        assert!(io.writes.is_empty());
        let mut failing = Mock { txagc_report: true, stuck: true, ..Default::default() };
        failing.write32(0x1c7c, 0x01012345);
        assert!(matches!(apply(&mut failing, &plan, 100), Err(Error::Timeout { .. })));
        assert_eq!(failing.read32(0x1c7c), 0x01012345);
    }
}
