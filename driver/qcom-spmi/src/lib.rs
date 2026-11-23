// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm SPMI PMIC arbiter, version 5 layout (SDM845), over a register trait.
//!
//! The engine reads the arbiter's channel map once, then does bounded observer reads and (for owned peripherals)
//! channel writes. It issues only the extended read-long and extended write-long commands; the non-data bus
//! commands (reset, sleep, shutdown, wakeup) do not exist here. It never sweeps: the only table it reads is the
//! channel map and the matching ownership table, and every PMIC access names one register.
//!
//! Offsets and sequences follow the OnePlus R11 kernel and Linux v6.12 `drivers/spmi/spmi-pmic-arb.c`;
//! `PROVENANCE.md` lists commits and hashes and `tools/check-arbiter.py` compares the numbers with those files.
#![no_std]
#[cfg(any(test, feature = "fake"))]
extern crate std;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod inventory;
pub mod controls;
pub mod grants;
#[cfg(test)]
mod inventory_tests;
#[cfg(test)]
mod controls_tests;
#[cfg(test)]
mod grants_tests;
#[cfg(test)]
mod tests;

/// First arbiter version with the v5 register layout (`PMIC_ARB_VERSION_V5_MIN`).
pub const VERSION_V5_MIN: u32 = 0x5000_0000;
/// Channel map and ownership table length (`PMIC_ARB_MAX_PERIPHS`).
pub const MAX_PERIPHS: usize = 512;
/// Bytes per transaction (`PMIC_ARB_MAX_TRANS_BYTES`).
pub const MAX_BYTES: usize = 8;
/// Status polls, one microsecond apart. R11 allows 100, Linux v6.12 allows 1000; this is the larger.
pub const TIMEOUT_POLLS: u32 = 1000;

/// Core block: version at 0, channel map from `0x900` (`pmic_arb_channel_map_offset_v5`).
pub const CORE_VERSION: u64 = 0x0;
pub const CORE_CHANNEL_MAP: u64 = 0x900;
/// Configuration block: write-owner table from `0x700` (`SPMI_OWNERSHIP_TABLE_REG`).
pub const CNFG_OWNERSHIP: u64 = 0x700;
/// Observer block: `0x10000 * ee + 0x80 * apid` (`pmic_arb_offset_v5`).
pub const OBS_EE_STRIDE: u64 = 0x10000;
pub const OBS_APID_STRIDE: u64 = 0x80;
/// Read/write channel block: `0x10000 * apid`.
pub const CHNL_APID_STRIDE: u64 = 0x10000;
/// Per-channel interrupt registers in the channel block (`pmic_arb_acc_enable_v5`, `_irq_status_v5`, `_irq_clear_v5`).
pub const CHNL_ACC_ENABLE: u64 = 0x100;
pub const CHNL_IRQ_STATUS: u64 = 0x104;
pub const CHNL_IRQ_CLEAR: u64 = 0x108;
/// `pmic_arb_owner_acc_status_v5`: `0x10000 * ee + 4 * word` in the `intr` block.
pub const INTR_EE_STRIDE: u64 = 0x10000;
/// Channel registers (`PMIC_ARB_CMD`, `_STATUS`, `_WDATA0/1`, `_RDATA0/1`).
pub const REG_CMD: u64 = 0x00;
pub const REG_STATUS: u64 = 0x08;
pub const REG_WDATA0: u64 = 0x10;
pub const REG_WDATA1: u64 = 0x14;
pub const REG_RDATA0: u64 = 0x18;
pub const REG_RDATA1: u64 = 0x1c;
/// Opcodes (`PMIC_ARB_OP_EXT_WRITEL`, `PMIC_ARB_OP_EXT_READL`).
pub const OP_EXT_WRITEL: u32 = 0;
pub const OP_EXT_READL: u32 = 1;
/// Status bits (`PMIC_ARB_STATUS_*`).
pub const STATUS_DONE: u32 = 1;
pub const STATUS_FAILURE: u32 = 2;
pub const STATUS_DENIED: u32 = 4;
pub const STATUS_DROPPED: u32 = 8;
/// A peripheral's register that guards protected registers; no write may reach it from here.
pub const UNLOCK_OFFSET: u8 = 0xd0;

/// Physical register access, in whole 32-bit words.
pub trait Regs {
    fn read32(&mut self, address: u64) -> u32;
    fn write32(&mut self, address: u64, value: u32);
    /// Record the status register of a transaction before issuing its command. A recovering
    /// owner can wait for that transaction before touching the bus again.
    fn begin(&mut self, _status: u64) -> Result<(), Error> {
        Ok(())
    }
    /// A terminal status was observed. A timeout deliberately leaves it pending.
    fn complete(&mut self) {}
    /// Wait about one microsecond between status polls.
    fn pause(&mut self);
    /// Make the 4 KiB channel page at `page` (physical) readable, if this implementation maps on demand.
    /// False means it cannot, and the caller must not read it.
    fn map_channel(&mut self, _page: u64) -> bool {
        true
    }
}

