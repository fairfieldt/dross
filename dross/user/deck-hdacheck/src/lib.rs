//! Cold HDA evidence without controller reset/power, DMA/IRQ allocation or readiness authority.
//! `snapshot` is read-only; the separate `memory_observe` candidate explicitly masks PCI INTx/enables MSE.
#![no_std]
pub mod memory_observe;
pub mod retained;

pub const BDF: u16 = 0x0401;
pub const BAR_BYTES: usize = 0x4000;
pub const MAX_STREAMS: usize = 30;
pub const BUDGET_US: u64 = 5_000_000;
pub type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Transport,
    Timeout,
    Identity,
    Bar,
    Capabilities,
    PowerState,
    MemoryDecodeOff,
    DeviceGone,
    Changed,
    Version,
    StreamCount,
    AuxiliaryEngines,
}

/// This interface has no configuration/MMIO writes, DMA, IRQ or power operations.
/// Mapping must expose the BAR read-only and is called only after qualification.
pub trait Reader {
    fn config(&mut self, at: u16, width: u8) -> Result<u32>;
    fn map_read_only(&mut self, base: u64, size: usize) -> Result<()>;
    fn mmio(&mut self, at: usize, width: u8) -> Result<u32>;
    fn now_us(&mut self) -> u64;
    fn observed(&mut self, register: Register, value: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    Command,
    PciStatus,
    Pmcsr,
    MsiControl,
    PcieDeviceStatus,
    Gctl,
    Wakeen,
    Statests,
    Gcap,
    Version,
    CapabilitiesHead,
    Intctl,
    Corbctl,
    Rirbctl,
    Irs,
    Dplbase,
    Stream(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Inventory {
    pub bdf: u16,
    pub vendor: u16,
    pub device: u16,
    pub class: u32,
    pub bar_base: u64,
    pub bar_size: u64,
    pub bar_flags: u32,
}
impl Inventory {
    pub fn validate(self) -> Result<()> {
        if (self.bdf, self.vendor, self.device, self.class) != (BDF, 0x1002, 0x1640, 0x040300) {
            return Err(Error::Identity);
        }
        if self.bar_size != BAR_BYTES as u64
            || self.bar_flags != 0
            || self.bar_base == 0
            || self.bar_base & (BAR_BYTES as u64 - 1) != 0
            || self.bar_base > u32::MAX as u64
        {
            return Err(Error::Bar);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Caps {
    pm: u16,
    msi: u16,
    pcie: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciState {
    pub command: u16,
    pub status: u16,
    pub pmcsr: u16,
    pub msi_control: u16,
    pub pcie_device_status: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Active {
    pub gcap: u16,
    pub version: u16,
    pub capability_head: u16,
    pub intctl: u32,
    pub corbctl: u8,
    pub rirbctl: u8,
    pub irs: u16,
    pub dplbase: u32,
    pub stream_count: u8,
    pub stream_controls: [u32; MAX_STREAMS],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub pci: PciState,
    pub gctl: u32,
    pub wakeen: u16,
    pub statests: u16,
    /// None means controller reset observed; defaults were deliberately not read.
    pub active: Option<Active>,
}

struct Scan<'a, R> {
    io: &'a mut R,
    id: Inventory,
    caps: Caps,
    deadline: u64,
    last_pmcsr: Option<u16>,
    last_command: Option<u16>,
}
impl<R: Reader> Scan<'_, R> {
    fn budget(&mut self) -> Result<()> {
        if self.io.now_us() >= self.deadline {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }
    fn cfg(&mut self, at: u16, width: u8) -> Result<u32> {
        self.budget()?;
        let v = self.io.config(at, width)?;
        if v == match width {
            1 => 0xff,
            2 => 0xffff,
            _ => u32::MAX,
        } {
            Err(Error::DeviceGone)
        } else {
            Ok(v)
        }
    }
    fn identify(&mut self) -> Result<()> {
        if self.cfg(0, 4)? != 0x1640_1002
            || self.cfg(8, 4)? != 0x0403_0000
            || self.cfg(0x2c, 4)? != 0x1776_1e44
            || self.cfg(0x0e, 1)? != 0x80
        {
            return Err(Error::Identity);
        }
        // Known 32-bit non-prefetchable BAR; never size/probe it.
        if self.cfg(0x10, 4)? as u64 != self.id.bar_base {
            return Err(Error::Bar);
        }
        Ok(())
    }
    fn capabilities(&mut self) -> Result<Caps> {
        if self.cfg(6, 2)? & 0x10 == 0 {
            return Err(Error::Capabilities);
        }
        let mut next = self.cfg(0x34, 1)? as u16;
        let mut occupied = 0u64;
        let mut caps = Caps::default();
        let mut vendor = false;
        for _ in 0..48 {
            if next == 0 {
                break;
            }
            if !(0x40..=0xfc).contains(&next) || next & 3 != 0 {
                return Err(Error::Capabilities);
            }
            let h = self.cfg(next, 2)?;
            let length = match h & 0xff {
                1 if caps.pm == 0 => {
                    caps.pm = next;
                    if self.cfg(next + 2, 2)? & 7 != 3 {
                        return Err(Error::Capabilities);
                    }
                    8
                }
                5 if caps.msi == 0 => {
                    caps.msi = next;
                    let c = self.cfg(next + 2, 2)?;
                    // Exact captured controller layout: MSI64 without per-vector masking.
                    if c & 0x180 != 0x80 {
                        return Err(Error::Capabilities);
                    }
                    16
                }
                0x10 if caps.pcie == 0 => {
                    caps.pcie = next;
                    // Version2 legacy endpoint, no slot implementation.
                    if self.cfg(next + 2, 2)? & 0x1ff != 0x12 {
                        return Err(Error::Capabilities);
                    }
                    60
                }
                9 if !vendor => {
                    vendor = true;
                    if self.cfg(next + 2, 1)? != 8 {
                        return Err(Error::Capabilities);
                    }
                    8
                }
                _ => return Err(Error::Capabilities),
            };
            if next + length > 0x100 {
                return Err(Error::Capabilities);
            }
            for word in next / 4..(next + length) / 4 {
                let bit = 1u64 << word;
                if occupied & bit != 0 {
                    return Err(Error::Capabilities);
                }
                occupied |= bit;
            }
            next = (h >> 8) as u16;
        }
        if next != 0 || caps.pm == 0 || caps.msi == 0 || caps.pcie == 0 || !vendor {
            return Err(Error::Capabilities);
        }
        Ok(caps)
    }
    fn gate(&mut self) -> Result<PciState> {
        self.identify()?;
        if self.cfg(self.caps.pm, 2)? & 0xff != 1 {
            return Err(Error::Changed);
        }
        let pmcsr = self.cfg(self.caps.pm + 4, 2)? as u16;
        if self.last_pmcsr != Some(pmcsr) {
            self.io.observed(Register::Pmcsr, pmcsr as u32);
            self.last_pmcsr = Some(pmcsr);
        }
        if pmcsr & 3 != 0 {
            return Err(Error::PowerState);
        }
        let command = self.cfg(4, 2)? as u16;
        if self.last_command != Some(command) {
            self.io.observed(Register::Command, command as u32);
            self.last_command = Some(command);
        }
        if command & 2 == 0 {
            return Err(Error::MemoryDecodeOff);
        }
        let status = self.cfg(6, 2)? as u16;
        let msi_control = self.cfg(self.caps.msi + 2, 2)? as u16;
        let pcie_device_status = self.cfg(self.caps.pcie + 10, 2)? as u16;
        Ok(PciState {
            command,
            status,
            pmcsr,
            msi_control,
            pcie_device_status,
        })
    }
    fn read(&mut self, at: usize, width: u8, register: Register) -> Result<u32> {
        // Parent schedules this one-shot before supplier GPU PM. Recheck D0/MSE
        // and unchanged identity/BAR before every MMIO access; no later polling.
        self.gate()?;
        if at
            .checked_add(width as usize)
            .is_none_or(|end| end > BAR_BYTES)
            || ![1, 2, 4].contains(&width)
            || !at.is_multiple_of(width as usize)
        {
            return Err(Error::Bar);
        }
        self.budget()?;
        let v = self.io.mmio(at, width)?;
        if v == match width {
            1 => 0xff,
            2 => 0xffff,
            _ => u32::MAX,
        } {
            return Err(Error::DeviceGone);
        }
        self.io.observed(register, v);
        Ok(v)
    }
}

/// One bounded cold snapshot. Even success conveys no inactivity or S3 authority.
/// On any error the caller must retain the PCI endpoint/lease/mapping until reset.
pub fn snapshot(io: &mut impl Reader, id: Inventory) -> Result<Snapshot> {
    id.validate()?;
    let deadline = io.now_us().checked_add(BUDGET_US).ok_or(Error::Timeout)?;
    snapshot_before(io, id, deadline)
}

// Shared deadline entry for the separately reviewed decode-enable observer.
// The original read-only entry still creates exactly one budget above.
fn snapshot_before(io: &mut impl Reader, id: Inventory, deadline: u64) -> Result<Snapshot> {
    let mut s = Scan {
        io,
        id,
        caps: Caps::default(),
        deadline,
        last_pmcsr: None,
        last_command: None,
    };
    s.identify()?;
    s.caps = s.capabilities()?;
    let pci = s.gate()?;
    s.io.observed(Register::PciStatus, pci.status as u32);
    s.io.observed(Register::MsiControl, pci.msi_control as u32);
    s.io.observed(Register::PcieDeviceStatus, pci.pcie_device_status as u32);
    s.io.map_read_only(id.bar_base, BAR_BYTES)?;
    let gctl = s.read(8, 4, Register::Gctl)?;
    let wakeen = s.read(0x0c, 2, Register::Wakeen)? as u16;
    let statests = s.read(0x0e, 2, Register::Statests)? as u16;
    if gctl & 1 == 0 {
        if s.read(8, 4, Register::Gctl)? != gctl {
            return Err(Error::Changed);
        }
        if s.capabilities()? != s.caps || s.gate()? != pci {
            return Err(Error::Changed);
        }
        return Ok(Snapshot {
            pci,
            gctl,
            wakeen,
            statests,
            active: None,
        });
    }
    let gcap = s.read(0, 2, Register::Gcap)? as u16;
    let count = ((gcap >> 12) & 15) + ((gcap >> 8) & 15) + ((gcap >> 3) & 31);
    if gcap & 6 == 6 || (gcap >> 3) & 31 == 31 || count == 0 || count > MAX_STREAMS as u16 {
        return Err(Error::StreamCount);
    }
    let version = s.read(2, 2, Register::Version)? as u16;
    if version != 0x0100 {
        return Err(Error::Version);
    }
    // LLCH is an extension beyond HDA1.0a, documented by Linux hda_register.h.
    // Preserve its observation, but do not follow unknown processing/DMA engines.
    let capability_head = s.read(0x14, 2, Register::CapabilitiesHead)? as u16;
    let mut active = Active {
        gcap,
        version,
        capability_head,
        intctl: s.read(0x20, 4, Register::Intctl)?,
        corbctl: s.read(0x4c, 1, Register::Corbctl)? as u8,
        rirbctl: s.read(0x5c, 1, Register::Rirbctl)? as u8,
        irs: s.read(0x68, 2, Register::Irs)? as u16,
        dplbase: s.read(0x70, 4, Register::Dplbase)?,
        stream_count: count as u8,
        stream_controls: [0; MAX_STREAMS],
    };
    for i in 0..count as usize {
        let at = 0x80 + 0x20 * i;
        // SD_CTL is 24 bits. Never include adjacent SD_STS (W1C) in a control access.
        let low = s.read(at, 2, Register::Stream(i as u8))?;
        let high = s.read(at + 2, 1, Register::Stream(i as u8))?;
        active.stream_controls[i] = low | high << 16;
    }
    if s.read(8, 4, Register::Gctl)? != gctl || s.capabilities()? != s.caps || s.gate()? != pci {
        return Err(Error::Changed);
    }
    if capability_head != 0 {
        return Err(Error::AuxiliaryEngines);
    }
    Ok(Snapshot {
        pci,
        gctl,
        wakeen,
        statests,
        active: Some(active),
    })
}
