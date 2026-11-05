//! Exact0402 config observations only: no mapping, device writes or PM authority.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use dross_rt::pci::{INFO_LEN, Info, Request, op};

pub const BDF: u16 = 0x0402;
pub const BAR2_BYTES: u64 = 0x100000;
pub const BAR5_BYTES: u64 = 0x2000;
pub const BUDGET_NS: u64 = 5_000_000_000;
pub const RPC_NS: u64 = 1_000_000_000;
pub const MAX_REPLY: usize = 64 * 1024;
/// Fixed offsets/widths from results/deck-20261104/sp-pspv3-cold-config-audit-1.
/// No vendor payload, capability scan, shared bridge or MMIO access.
pub const READS: [(u16, u8); 36] = [
    (0x00, 4),
    (0x04, 4),
    (0x08, 4),
    (0x0c, 4),
    (0x10, 4),
    (0x14, 4),
    (0x18, 4),
    (0x1c, 4),
    (0x20, 4),
    (0x24, 4),
    (0x2c, 4),
    (0x34, 1),
    (0x3c, 2),
    (0x48, 2),
    (0x4a, 1),
    (0x50, 2),
    (0x52, 2),
    (0x54, 2),
    (0x64, 2),
    (0x66, 2),
    (0x68, 4),
    (0x6c, 4),
    (0x70, 4),
    (0x74, 4),
    (0x88, 4),
    (0x8c, 4),
    (0x90, 4),
    (0x94, 4),
    (0xa0, 2),
    (0xa2, 2),
    (0xc0, 2),
    (0xc2, 2),
    (0xc4, 4),
    (0xc8, 4),
    (0x100, 4),
    (0x104, 4),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Transport,
    Timeout,
    Clock,
    Forbidden,
    Protocol,
    Server(i64),
    Identity,
    Bar,
    Capabilities,
    DeviceGone,
    Changed,
    Stopped,
}
pub type Result<T> = core::result::Result<T, Error>;

/// Only raw replies; any unexpected transferred handles must remain retained by
/// the transport. It has no write/mapping/IRQ/DMA or endpoint-release operation.
pub struct Reply {
    pub bytes: Vec<u8>,
    pub handles: usize,
}
pub trait Transport {
    fn now_ns(&mut self) -> u64;
    /// Must retain a quiet duplicate of the exact active endpoint before OPEN.
    fn retain_quiet(&mut self) -> Result<()>;
    /// Send the actual encoded pcid request, with no handles. The absolute reply
    /// deadline is min(shared deadline, now+1s); no retries or late-reply reuse.
    fn exchange(&mut self, request: &[u8; 32], deadline_ns: u64) -> Result<Reply>;
    fn observed(&mut self, snapshot: u8, at: u16, width: u8, value: u32);
}

