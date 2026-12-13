// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm SPMI PMIC Arbiter v2/v3 driver for SDM429W (`qcom,spmi-pmic-arb`).
//!
//! Register layout from `sda429-hoki.dts` (`qcom,spmi@200f000`) and Linux `spmi-pmic-arb.c`:
//! - `core`:   `0x0200_f000` (4 KiB): `VERSION` at `0x000`, `CHANNEL_MAP[0..256]` at `0x800 + 4*apid`
//! - `chnls`:  `0x0240_0000` (8 MiB): write channel at `0x8000 * apid` (EE=0)
//! - `obsrvr`: `0x02c0_0000` (8 MiB): observer read channel at `0x8000 * apid` (EE=0)
//! - `cnfg`:   `0x0200_a000` (12 KiB): ownership table at `0x700 + 4*apid`

pub const MAX_APIDS: usize = 256;
pub const MAX_BYTES: usize = 8;
pub const TIMEOUT_POLLS: u32 = 20_000;

pub const CORE_VERSION: u64 = 0x000;
pub const CORE_CHANNEL_MAP: u64 = 0x800;
pub const CNFG_OWNERSHIP: u64 = 0x700;

pub const APID_STRIDE: u64 = 0x8000;
pub const REG_CMD: u64 = 0x00;
pub const REG_CONFIG: u64 = 0x04;
pub const REG_STATUS: u64 = 0x08;
pub const REG_WDATA0: u64 = 0x10;
pub const REG_WDATA1: u64 = 0x14;
pub const REG_RDATA0: u64 = 0x18;
pub const REG_RDATA1: u64 = 0x1c;

pub const OP_EXT_WRITEL: u32 = 0;
pub const OP_EXT_READL: u32 = 1;

pub const STATUS_DONE: u32 = 1 << 0;
pub const STATUS_FAILURE: u32 = 1 << 1;
pub const STATUS_DENIED: u32 = 1 << 2;
pub const STATUS_DROPPED: u32 = 1 << 3;

/// Protected SEC_ACCESS register offset — never written by userspace drivers.
pub const UNLOCK_OFFSET: u8 = 0xd0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpmiError {
    Invalid,
    Forbidden,
    NoPeripheral,
    NotOwner,
    Denied(u32),
    Failed(u32),
    Dropped(u32),
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Core,
    Chnls,
    Obsrvr,
    Cnfg,
}

/// Hardware MMIO register access abstraction for host unit testing and native execution.
pub trait SpmiRegs {
    fn read32(&mut self, region: Region, offset: u64) -> u32;
    fn write32(&mut self, region: Region, offset: u64, value: u32);
    fn pause(&mut self);
}

/// Indexed SPMI v2/v3 arbiter.
pub struct SpmiArbiter<R: SpmiRegs> {
    regs: R,
    ee: u8,
    /// `ppid_to_apid[ppid]`: mapped APID (`0..=255`) or `u16::MAX` if absent.
    /// Kept compact as a 256-entry table of `(ppid, owner)` keyed by APID.
    map: [u16; MAX_APIDS],
    owner: [u8; MAX_APIDS],
    version: u32,
}

