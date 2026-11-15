// SPDX-License-Identifier: GPL-2.0-only
//! Read-only packet descriptors for the actual retained S3706 owner. No
//! configuration, reset, attention clear, data report or firmware operation.
//! Linux adc218676eef25575469234709c2d87185ca223a rmi_f12.c/rmi_driver.c;
//! R11 source pins: results/oneplus-6/port-20261111/touch/ownership/
//! rmi-s3706-reference-1.json. Packet offsets count PRESENT registers.
use super::{Function, Functions, Item, Transport, descriptor_item};
use crate::{Error, I2c, Result};

#[derive(Clone, Debug)]
pub struct Descriptor {
    pub presence: [u8; 35],
    pub presence_bytes: u8,
    pub structure: [u8; 512],
    pub structure_bytes: u16,
}
impl Descriptor {
    fn empty() -> Self {
        Self { presence: [0; 35], presence_bytes: 0, structure: [0; 512], structure_bytes: 0 }
    }
    fn read<B: I2c>(bus: &mut Transport<B>, address: u16, index: usize, trace: &mut Trace) -> Result<()> {
        trace.stage = ReadStage::PresenceCount(index as u8);
        let count = bus.byte(address)? as usize;
        let value = &mut trace.descriptors[index];
        value.presence_bytes = count as u8;
        if !(1..=35).contains(&count) {
            return Err(Error::Malformed);
        }
        trace.stage = ReadStage::Presence(index as u8);
        bus.read(packet_address(address, 1)?, &mut value.presence[..count])?;
        trace.presence_read[index] = true;
        let length = if value.presence[0] != 0 {
            value.presence[0] as usize
        } else {
            if count < 3 {
                return Err(Error::Malformed);
            }
            u16::from_le_bytes([value.presence[1], value.presence[2]]) as usize
        };
        value.structure_bytes = length as u16;
        if !(1..=512).contains(&length) {
            return Err(Error::Unsupported);
        }
        trace.stage = ReadStage::Structure(index as u8);
        bus.read(packet_address(address, 2)?, &mut value.structure[..length])?;
        trace.structure_read[index] = true;
        let prefix = if value.presence[0] == 0 { 3 } else { 1 };
        let mut items = 0;
        for (i, byte) in value.presence[prefix..count].iter().enumerate() {
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    value.item((i * 8 + bit) as u16)?;
                    items += 1;
                }
            }
        }
        if items == 0 {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
    pub fn item(&self, register: u16) -> Result<Item> {
        descriptor_item(
            &self.presence[..self.presence_bytes as usize],
            &self.structure[..self.structure_bytes as usize],
            register,
        )
    }
}

/// Cached observations only; logging this trace never issues another wire read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadStage {
    Status,
    Query0,
    PresenceCount(u8),
    Presence(u8),
    Structure(u8),
    Layout,
    Control8,
    Control20,
    Complete,
}
pub struct Trace {
    pub stage: ReadStage,
    pub status: Option<u8>,
    pub query0: Option<u8>,
    pub descriptors: [Descriptor; 3],
    pub presence_read: [bool; 3],
    pub structure_read: [bool; 3],
    pub control8: [u8; 15],
    pub control8_bytes: u8,
    pub control20: [u8; 3],
    pub control20_bytes: u8,
}
impl Trace {
    pub fn new() -> Self {
        Self {
            stage: ReadStage::Status,
            status: None,
            query0: None,
            descriptors: core::array::from_fn(|_| Descriptor::empty()),
            presence_read: [false; 3],
            structure_read: [false; 3],
            control8: [0; 15],
            control8_bytes: 0,
            control20: [0; 3],
            control20_bytes: 0,
        }
    }
}

/// One packet-register address on the already-qualified page0. A packet's
/// payload may exceed a linear address gap; it is never split/incremented.
fn packet_address(base: u16, offset: u16) -> Result<u16> {
    let result = base.checked_add(offset).ok_or(Error::Malformed)?;
    if base >> 8 != 0 || result >= 0xff {
        return Err(Error::Unsupported);
    }
    Ok(result)
}