pub fn request_allowed(bytes: &[u8]) -> bool {
    let Some(r) = Request::decode(bytes) else {
        return false;
    };
    match r.op {
        op::LIST => r.bdf == 0 && r.a == 0 && r.b == 0 && r.c == 0,
        op::OPEN => r.bdf == BDF as u32 && r.a == 0 && r.b == 0 && r.c == 0,
        op::CONFIG_READ => {
            r.bdf == BDF as u32
                && r.c == 0
                && READS
                    .iter()
                    .any(|&(at, width)| r.a == at as u64 && r.b == width as u64)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Retained,
    Complete,
    Stopped,
}

/// A single attempt. Every path after successful duplication retains ownership;
/// success, server refusal, malformed/late reply and timeout all stop traffic.
/// Native callers must keep this session and its transport alive until reset.
pub struct Session<T> {
    io: T,
    deadline: u64,
    last_time: u64,
    state: State,
}
impl<T: Transport> Session<T> {
    pub fn new(mut io: T) -> Result<Self> {
        let start = io.now_ns();
        let deadline = start
            .checked_add(BUDGET_NS)
            .filter(|&v| v != u64::MAX) // Kernel FOREVER sentinel is not a finite deadline.
            .ok_or(Error::Clock)?;
        io.retain_quiet()?;
        // Once duplicated, even an elapsed budget goes through observe()/retention.
        Ok(Self {
            io,
            deadline,
            last_time: start,
            state: State::Retained,
        })
    }
    fn time(&mut self) -> Result<u64> {
        let now = self.io.now_ns();
        if now < self.last_time {
            return Err(Error::Clock);
        }
        self.last_time = now;
        if now >= self.deadline {
            return Err(Error::Timeout);
        }
        Ok(now)
    }
    fn call(&mut self, r: Request) -> Result<(u64, Vec<u8>)> {
        let bytes = r.encode();
        if !request_allowed(&bytes) {
            return Err(Error::Forbidden);
        }
        let now = self.time()?;
        let until = self.deadline.min(now.saturating_add(RPC_NS));
        let reply = self.io.exchange(&bytes, until)?;
        // A reply reported successful at/after either deadline is still late.
        if self.time()? >= until {
            return Err(Error::Timeout);
        }
        if reply.handles != 0 || !(16..=MAX_REPLY).contains(&reply.bytes.len()) {
            return Err(Error::Protocol);
        }
        let status = i64::from_le_bytes(reply.bytes[..8].try_into().unwrap());
        if status != 0 {
            return Err(Error::Server(status));
        }
        let value = u64::from_le_bytes(reply.bytes[8..16].try_into().unwrap());
        Ok((value, reply.bytes))
    }
    fn inventory(&mut self) -> Result<Info> {
        let (count, bytes) = self.call(Request {
            op: op::LIST,
            ..Default::default()
        })?;
        let payload = &bytes[16..];
        if !payload.len().is_multiple_of(INFO_LEN) || count != (payload.len() / INFO_LEN) as u64 {
            return Err(Error::Protocol);
        }
        let mut found = None;
        for bytes in payload.as_chunks::<INFO_LEN>().0 {
            if bytes[6..8] != [0, 0] {
                return Err(Error::Protocol);
            }
            let info = Info::decode(bytes).ok_or(Error::Protocol)?;
            if info.bdf == BDF && found.replace(info).is_some() {
                return Err(Error::Identity);
            }
        }
        let info = found.ok_or(Error::Identity)?;
        validate_inventory(&info)?;
        let (value, opened) = self.call(Request {
            op: op::OPEN,
            bdf: BDF as u32,
            ..Default::default()
        })?;
        if value != 0 || opened.len() != 16 + INFO_LEN || opened[16..] != info.encode() {
            return Err(Error::Changed);
        }
        Ok(info)
    }
    fn snapshot(&mut self, info: &Info, number: u8) -> Result<Snapshot> {
        let mut result = Snapshot {
            values: [0; READS.len()],
        };
        for (i, &(at, width)) in READS.iter().enumerate() {
            let (value, bytes) = self.call(Request {
                op: op::CONFIG_READ,
                bdf: BDF as u32,
                a: at as u64,
                b: width as u64,
                c: 0,
            })?;
            let mask = match width {
                1 => 0xff,
                2 => 0xffff,
                _ => 0xffff_ffff,
            };
            if bytes.len() != 16 || value > mask {
                return Err(Error::Protocol);
            }
            let value = value as u32;
            self.io.observed(number, at, width, value);
            if value == mask as u32 {
                return Err(Error::DeviceGone);
            }
            result.values[i] = value;
            // Establish each header's exact layout before reading its payload.
            match at {
                0x00 if value != 0x1649_1022 => return Err(Error::Identity),
                0x04 if value & 0x0010_0000 == 0 => return Err(Error::Capabilities),
                0x08 if value != 0x1080_0000 => return Err(Error::Identity),
                0x0c if value >> 16 != 0x0080 => return Err(Error::Identity),
                0x18 if value as u64 != info.bars[2].phys => return Err(Error::Bar),
                0x24 if value as u64 != info.bars[5].phys => return Err(Error::Bar),
                0x10 | 0x14 | 0x1c | 0x20 if value != 0 => return Err(Error::Bar),
                0x2c if value != 0x1776_1e44 => return Err(Error::Identity),
                0x34 if value != 0x48 => return Err(Error::Capabilities),
                0x48 if value != 0x5009 => return Err(Error::Capabilities),
                0x4a if value != 8 => return Err(Error::Capabilities),
                0x50 if value != 0x6401 => return Err(Error::Capabilities),
                0x52 if value != 3 => return Err(Error::Capabilities),
                0x64 if value != 0xa010 => return Err(Error::Capabilities),
                0x66 if value != 2 => return Err(Error::Capabilities),
                0xa0 if value != 0xc005 => return Err(Error::Capabilities),
                // MSI64, no per-vector mask, maximum2messages; enable/MME dynamic.
                0xa2 if value & 0xff8e != 0x82 || (value >> 4) & 7 > 1 => {
                    return Err(Error::Capabilities);
                }
                0xc0 if value != 0x11 => return Err(Error::Capabilities),
                // Hardware table size2; enable/function-mask are dynamic, not idle.
                0xc2 if value & 0x3fff != 1 => return Err(Error::Capabilities),
                0xc4 if value != 5 => return Err(Error::Capabilities),
                0xc8 if value != 0x1005 => return Err(Error::Capabilities),
                0x100 if value != 0x0001_000b => return Err(Error::Capabilities),
                0x104 if value != 0x0101_0001 => return Err(Error::Capabilities),
                _ => {}
            }
        }
        self.time()?;
        validate_msix_bounds(
            result.value(0xc2),
            result.value(0xc4),
            result.value(0xc8),
            info.bars[5].size,
        )?;
        Ok(result)
    }
    pub fn observe(&mut self) -> Result<Observation> {
        if self.state != State::Retained {
            return Err(Error::Stopped);
        }
        let result = (|| {
            let info = self.inventory()?;
            let first = self.snapshot(&info, 1)?;
            let second = self.snapshot(&info, 2)?;
            for &(at, _) in &READS {
                if immutable(at) && first.value(at) != second.value(at) {
                    return Err(Error::Changed);
                }
            }
            if first.value(0xa2) & 0xff8e != second.value(0xa2) & 0xff8e
                || first.value(0xc2) & 0x3fff != second.value(0xc2) & 0x3fff
            {
                return Err(Error::Changed);
            }
            // PMCSR.NoSoftRst and PCI status capability/timing attributes are
            // read-only properties, unlike PME/error/interrupt status.
            if first.value(0x54) & 8 != second.value(0x54) & 8
                || (first.value(4) ^ second.value(4)) & 0x06f0_0000 != 0
            {
                return Err(Error::Changed);
            }
            let a = first.facts();
            let b = second.facts();
            let blockers = Blockers::from_facts(a, b);
            Ok(Observation {
                first,
                second,
                blockers,
            })
        })();
        self.state = if result.is_ok() {
            State::Complete
        } else {
            State::Stopped
        };
        result
    }
}

fn validate_inventory(info: &Info) -> Result<()> {
    if (info.bdf, info.vendor, info.device, info.class) != (BDF, 0x1022, 0x1649, 0x108000) {
        return Err(Error::Identity);
    }
    for (index, bar) in info.bars.iter().enumerate() {
        let size = match index {
            2 => BAR2_BYTES,
            5 => BAR5_BYTES,
            _ => 0,
        };
        if size == 0 {
            if bar.phys != 0 || bar.size != 0 || bar.flags != 0 {
                return Err(Error::Bar);
            }
        } else if bar.phys == 0
            || bar.phys & (size - 1) != 0
            || bar.flags != 0
            || bar.size != size
            || bar.phys.checked_add(size).is_none_or(|v| v > 0x1_0000_0000)
        {
            return Err(Error::Bar);
        }
    }
    let (a, b) = (info.bars[2], info.bars[5]);
    if a.phys < b.phys + b.size && b.phys < a.phys + a.size {
        return Err(Error::Bar);
    }
    Ok(())
}
// Only bounds/standard descriptors are inspected. Never map table or PBA memory.
fn validate_msix_bounds(control: u32, table: u32, pba: u32, size: u64) -> Result<()> {
    if table & 7 != 5 || pba & 7 != 5 {
        return Err(Error::Capabilities);
    }
    let entries = (control & 0x7ff) as u64 + 1;
    let start = (table & !7) as u64;
    let pending = (pba & !7) as u64;
    let end = start.checked_add(entries * 16).ok_or(Error::Bar)?;
    let pending_end = pending
        .checked_add(entries.div_ceil(64) * 8)
        .ok_or(Error::Bar)?;
    if end > size || pending_end > size || (start < pending_end && pending < end) {
        return Err(Error::Bar);
    }
    Ok(())
}
fn immutable(at: u16) -> bool {
    matches!(
        at,
        0x00 | 0x08
            | 0x0c
            | 0x10
            | 0x14
            | 0x18
            | 0x1c
            | 0x20
            | 0x24
            | 0x2c
            | 0x34
            | 0x3c
            | 0x48
            | 0x4a
            | 0x50
            | 0x52
            | 0x64
            | 0x66
            | 0x68
            | 0x70
            | 0x88
            | 0x90
            | 0xa0
            | 0xc0
            | 0xc4
            | 0xc8
            | 0x100
            | 0x104
    )
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    values: [u32; READS.len()],
}
impl Snapshot {
    fn value(&self, at: u16) -> u32 {
        self.values[READS.iter().position(|&(v, _)| v == at).unwrap()]
    }
    pub fn facts(&self) -> Facts {
        Facts {
            command: self.value(4) as u16,
            pci_status: (self.value(4) >> 16) as u16,
            pmcsr: self.value(0x54) as u16,
            msi_control: self.value(0xa2) as u16,
            msix_control: self.value(0xc2) as u16,
            msix_table: self.value(0xc4),
            msix_pba: self.value(0xc8),
            interrupt_line_pin: self.value(0x3c) as u16,
            pcie_device_control_status: self.value(0x6c),
            pcie_link_control_status: self.value(0x74),
            pcie_device2_control_status: self.value(0x8c),
            pcie_link2_control_status: self.value(0x94),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub command: u16,
    pub pci_status: u16,
    pub pmcsr: u16,
    pub msi_control: u16,
    pub msix_control: u16,
    pub msix_table: u32,
    pub msix_pba: u32,
    pub interrupt_line_pin: u16,
    pub pcie_device_control_status: u32,
    pub pcie_link_control_status: u32,
    pub pcie_device2_control_status: u32,
    pub pcie_link2_control_status: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blockers {
    pub memory_decode_off: bool,
    pub bus_master_enabled: bool,
    pub io_decode_enabled: bool,
    pub not_d0: bool,
    pub pme_enabled_or_pending: bool,
    pub msi_enabled: bool,
    pub msi_configured_messages_first: u8,
    pub msi_configured_messages_second: u8,
    pub msix_enabled: bool,
    pub msix_function_masked: bool,
    pub intx_enabled_with_pin: bool,
    pub intx_asserted: bool,
    pub pcie_transaction_pending: bool,
    pub pci_or_pcie_error: bool,
    pub link_training: bool,
    pub state_changed: bool,
    /// Even all-clear PCI state does not observe table/PBA or security firmware.
    pub psp_firmware_rings_and_msix_memory_unobserved: bool,
}
impl Blockers {
    fn from_facts(a: Facts, b: Facts) -> Self {
        let cmd = a.command | b.command;
        let status = a.pci_status | b.pci_status;
        let pm = a.pmcsr | b.pmcsr;
        let devsta = ((a.pcie_device_control_status | b.pcie_device_control_status) >> 16) as u16;
        Self {
            memory_decode_off: a.command & 2 == 0 || b.command & 2 == 0,
            bus_master_enabled: cmd & 4 != 0,
            io_decode_enabled: cmd & 1 != 0,
            not_d0: pm & 3 != 0,
            pme_enabled_or_pending: pm & 0x8100 != 0,
            msi_enabled: (a.msi_control | b.msi_control) & 1 != 0,
            msi_configured_messages_first: 1 << ((a.msi_control >> 4) & 7),
            msi_configured_messages_second: 1 << ((b.msi_control >> 4) & 7),
            msix_enabled: (a.msix_control | b.msix_control) & 0x8000 != 0,
            msix_function_masked: (a.msix_control | b.msix_control) & 0x4000 != 0,
            intx_enabled_with_pin: (a.command & 0x400 == 0 && a.interrupt_line_pin >> 8 != 0)
                || (b.command & 0x400 == 0 && b.interrupt_line_pin >> 8 != 0),
            intx_asserted: status & 8 != 0,
            pcie_transaction_pending: devsta & 0x20 != 0,
            pci_or_pcie_error: status & 0xf900 != 0 || devsta & 15 != 0,
            link_training: (a.pcie_link_control_status | b.pcie_link_control_status) & (1 << 27)
                != 0,
            state_changed: a != b,
            psp_firmware_rings_and_msix_memory_unobserved: true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub first: Snapshot,
    pub second: Snapshot,
    pub blockers: Blockers,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_msix_table_and_pending_array_bounds_never_alias() {
        assert_eq!(validate_msix_bounds(1, 5, 0x1005, 0x2000), Ok(()));
        assert_eq!(validate_msix_bounds(1, 5, 0x1005, 0x1000), Err(Error::Bar));
        assert_eq!(validate_msix_bounds(1, 5, 5, 0x2000), Err(Error::Bar));
        assert_eq!(
            validate_msix_bounds(0x7ff, 5, 0x1005, 0x2000),
            Err(Error::Bar)
        );
        assert_eq!(
            validate_msix_bounds(1, 0x1ffd, 0x1005, 0x2000),
            Err(Error::Bar)
        );
        assert_eq!(
            validate_msix_bounds(1, 4, 0x1005, 0x2000),
            Err(Error::Capabilities)
        );
    }
}