impl<R: SpmiRegs> SpmiArbiter<R> {
    pub fn init(mut regs: R, ee: u8) -> Self {
        let version = regs.read32(Region::Core, CORE_VERSION);
        let mut map = [u16::MAX; MAX_APIDS];
        let mut owner = [u8::MAX; MAX_APIDS];
        for apid in 0..MAX_APIDS {
            let entry = regs.read32(Region::Core, CORE_CHANNEL_MAP + (apid as u64) * 4);
            if entry != 0 {
                // SDM429W v2/v3 channel map: bits [19:16] = sid, bits [15:8] = periph_id.
                let ppid = ((entry >> 8) & 0xfff) as u16;
                map[apid] = ppid;
                let own = regs.read32(Region::Cnfg, CNFG_OWNERSHIP + (apid as u64) * 4);
                owner[apid] = (own & 0x7) as u8;
            }
        }
        Self { regs, ee, map, owner, version }
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn mapped_count(&self) -> usize {
        self.map.iter().filter(|&&p| p != u16::MAX).count()
    }

    pub fn lookup(&self, sid: u8, periph: u8) -> Option<usize> {
        if sid >= 16 {
            return None;
        }
        let ppid = ((sid as u16) << 8) | (periph as u16);
        self.map.iter().position(|&p| p == ppid)
    }

    /// Extended Read Long (`1..=8` bytes) through the observer channel.
    pub fn read(&mut self, sid: u8, addr: u16, out: &mut [u8]) -> Result<(), SpmiError> {
        if out.is_empty() || out.len() > MAX_BYTES || sid >= 16 {
            return Err(SpmiError::Invalid);
        }
        let periph = (addr >> 8) as u8;
        let offset = (addr & 0xff) as u32;
        let apid = self.lookup(sid, periph).ok_or(SpmiError::NoPeripheral)?;
        let base = (apid as u64) * APID_STRIDE;

        self.regs.write32(Region::Obsrvr, base + REG_CONFIG, 0);
        let cmd = (OP_EXT_READL << 27) | (offset << 4) | ((out.len() as u32) - 1);
        self.regs.write32(Region::Obsrvr, base + REG_CMD, cmd);

        self.wait_done(Region::Obsrvr, base)?;
        let w0 = self.regs.read32(Region::Obsrvr, base + REG_RDATA0);
        let w1 = if out.len() > 4 {
            self.regs.read32(Region::Obsrvr, base + REG_RDATA1)
        } else {
            0
        };
        let mut raw = [0u8; 8];
        raw[0..4].copy_from_slice(&w0.to_le_bytes());
        raw[4..8].copy_from_slice(&w1.to_le_bytes());
        out.copy_from_slice(&raw[..out.len()]);
        Ok(())
    }

    /// Extended Write Long (`1..=8` bytes) through the EE channel.
    pub fn write(&mut self, sid: u8, addr: u16, data: &[u8]) -> Result<(), SpmiError> {
        if data.is_empty() || data.len() > MAX_BYTES || sid >= 16 {
            return Err(SpmiError::Invalid);
        }
        let periph = (addr >> 8) as u8;
        let offset = (addr & 0xff) as u8;
        // Refuse writes that touch a peripheral's protected SEC_ACCESS register.
        for i in 0..data.len() {
            if offset.wrapping_add(i as u8) == UNLOCK_OFFSET {
                return Err(SpmiError::Forbidden);
            }
        }
        let apid = self.lookup(sid, periph).ok_or(SpmiError::NoPeripheral)?;
        // Enforce ownership when cnfg reports a valid owner (ignore if cnfg wasn't populated, e.g. 0xff).
        if self.owner[apid] != u8::MAX && self.owner[apid] != self.ee {
            return Err(SpmiError::NotOwner);
        }
        let base = (apid as u64) * APID_STRIDE;

        let mut raw = [0u8; 8];
        raw[..data.len()].copy_from_slice(data);
        self.regs.write32(Region::Chnls, base + REG_CONFIG, 0);
        self.regs.write32(Region::Chnls, base + REG_WDATA0, u32::from_le_bytes(raw[0..4].try_into().unwrap()));
        if data.len() > 4 {
            self.regs.write32(Region::Chnls, base + REG_WDATA1, u32::from_le_bytes(raw[4..8].try_into().unwrap()));
        }
        let cmd = (OP_EXT_WRITEL << 27) | ((offset as u32) << 4) | ((data.len() as u32) - 1);
        self.regs.write32(Region::Chnls, base + REG_CMD, cmd);

        self.wait_done(Region::Chnls, base)
    }

    pub fn read_u8(&mut self, sid: u8, addr: u16) -> Result<u8, SpmiError> {
        let mut b = [0u8; 1];
        self.read(sid, addr, &mut b)?;
        Ok(b[0])
    }

    pub fn write_u8(&mut self, sid: u8, addr: u16, val: u8) -> Result<(), SpmiError> {
        self.write(sid, addr, &[val])
    }

    fn wait_done(&mut self, region: Region, base: u64) -> Result<(), SpmiError> {
        for _ in 0..TIMEOUT_POLLS {
            let st = self.regs.read32(region, base + REG_STATUS);
            if st & STATUS_DONE != 0 {
                if st & STATUS_DENIED != 0 {
                    return Err(SpmiError::Denied(st));
                }
                if st & STATUS_DROPPED != 0 {
                    return Err(SpmiError::Dropped(st));
                }
                if st & STATUS_FAILURE != 0 {
                    return Err(SpmiError::Failed(st));
                }
                return Ok(());
            }
            self.regs.pause();
        }
        Err(SpmiError::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct FakeArb {
        version: u32,
        map: [u32; MAX_APIDS],
        owner: [u32; MAX_APIDS],
        periph_mem: BTreeMap<(u16, u8), u8>,
        last_rdata: (u32, u32),
        wdata: (u32, u32),
        status: u32,
    }

    impl FakeArb {
        fn new() -> Self {
            Self {
                version: 0x2001_0000,
                map: [0; MAX_APIDS],
                owner: [0; MAX_APIDS],
                periph_mem: BTreeMap::new(),
                last_rdata: (0, 0),
                wdata: (0, 0),
                status: STATUS_DONE,
            }
        }

        fn add_periph(&mut self, apid: usize, sid: u8, periph: u8, owner: u8) {
            self.map[apid] = ((sid as u32) << 16) | ((periph as u32) << 8);
            self.owner[apid] = owner as u32;
        }
    }

    impl SpmiRegs for FakeArb {
        fn read32(&mut self, region: Region, offset: u64) -> u32 {
            match region {
                Region::Core if offset == CORE_VERSION => self.version,
                Region::Core if offset >= CORE_CHANNEL_MAP => {
                    let apid = ((offset - CORE_CHANNEL_MAP) / 4) as usize;
                    self.map.get(apid).copied().unwrap_or(0)
                }
                Region::Cnfg if offset >= CNFG_OWNERSHIP => {
                    let apid = ((offset - CNFG_OWNERSHIP) / 4) as usize;
                    self.owner.get(apid).copied().unwrap_or(0)
                }
                Region::Obsrvr => match offset % APID_STRIDE {
                    REG_STATUS => self.status,
                    REG_RDATA0 => self.last_rdata.0,
                    REG_RDATA1 => self.last_rdata.1,
                    _ => 0,
                },
                Region::Chnls => match offset % APID_STRIDE {
                    REG_STATUS => self.status,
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
                    let len = ((value & 0x7) + 1) as usize;
                    let mut buf = [0u8; 8];
                    for i in 0..len {
                        buf[i] = *self.periph_mem.get(&(ppid, off.wrapping_add(i as u8))).unwrap_or(&0);
                    }
                    self.last_rdata = (
                        u32::from_le_bytes(buf[0..4].try_into().unwrap()),
                        u32::from_le_bytes(buf[4..8].try_into().unwrap()),
                    );
                }
                (Region::Chnls, REG_WDATA0) => self.wdata.0 = value,
                (Region::Chnls, REG_WDATA1) => self.wdata.1 = value,
                (Region::Chnls, REG_CMD) => {
                    let ppid = ((self.map[apid] >> 8) & 0xfff) as u16;
                    let off = ((value >> 4) & 0xff) as u8;
                    let len = ((value & 0x7) + 1) as usize;
                    let mut buf = [0u8; 8];
                    buf[0..4].copy_from_slice(&self.wdata.0.to_le_bytes());
                    buf[4..8].copy_from_slice(&self.wdata.1.to_le_bytes());
                    for i in 0..len {
                        self.periph_mem.insert((ppid, off.wrapping_add(i as u8)), buf[i]);
                    }
                }
                _ => {}
            }
        }

        fn pause(&mut self) {}
    }

    #[test]
    fn read_write_and_guards() {
        let mut fake = FakeArb::new();
        fake.add_periph(10, 0, 0x60, 0); // RTC owned by EE 0
        fake.add_periph(11, 1, 0xc0, 0); // Haptics owned by EE 0
        fake.add_periph(12, 0, 0x08, 1); // Owned by EE 1 (modem/RPM)
        fake.periph_mem.insert((0x060, 0x48), 0x78);
        fake.periph_mem.insert((0x060, 0x49), 0x56);
        fake.periph_mem.insert((0x060, 0x4a), 0x34);
        fake.periph_mem.insert((0x060, 0x4b), 0x12);

        let mut arb = SpmiArbiter::init(fake, 0);
        assert_eq!(arb.mapped_count(), 3);

        let mut rtc = [0u8; 4];
        arb.read(0, 0x6048, &mut rtc).unwrap();
        assert_eq!(u32::from_le_bytes(rtc), 0x1234_5678);

        // Allowed write to owned peripheral
        arb.write_u8(1, 0xc046, 0x80).unwrap();
        assert_eq!(arb.read_u8(1, 0xc046).unwrap(), 0x80);

        // Forbidden SEC_ACCESS write
        assert_eq!(arb.write_u8(1, 0xc0d0, 0xa5), Err(SpmiError::Forbidden));

        // Non-owner write rejected
        assert_eq!(arb.write_u8(0, 0x088f, 0x08), Err(SpmiError::NotOwner));

        // Missing peripheral
        assert_eq!(arb.read_u8(0, 0x9900), Err(SpmiError::NoPeripheral));
    }
}
