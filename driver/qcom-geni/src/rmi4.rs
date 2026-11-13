// SPDX-License-Identifier: GPL-2.0-only
//! Synaptics paged I2C transport, PDT/F01/F12 discovery and complete OSCR frames.
//! Packet-register offsets count registers, not the byte size of each packet.
use crate::{Error, I2c, Result};
use oscar_desktop::protocol::{Input, TouchPoint};

pub mod discovery;
pub mod reporting;

pub struct Transport<B: I2c> {
    bus: B,
    page: Option<u8>,
}
impl<B: I2c> Transport<B> {
    pub fn new(bus: B) -> Self {
        Self { bus, page: None }
    }
    pub fn into_bus(self) -> B {
        self.bus
    }
    fn select(&mut self, page: u8) -> Result<()> {
        if self.page != Some(page) {
            self.page = None;
            self.bus.write(0x20, &[0xff, page])?;
            self.page = Some(page);
        }
        Ok(())
    }
    pub fn read(&mut self, address: u16, data: &mut [u8]) -> Result<()> {
        if address & 255 == 255 || data.is_empty() || data.len() > 512 {
            return Err(Error::BadRequest);
        }
        self.select((address >> 8) as u8)?;
        let result = self.bus.write_read(0x20, &[address as u8], data);
        if result.is_err() {
            self.page = None;
        }
        result
    }
    pub fn write(&mut self, address: u16, data: &[u8]) -> Result<()> {
        if address & 255 == 255 || data.is_empty() || data.len() > 255 {
            return Err(Error::BadRequest);
        }
        self.select((address >> 8) as u8)?;
        let mut packet = [0; 256];
        packet[0] = address as u8;
        packet[1..=data.len()].copy_from_slice(data);
        let result = self.bus.write(0x20, &packet[..data.len() + 1]);
        if result.is_err() {
            self.page = None;
        }
        result
    }
    fn byte(&mut self, address: u16) -> Result<u8> {
        let mut b = [0];
        self.read(address, &mut b)?;
        Ok(b[0])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Function {
    pub number: u8,
    pub version: u8,
    pub query: u16,
    pub command: u16,
    pub control: u16,
    pub data: u16,
    pub irq_start: u8,
    pub irq_count: u8,
}
#[derive(Clone, Copy, Debug)]
pub struct Functions {
    pub f01: Function,
    pub f12: Function,
    pub irq_count: u8,
}
pub fn discover<B: I2c>(bus: &mut Transport<B>) -> Result<Functions> {
    let (mut f01, mut f12, mut irq_count, mut empty) = (None, None, 0u8, 0);
    let mut finished = false;
    for page in 0u16..16 {
        let mut present = false;
        for offset in (5u16..=0xe9).rev().step_by(6) {
            let mut b = [0; 6];
            bus.read(page << 8 | offset, &mut b)?;
            if b[5] == 0 || b[5] == 255 {
                break;
            }
            present = true;
            let count = b[4] & 7;
            let function = Function {
                number: b[5],
                version: b[4] >> 5 & 3,
                query: page << 8 | b[0] as u16,
                command: page << 8 | b[1] as u16,
                control: page << 8 | b[2] as u16,
                data: page << 8 | b[3] as u16,
                irq_start: irq_count,
                irq_count: count,
            };
            irq_count = irq_count.checked_add(count).filter(|&n| n <= 32).ok_or(Error::Unsupported)?;
            match function.number {
                1 => {
                    if f01.replace(function).is_some() {
                        return Err(Error::Malformed);
                    }
                }
                0x12 => {
                    if f12.replace(function).is_some() {
                        return Err(Error::Malformed);
                    }
                }
                _ => {}
            }
        }
        empty = if present { 0 } else { empty + 1 };
        if empty == 2 {
            finished = true;
            break;
        }
    }
    if !finished {
        return Err(Error::Unsupported);
    }
    Ok(Functions { f01: f01.ok_or(Error::Unsupported)?, f12: f12.ok_or(Error::Unsupported)?, irq_count })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub offset: u16,
    pub size: u16,
    pub subpackets: u128,
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, count: usize) -> Result<&'a [u8]> {
    let end = cursor.checked_add(count).ok_or(Error::Malformed)?;
    let result = bytes.get(*cursor..end).ok_or(Error::Malformed)?;
    *cursor = end;
    Ok(result)
}
pub fn descriptor_item(presence: &[u8], structure: &[u8], wanted: u16) -> Result<Item> {
    if presence.is_empty() || presence.len() > 35 || structure.is_empty() || structure.len() > 512 {
        return Err(Error::Malformed);
    }
    let prefix = if presence[0] == 0 { 3 } else { 1 };
    let size = if prefix == 3 {
        u16::from_le_bytes(presence.get(1..3).ok_or(Error::Malformed)?.try_into().unwrap()) as usize
    } else {
        presence[0] as usize
    };
    if size != structure.len() {
        return Err(Error::Malformed);
    }
    let bitmap = presence.get(prefix..).ok_or(Error::Malformed)?;
    let (mut cursor, mut offset, mut found) = (0usize, 0u16, None);
    for register in 0..bitmap.len() * 8 {
        if bitmap[register / 8] & (1 << (register % 8)) == 0 {
            continue;
        }
        let mut size = take(structure, &mut cursor, 1)?[0] as u32;
        if size == 0 {
            size = u16::from_le_bytes(take(structure, &mut cursor, 2)?.try_into().unwrap()) as u32;
        }
        if size == 0 {
            size = u32::from_le_bytes(take(structure, &mut cursor, 4)?.try_into().unwrap());
        }
        if size == 0 || size > 512 {
            return Err(Error::Unsupported);
        }
        let (mut bit, mut packets) = (0usize, 0u128);
        loop {
            let b = take(structure, &mut cursor, 1)?[0];
            for index in 0..7 {
                if b & (1 << index) != 0 && register as u16 == wanted {
                    if bit + index >= 128 {
                        return Err(Error::Unsupported);
                    }
                    packets |= 1u128 << (bit + index);
                }
            }
            bit += 7;
            if bit > 256 {
                return Err(Error::Malformed);
            }
            if b & 128 == 0 {
                break;
            }
        }
        if register as u16 == wanted {
            found = Some(Item { offset, size: size as u16, subpackets: packets });
        }
        offset = offset.checked_add(1).ok_or(Error::Malformed)?;
    }
    if structure[cursor..].iter().any(|&b| b != 0) {
        return Err(Error::Malformed);
    }
    found.ok_or(Error::Unsupported)
}

fn read_descriptor<B: I2c>(bus: &mut Transport<B>, address: u16, wanted: u16) -> Result<Item> {
    let count = bus.byte(address)? as usize;
    if count == 0 || count > 35 {
        return Err(Error::Malformed);
    }
    let mut presence = [0; 35];
    bus.read(address.checked_add(1).ok_or(Error::Malformed)?, &mut presence[..count])?;
    let length = if presence[0] != 0 {
        presence[0] as usize
    } else {
        if count < 3 {
            return Err(Error::Malformed);
        }
        u16::from_le_bytes([presence[1], presence[2]]) as usize
    };
    if length == 0 || length > 512 {
        return Err(Error::Unsupported);
    }
    let mut structure = [0; 512];
    bus.read(address.checked_add(2).ok_or(Error::Malformed)?, &mut structure[..length])?;
    descriptor_item(&presence[..count], &structure[..length], wanted)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub id: u8,
    pub x: u16,
    pub y: u16,
    pub pressure: u8,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub contacts: [Contact; 16],
    pub count: u8,
}

pub fn decode_f12(data: &[u8], objects: u8, max_x: u16, max_y: u16) -> Result<Frame> {
    if objects == 0 || objects > 16 || data.len() != objects as usize * 8 || max_x == 0 || max_y == 0 {
        return Err(Error::Malformed);
    }
    let mut frame = Frame::default();
    for (id, object) in data.chunks_exact(8).enumerate() {
        match object[0] {
            0 | 2 | 3 | 4 | 7 | 8 | 10 | 11 | 12 | 13 => continue,
            1 | 6 => {}
            _ => return Err(Error::Malformed),
        }
        let x = u16::from_le_bytes([object[1], object[2]]);
        let y = u16::from_le_bytes([object[3], object[4]]);
        if x > max_x || y > max_y {
            return Err(Error::Malformed);
        }
        frame.contacts[frame.count as usize] = Contact { id: id as u8, x, y, pressure: object[5] };
        frame.count += 1;
    }
    Ok(frame)
}

#[derive(Clone, Copy, Debug)]
pub struct Sensor {
    pub functions: Functions,
    pub max_x: u16,
    pub max_y: u16,
    pub objects: u8,
    pub data_address: u16,
    pub data_bytes: u16,
}
impl Sensor {
    fn validate(&self) -> Result<()> {
        if self.objects == 0
            || self.objects > 16
            || self.data_bytes != self.objects as u16 * 8
            || self.max_x == 0
            || self.max_y == 0
            || self.functions.irq_count == 0
            || self.functions.irq_count > 32
            || self.functions.f12.irq_count == 0
            || self.functions.f12.irq_start >= 32
            || self.functions.f12.irq_count > 7
            || self.functions.f01.irq_count > 7
            || self.functions.f12.irq_start as u16 + self.functions.f12.irq_count as u16
                > self.functions.irq_count as u16
            || self.functions.f01.irq_start as u16 + self.functions.f01.irq_count as u16 > 32
        {
            return Err(Error::Malformed);
        }
        Ok(())
    }
    pub fn probe<B: I2c>(bus: &mut Transport<B>) -> Result<Self> {
        let functions = discover(bus)?;
        if bus.byte(functions.f12.query)? & 1 == 0 {
            return Err(Error::Unsupported);
        }
        let control = read_descriptor(bus, functions.f12.query.checked_add(4).ok_or(Error::Malformed)?, 8)?;
        let data = read_descriptor(bus, functions.f12.query.checked_add(7).ok_or(Error::Malformed)?, 1)?;
        if control.size < 4 || control.size > 15 || control.subpackets & 1 == 0 {
            return Err(Error::Unsupported);
        }
        let objects = data.subpackets.count_ones();
        if objects == 0 || objects > 16 || data.subpackets != (1u128 << objects) - 1 || data.size as u32 != objects * 8
        {
            return Err(Error::Unsupported);
        }
        let mut tuning = [0; 15];
        bus.read(
            functions.f12.control.checked_add(control.offset).ok_or(Error::Malformed)?,
            &mut tuning[..control.size as usize],
        )?;
        let max_x = u16::from_le_bytes([tuning[0], tuning[1]]);
        let max_y = u16::from_le_bytes([tuning[2], tuning[3]]);
        if max_x == 0 || max_y == 0 {
            return Err(Error::Malformed);
        }
        let sensor = Self {
            functions,
            max_x,
            max_y,
            objects: objects as u8,
            data_address: functions.f12.data.checked_add(data.offset).ok_or(Error::Malformed)?,
            data_bytes: data.size,
        };
        sensor.validate()?;
        Ok(sensor)
    }
    /// Touch-only software configuration. No reset, firmware update, raw-sensor
    /// test or F54 calibration is ever issued by this driver.
    pub fn configure<B: I2c>(&self, bus: &mut Transport<B>) -> Result<()> {
        self.validate()?;
        let f = self.functions.f01;
        let status = bus.byte(f.data)?;
        if status & 0x40 != 0 {
            return Err(Error::Unsupported);
        }
        if status & 15 > 1 {
            return Err(if status & 15 == 6 { Error::Busy } else { Error::Bus });
        }
        let old = bus.byte(f.control)?;
        bus.write(f.control, &[(old & !3) | 0x80 | 4])?; // configured, normal mode, no-sleep
        let mut mask = if f.irq_count == 0 { 0 } else { ((1u32 << f.irq_count) - 1) << f.irq_start };
        if self.functions.f12.irq_count == 0 {
            return Err(Error::Unsupported);
        }
        mask |= 1u32 << self.functions.f12.irq_start; // absolute F12 only; relative disabled
        let bytes = self.functions.irq_count.div_ceil(8) as usize;
        if bytes == 0 || bytes > 4 {
            return Err(Error::Malformed);
        }
        bus.write(f.control.checked_add(1).ok_or(Error::Malformed)?, &mask.to_le_bytes()[..bytes])
    }
    pub fn read_frame<B: I2c>(&self, bus: &mut Transport<B>) -> Result<Option<Frame>> {
        self.validate()?;
        let f = self.functions.f01;
        let status = bus.byte(f.data)?;
        if status & (0x80 | 0x40) != 0 || status & 15 == 1 {
            return Err(Error::DeviceReset);
        }
        if status & 15 != 0 {
            return Err(if status & 15 == 6 { Error::Busy } else { Error::Bus });
        }
        let count = self.functions.irq_count.div_ceil(8) as usize;
        let mut interrupts = [0; 4];
        if count == 0 || count > 4 {
            return Err(Error::Malformed);
        }
        bus.read(f.data.checked_add(1).ok_or(Error::Malformed)?, &mut interrupts[..count])?;
        if u32::from_le_bytes(interrupts) & (1u32 << self.functions.f12.irq_start) == 0 {
            return Ok(None);
        }
        let mut packet = [0; 128];
        bus.read(self.data_address, &mut packet[..self.data_bytes as usize])?;
        decode_f12(&packet[..self.data_bytes as usize], self.objects, self.max_x, self.max_y).map(Some)
    }
}

/// Full contact frames in physical scanout coordinates, matching the USB seat
/// protocol. A transport/reset/malformed-report error must publish cancel().
pub struct Seat {
    device: u32,
    width: u32,
    height: u32,
    max_x: u16,
    max_y: u16,
}
impl Seat {
    pub fn new(device: u32, width: u32, height: u32, sensor: &Sensor) -> Result<Self> {
        sensor.validate()?;
        if device == 0
            || width == 0
            || height == 0
            || width > i32::MAX as u32
            || height > i32::MAX as u32
            || sensor.max_x == 0
            || sensor.max_y == 0
        {
            return Err(Error::BadRequest);
        }
        Ok(Self { device, width, height, max_x: sensor.max_x, max_y: sensor.max_y })
    }
    pub fn frame(&self, frame: &Frame, time: u64) -> Result<Input> {
        if frame.count > 16 {
            return Err(Error::Malformed);
        }
        let mut contacts = [TouchPoint::default(); 16];
        let mut ids = 0u16;
        for (index, point) in frame.contacts[..frame.count as usize].iter().enumerate() {
            if point.id >= 16 || ids & (1 << point.id) != 0 || point.x > self.max_x || point.y > self.max_y {
                return Err(Error::Malformed);
            }
            ids |= 1 << point.id;
            contacts[index] = TouchPoint {
                id: point.id as u32,
                x: (point.x as u64 * (self.width - 1) as u64 / self.max_x as u64) as i32,
                y: (point.y as u64 * (self.height - 1) as u64 / self.max_y as u64) as i32,
            };
        }
        Ok(Input::TouchFrame { device: self.device, time, count: frame.count, contacts, cancel: false })
    }
    pub fn cancel(&self, time: u64) -> Input {
        Input::TouchFrame { device: self.device, time, count: 0, contacts: [TouchPoint::default(); 16], cancel: true }
    }
}