/// Where the arbiter's blocks are. The SDM845 values come from the stock tree node `/soc/qcom,spmi@c440000`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    pub core: u64,
    pub core_size: u64,
    pub cnfg: u64,
    pub obsrvr: u64,
    pub chnls: u64,
    /// Accumulated interrupt status block (`intr`): EE `m`, word `n` at `0x10000 * m + 4 * n`.
    pub intr: u64,
}

pub const SDM845: Layout = Layout { core: 0x0c44_0000, core_size: 0x1100, cnfg: 0x0c40_a000, obsrvr: 0x0e60_0000, chnls: 0x0c60_0000, intr: 0x0e70_0000 };

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The arbiter is not version 5 or later; nothing else is attempted.
    UnsupportedVersion(u32),
    /// No channel is mapped to this peripheral.
    NoPeripheral,
    /// This execution environment does not own writes to the peripheral.
    NotOwner,
    /// Address or length outside what the engine issues.
    Invalid,
    /// A register the engine never writes.
    Forbidden,
    /// Status after the transaction finished: denied, failed or dropped, or never done.
    Denied(u32),
    Failed(u32),
    Dropped(u32),
    Timeout(u32),
}

/// One channel map entry.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Entry {
    /// PPID: 4-bit slave id and the top 8 bits of the address.
    pub ppid: u16,
    pub write_owner: u8,
    /// The channel map's interrupt-owner flag (bit 24).
    pub irq_owner: bool,
    pub used: bool,
}

/// The command word for one transaction (`pmic_arb_fmt_cmd_v2`).
pub const fn command(opcode: u32, address: u16, bytes: usize) -> u32 {
    (opcode << 27) | (((address & 0xff) as u32) << 4) | ((bytes as u32 - 1) & 7)
}

/// PPID of a PMIC register address (`pmic_arb_ppid_to_apid_v5`).
pub const fn ppid(slave: u8, address: u16) -> u16 {
    ((slave as u16 & 0xf) << 8) | (address >> 8)
}

pub struct Arbiter<R> {
    regs: R,
    layout: Layout,
    ee: u8,
    version: u32,
    entries: [Entry; MAX_PERIPHS],
}

impl<R: Regs> Arbiter<R> {
    /// Read the version and, for version 5, the channel map and ownership tables once. Writes nothing.
    pub fn probe(mut regs: R, layout: Layout, ee: u8) -> Result<Self, (R, Error)> {
        let version = regs.read32(layout.core + CORE_VERSION);
        if version < VERSION_V5_MIN {
            return Err((regs, Error::UnsupportedVersion(version)));
        }
        let mut entries = [Entry::default(); MAX_PERIPHS];
        for apid in 0..MAX_PERIPHS {
            let offset = CORE_CHANNEL_MAP + 4 * apid as u64;
            if offset >= layout.core_size {
                break;
            }
            let word = regs.read32(layout.core + offset);
            if word == 0 {
                continue;
            }
            let owner = regs.read32(layout.cnfg + CNFG_OWNERSHIP + 4 * apid as u64);
            entries[apid] = Entry { ppid: ((word >> 8) & 0xfff) as u16, write_owner: (owner & 7) as u8, irq_owner: word & (1 << 24) != 0, used: true };
        }
        Ok(Arbiter { regs, layout, ee, version, entries })
    }

    pub fn version(&self) -> u32 {
        self.version
    }
    pub fn ee(&self) -> u8 {
        self.ee
    }
    pub fn entry(&self, apid: u16) -> Option<Entry> {
        self.entries.get(apid as usize).copied().filter(|e| e.used)
    }
    /// The nth channel (in channel order) mapped to a PPID.
    pub fn nth_apid(&self, ppid: u16, n: usize) -> Option<u16> {
        (0..MAX_PERIPHS as u16).filter(|&a| self.entries[a as usize].used && self.entries[a as usize].ppid == ppid).nth(n)
    }
    pub fn count(&self, ppid: u16) -> usize {
        self.entries.iter().filter(|e| e.used && e.ppid == ppid).count()
    }
    /// The channel the driver uses: the first mapping, replaced by any later one this EE owns
    /// (`pmic_arb_read_apid_map_v5`).
    pub fn apid_for(&self, ppid: u16) -> Option<u16> {
        let mut chosen = None;
        for apid in 0..MAX_PERIPHS as u16 {
            let e = self.entries[apid as usize];
            if e.used && e.ppid == ppid && (chosen.is_none() || e.write_owner == self.ee) {
                chosen = Some(apid);
            }
        }
        chosen
    }
    /// Enable the channel's interrupt accumulation (`SPMI_PIC_ACC_ENABLE_BIT`). Owner EE only.
    pub fn acc_enable(&mut self, apid: u16, on: bool) -> Result<(), Error> {
        let e = self.entry(apid).ok_or(Error::NoPeripheral)?;
        if !e.irq_owner || e.write_owner != self.ee {
            return Err(Error::NotOwner);
        }
        self.regs.write32(self.layout.chnls + CHNL_APID_STRIDE * apid as u64 + CHNL_ACC_ENABLE, on as u32);
        Ok(())
    }
    /// Accumulated status word `word` (APIDs `32 * word ..`) for this EE.
    pub fn acc_status(&mut self, word: usize) -> u32 {
        self.regs.read32(self.layout.intr + INTR_EE_STRIDE * self.ee as u64 + 4 * word as u64)
    }
    /// Whether the channel's interrupt accumulation is enabled; None if its page cannot be read. Reads only.
    pub fn acc_enabled(&mut self, apid: u16) -> Option<bool> {
        let page = self.layout.chnls + CHNL_APID_STRIDE * apid as u64;
        if !self.regs.map_channel(page) {
            return None;
        }
        Some(self.regs.read32(page + CHNL_ACC_ENABLE) & 1 != 0)
    }
    /// The channel's pending peripheral interrupts, one bit per interrupt 0..7.
    pub fn irq_status(&mut self, apid: u16) -> u8 {
        self.regs.read32(self.layout.chnls + CHNL_APID_STRIDE * apid as u64 + CHNL_IRQ_STATUS) as u8
    }
    /// Clear pending peripheral interrupt bits at the arbiter (the peripheral's latch is cleared separately).
    pub fn irq_clear(&mut self, apid: u16, bits: u8) -> Result<(), Error> {
        let e = self.entry(apid).ok_or(Error::NoPeripheral)?;
        if !e.irq_owner || e.write_owner != self.ee {
            return Err(Error::NotOwner);
        }
        self.regs.write32(self.layout.chnls + CHNL_APID_STRIDE * apid as u64 + CHNL_IRQ_CLEAR, bits as u32);
        Ok(())
    }
    pub fn into_regs(self) -> R {
        self.regs
    }
    pub fn regs(&mut self) -> &mut R {
        &mut self.regs
    }