#[derive(Clone, Debug)]
pub struct Discovery {
    pub functions: Functions,
    pub query0: u8,
    pub status: u8,
    pub descriptors: [Descriptor; 3],
    pub control8: Item,
    pub control8_value: [u8; 15],
    pub control20: Option<Item>,
    pub control20_value: [u8; 3],
    pub data1: Item,
    pub data15: Option<Item>,
    pub max_x: u16,
    pub max_y: u16,
    pub objects: u8,
}

/// What `identify` read: page 0's first PDT entries (at most four, ending at the
/// first empty one), F01's device status and its eight-byte product identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub descriptors: [[u8; 6]; 4],
    pub count: usize,
    pub status: u8,
    pub product: [u8; 8],
}

/// The sensor's identity, read after its reset: page 0 selected, at most four
/// page-0 PDT entries, F01 status and the R11 product query at QueryBase+11.
/// Only the page select and read pointers are written; no F01 command, F12
/// configuration, calibration or firmware action.
pub fn identify<B: I2c>(bus: &mut B) -> Result<Identity> {
    bus.write(0x20, &[0xff, 0])?;
    let mut result = Identity { descriptors: [[0; 6]; 4], count: 0, status: 0, product: [0; 8] };
    let mut f01 = None;
    for (i, offset) in [0xe9, 0xe3, 0xdd, 0xd7].into_iter().enumerate() {
        bus.write_read(0x20, &[offset], &mut result.descriptors[i])?;
        let d = result.descriptors[i];
        result.count = i + 1;
        if d[5] == 0 || d[5] == 0xff {
            break;
        }
        if d[5] == 1 && f01.replace(d).is_some() {
            return Err(Error::Malformed);
        }
    }
    let d = f01.ok_or(Error::Unsupported)?;
    let start = d[0].checked_add(11).filter(|&p| p <= 247).ok_or(Error::Malformed)?;
    if d[3] == 0xff {
        return Err(Error::Malformed);
    }
    let mut status = [0];
    bus.write_read(0x20, &[d[3]], &mut status)?;
    result.status = status[0];
    if result.status & 0x40 != 0 || result.status & 15 > 1 {
        return Err(Error::DeviceReset);
    }
    bus.write_read(0x20, &[start], &mut result.product)?;
    if result.product.iter().all(|&b| b == 0) || result.product.iter().all(|&b| b == 0xff) {
        return Err(Error::Malformed);
    }
    Ok(result)
}

/// Extract the immutable page0 functions `identify` read. There is no new
/// PDT walk, page scan or literal reconstruction of live FIFO/controller state.
pub fn retained_functions(pdt: &[[u8; 6]], product: &[u8; 8]) -> Result<Functions> {
    if product != b"S3706B\0\0" || pdt.is_empty() || pdt.len() > 4 {
        return Err(Error::Unsupported);
    }
    let (mut f01, mut f12, mut irq_count, mut ended) = (None, None, 0u8, false);
    for d in pdt {
        if d[5] == 0 || d[5] == 0xff {
            ended = true;
            break;
        }
        let count = d[4] & 7;
        let f = Function {
            number: d[5],
            version: d[4] >> 5 & 3,
            query: d[0] as u16,
            command: d[1] as u16,
            control: d[2] as u16,
            data: d[3] as u16,
            irq_start: irq_count,
            irq_count: count,
        };
        irq_count = irq_count.checked_add(count).filter(|n| *n <= 8).ok_or(Error::Unsupported)?;
        match f.number {
            1 => {
                if f01.replace(f).is_some() {
                    return Err(Error::Malformed);
                }
            }
            0x12 => {
                if f12.replace(f).is_some() {
                    return Err(Error::Malformed);
                }
            }
            0x34 => {}
            _ => return Err(Error::Unsupported),
        }
    }
    let f01 = f01.ok_or(Error::Unsupported)?;
    let f12 = f12.ok_or(Error::Unsupported)?;
    if !ended || f01.irq_count != 1 || f12.irq_count != 1 || irq_count != 3 || f01.irq_start != 1 || f12.irq_start != 2
    {
        return Err(Error::Unsupported);
    }
    Ok(Functions { f01, f12, irq_count })
}

