// SPDX-License-Identifier: GPL-2.0-only
//! Read-only battery state of the OnePlus 6 and 6T from the PMI8998 PMIC, over SPMI slave 2: the PMIC's fuel gauge
//! (charge percent, voltage, current, temperature) and its SMB2 charger (USB input, source type, limits, phase,
//! temperature limits, watchdog, errors).
//!
//! The crate names every register it reads in one fixed table, [`READS`], and decodes a [`Sample`] of them into a
//! [`decode::Summary`]. The reader writes nothing. The separate `recovery` state machine only names a zero or fixed trial
//! action on a qualified owner’s port. There is no fuel-gauge SRAM access (that needs a
//! request-and-grant handshake written to the memory interface at `0x4400`).
//!
//! Stock Android reports the TI gauge on I2C (`oem,use_external_fg`), but its kernel still starts the PMIC gauge with
//! the battery profile (`qcom,fg-force-load-profile`), so the PMIC gauge runs under Dross too, from the state Android
//! left. Its percent is the PMIC's own estimate and can differ from Android's.
//!
//! Every address, bit and scale is from the OnePlus R11 kernel and Linux v6.12; `PROVENANCE.md` cites them and
//! `tools/check-sources.py` compares the numbers with the pinned files.
#![no_std]
#[cfg(test)]
extern crate std;

pub mod decode;
pub mod recovery;
pub mod regs;
#[cfg(test)]
mod tests;

/// PMI8998's first SPMI slave ID (Linux `pmi8998.dtsi` `pmic@2`; the stock tree's `qcom,pmi8998@2`).
pub const SLAVE: u8 = 2;

/// One PMIC read: `bytes` registers from `address`, inside one 256-register peripheral.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Read {
    pub address: u16,
    pub bytes: u8,
}
const fn r(address: u16, bytes: u8) -> Read {
    Read { address, bytes }
}

/// Every read the crate makes, in order. Each register a read covers is named, with its source, in
/// [`regs::READ_NAMES`]: no read spans a register the sources do not define.
pub const READS: [Read; 32] = [
    // REVID: REVISION3, REVISION4, TYPE, SUBTYPE.
    r(regs::REVID_REVISION3, 4),
    // Fuel gauge, BATT_SOC peripheral.
    r(regs::BATT_SOC_BASE + regs::PERPH_SUBTYPE_REG, 1),
    r(regs::BATT_SOC_FG_ALG_STS, 1),
    r(regs::BATT_SOC_FG_MONOTONIC_SOC, 2),
    r(regs::BATT_SOC_INT_RT_STS, 1),
    r(regs::BATT_SOC_EN_CTL, 1),
    // Fuel gauge, BATT_INFO peripheral.
    r(regs::BATT_INFO_BASE + regs::PERPH_SUBTYPE_REG, 1),
    r(regs::BATT_INFO_BATT_TEMP_STS, 2),
    r(regs::BATT_INFO_FG_STS, 1),
    r(regs::BATT_INFO_INT_RT_STS, 1),
    r(regs::BATT_INFO_BATT_TEMP_LSB, 2),
    r(regs::BATT_INFO_VBATT_LSB, 4),
    // Charger, CHGR peripheral.
    r(regs::CHGR_BASE + regs::PERPH_TYPE_OFFSET, 2),
    r(regs::BATTERY_CHARGER_STATUS_1, 8),
    r(regs::CHGR_BASE + regs::INT_RT_STS_OFFSET, 1),
    r(regs::CHARGING_ENABLE_CMD, 3),
    r(regs::CHGR_CFG1, 4),
    r(regs::PRE_CHARGE_CURRENT_CFG, 3),
    r(regs::FLOAT_VOLTAGE_CFG, 1),
    r(regs::JEITA_EN_CFG, 3),
    // Charger, USBIN peripheral.
    r(regs::USBIN_BASE + regs::PERPH_TYPE_OFFSET, 2),
    r(regs::USBIN_INPUT_STATUS, 8),
    r(regs::TYPE_C_STATUS_4, 2),
    r(regs::USBIN_BASE + regs::INT_RT_STS_OFFSET, 1),
    r(regs::USBIN_CMD_IL, 1),
    r(regs::USBIN_ICL_OPTIONS, 1),
    r(regs::USBIN_CURRENT_LIMIT_CFG, 1),
    r(regs::USBIN_AICL_OPTIONS_CFG, 1),
    // Charger, MISC peripheral: REVISION1-4, TYPE, SUBTYPE, then the status block.
    r(regs::MISC_BASE, 6),
    r(regs::TEMP_RANGE_STATUS, 8),
    r(regs::MISC_BASE + regs::INT_RT_STS_OFFSET, 1),
    r(regs::WD_CFG, 3),
];

/// The kernel grants that cover the reads: (name after `resource/`, first address, length), all on slave 2. They
/// match rows of `driver/qcom-spmi/src/grants.rs`, whose host tests check every read here against them.
pub const GRANTS: [(&str, u16, u16); 3] =
    [("qcom-pmic-revid-read", 0x0100, 0x100), ("qcom-pmic-charger-read", 0x1000, 0x700), ("qcom-pmic-fg-read", 0x4000, 0x200)];

const COUNT: usize = READS.len();

/// Index into [`GRANTS`] of the grant that holds a whole read.
pub fn grant_for(read: Read) -> Option<usize> {
    GRANTS.iter().position(|&(_, first, length)| {
        read.address >= first && (read.address as u32 + read.bytes as u32) <= first as u32 + length as u32
    })
}

/// Where the reads go: one PMIC read of `out.len()` registers at `address` on [`SLAVE`].
pub trait Reader {
    type Error: Copy + core::fmt::Debug;
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Self::Error>;
}

/// The first read that failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failure<E> {
    pub read: Read,
    pub error: E,
}

/// The registers of one pass over [`READS`], as read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample {
    bytes: [[u8; 8]; COUNT],
}
impl Sample {
    /// One pass over every read, stopping at the first failure.
    pub fn take<R: Reader>(reader: &mut R) -> Result<Self, Failure<R::Error>> {
        let mut bytes = [[0u8; 8]; COUNT];
        for (slot, read) in bytes.iter_mut().zip(READS) {
            reader.read(read.address, &mut slot[..read.bytes as usize]).map_err(|error| Failure { read, error })?;
        }
        Ok(Self { bytes })
    }
    /// A sample from a register image, for tests and fakes.
    pub fn from_fn(mut register: impl FnMut(u16) -> u8) -> Self {
        let mut bytes = [[0u8; 8]; COUNT];
        for (slot, read) in bytes.iter_mut().zip(READS) {
            for (i, byte) in slot[..read.bytes as usize].iter_mut().enumerate() {
                *byte = register(read.address + i as u16);
            }
        }
        Self { bytes }
    }
    /// The register at `address`. Every address the decoder uses is in [`READS`]; the host tests decode samples, so
    /// an address outside them fails there first.
    pub fn byte(&self, address: u16) -> u8 {
        for (slot, read) in self.bytes.iter().zip(READS) {
            if address >= read.address && address < read.address + read.bytes as u16 {
                return slot[(address - read.address) as usize];
            }
        }
        panic!("pmi8998-battery: register {address:#06x} is not in the read table");
    }
    /// The bytes of one read, as read.
    pub fn read(&self, index: usize) -> (Read, &[u8]) {
        let read = READS[index];
        (read, &self.bytes[index][..read.bytes as usize])
    }
}