    fn wait_done(&mut self, status_address: u64) -> Result<(), Error> {
        let mut status = 0;
        for _ in 0..TIMEOUT_POLLS {
            status = self.regs.read32(status_address);
            if status & STATUS_DONE != 0 {
                self.regs.complete();
                return if status & STATUS_DENIED != 0 {
                    Err(Error::Denied(status))
                } else if status & STATUS_FAILURE != 0 {
                    Err(Error::Failed(status))
                } else if status & STATUS_DROPPED != 0 {
                    Err(Error::Dropped(status))
                } else {
                    Ok(())
                };
            }
            self.regs.pause();
        }
        Err(Error::Timeout(status))
    }

    /// Read `out.len()` (1..=8) bytes at one PMIC address through this EE's observer channel.
    pub fn read(&mut self, slave: u8, address: u16, out: &mut [u8]) -> Result<(), Error> {
        let bytes = out.len();
        if !(1..=MAX_BYTES).contains(&bytes) || slave > 0xf || address as usize + bytes > (address as usize | 0xff) + 1 {
            return Err(Error::Invalid);
        }
        let apid = self.apid_for(ppid(slave, address)).ok_or(Error::NoPeripheral)? as u64;
        let channel = self.layout.obsrvr + OBS_EE_STRIDE * self.ee as u64 + OBS_APID_STRIDE * apid;
        self.regs.begin(channel + REG_STATUS)?;
        self.regs.write32(channel + REG_CMD, command(OP_EXT_READL, address, bytes));
        self.wait_done(channel + REG_STATUS)?;
        let low = self.regs.read32(channel + REG_RDATA0).to_le_bytes();
        let n = bytes.min(4);
        out[..n].copy_from_slice(&low[..n]);
        if bytes > 4 {
            let high = self.regs.read32(channel + REG_RDATA1).to_le_bytes();
            out[4..].copy_from_slice(&high[..bytes - 4]);
        }
        Ok(())
    }

    /// Write 1..=8 bytes at one PMIC address, only where this EE owns the peripheral and never at offset `0xd0`.
    /// Callers add their own value rules; this is the transport.
    pub fn write(&mut self, slave: u8, address: u16, data: &[u8]) -> Result<(), Error> {
        let bytes = data.len();
        if !(1..=MAX_BYTES).contains(&bytes) || slave > 0xf || address as usize + bytes > (address as usize | 0xff) + 1 {
            return Err(Error::Invalid);
        }
        if (address as usize..address as usize + bytes).any(|a| a & 0xff == UNLOCK_OFFSET as usize) {
            return Err(Error::Forbidden);
        }
        let apid = self.apid_for(ppid(slave, address)).ok_or(Error::NoPeripheral)?;
        if self.entries[apid as usize].write_owner != self.ee {
            return Err(Error::NotOwner);
        }
        let channel = self.layout.chnls + CHNL_APID_STRIDE * apid as u64;
        let mut words = [0u8; 8];
        words[..bytes].copy_from_slice(data);
        self.regs.begin(channel + REG_STATUS)?;
        self.regs.write32(channel + REG_WDATA0, u32::from_le_bytes(words[..4].try_into().unwrap()));
        if bytes > 4 {
            self.regs.write32(channel + REG_WDATA1, u32::from_le_bytes(words[4..].try_into().unwrap()));
        }
        self.regs.write32(channel + REG_CMD, command(OP_EXT_WRITEL, address, bytes));
        self.wait_done(channel + REG_STATUS)
    }
}