pub fn discover<B: I2c>(bus: &mut Transport<B>, functions: Functions) -> Result<Discovery> {
    discover_traced(bus, functions, &mut Trace::new())
}
pub fn discover_traced<B: I2c>(bus: &mut Transport<B>, functions: Functions, trace: &mut Trace) -> Result<Discovery> {
    let f = functions.f12;
    trace.stage = ReadStage::Status;
    let status = bus.byte(packet_address(functions.f01.data, 0)?)?;
    trace.status = Some(status);
    // Cold5's unconfigured/reset status81 is expected at this read-only phase.
    // Flash programming, CRC-in-progress and other device faults are refused.
    if status & 0x40 != 0 || status & 15 > 1 {
        return Err(Error::DeviceReset);
    }
    trace.stage = ReadStage::Query0;
    let query0 = bus.byte(packet_address(f.query, 0)?)?;
    trace.query0 = Some(query0);
    if query0 & 1 == 0 {
        return Err(Error::Unsupported);
    }
    for (index, offset) in [1, 4, 7].into_iter().enumerate() {
        Descriptor::read(bus, packet_address(f.query, offset)?, index, trace)?;
    }
    trace.stage = ReadStage::Layout;
    let descriptors = trace.descriptors.clone();
    let control8 = descriptors[1].item(8)?;
    let data1 = descriptors[2].item(1)?;
    if !(4..=15).contains(&control8.size) || control8.subpackets & 1 == 0 {
        return Err(Error::Unsupported);
    }
    let objects = data1.subpackets.count_ones();
    if !(1..=10).contains(&objects) || data1.subpackets != (1u128 << objects) - 1 || data1.size as u32 != objects * 8 {
        return Err(Error::Unsupported);
    }
    trace.stage = ReadStage::Control8;
    let mut control8_value = [0; 15];
    bus.read(packet_address(f.control, control8.offset)?, &mut control8_value[..control8.size as usize])?;
    trace.control8 = control8_value;
    trace.control8_bytes = control8.size as u8;
    let max_x = u16::from_le_bytes([control8_value[0], control8_value[1]]);
    let max_y = u16::from_le_bytes([control8_value[2], control8_value[3]]);
    if max_x == 0 || max_y == 0 || max_x > 4095 || max_y > 4095 {
        return Err(Error::Malformed);
    }
    let optional = |descriptor: &Descriptor, number| match descriptor.item(number) {
        Ok(item) => Ok(Some(item)),
        Err(Error::Unsupported) => Ok(None),
        Err(e) => Err(e),
    };
    let control20 = optional(&descriptors[1], 20)?;
    let data15 = optional(&descriptors[2], 15)?;
    let mut control20_value = [0; 3];
    if let Some(item) = control20 {
        if !(1..=3).contains(&item.size) {
            return Err(Error::Unsupported);
        }
        trace.stage = ReadStage::Control20;
        bus.read(packet_address(f.control, item.offset)?, &mut control20_value[..item.size as usize])?;
        trace.control20 = control20_value;
        trace.control20_bytes = item.size as u8;
    }
    if let Some(item) = data15 {
        if item.size != (objects as u16).div_ceil(8) {
            return Err(Error::Unsupported);
        }
    }
    // Validate derived report addresses now, but do not read/ack reports.
    packet_address(f.data, data1.offset)?;
    if let Some(item) = data15 {
        packet_address(f.data, item.offset)?;
    }
    trace.stage = ReadStage::Complete;
    Ok(Discovery {
        functions,
        status,
        query0,
        descriptors,
        control8,
        control8_value,
        control20,
        control20_value,
        data1,
        data15,
        max_x,
        max_y,
        objects: objects as u8,
    })
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
