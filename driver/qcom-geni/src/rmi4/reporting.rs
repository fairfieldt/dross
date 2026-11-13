// SPDX-License-Identifier: GPL-2.0-only
//! Fixed S3706B reporting session. Only F01 configured/normal and its derived
//! F01+absolute-F12 interrupt mask are writable; no F12 control/reset/firmware.
//! Source pins: results/oneplus-6/port-20261111/touch/ownership/
//! s3706-control-reference-2.json and s3706-configure-poll-contract-2.json.
use super::{Contact, Frame, Transport, discovery::Discovery};
use crate::{Error, I2c, Result};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Prepared,
    Configuring,
    Configured,
    Faulted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Prepared,
    Ctrl23,
    Ctrl28,
    Ctrl8,
    Ctrl20,
    StatusBefore,
    ControlRead,
    ControlWrite,
    ControlReadback,
    WaitConfigured,
    ClearAttention,
    MaskWrite,
    MaskReadback,
    StatusAfter,
    PrerequisitesAfter,
    Frame,
    StatusAfterFrame,
    Complete,
}
#[derive(Clone, Debug)]
pub struct Trace {
    pub stage: Stage,
    pub control23: Option<[u8; 3]>,
    pub control28: Option<u8>,
    pub control20: Option<[u8; 3]>,
    pub control8: Option<[u8; 15]>,
    pub status: Option<u8>,
    pub control0: Option<u8>,
    pub expected0: Option<u8>,
    pub expected_readback: Option<u8>,
    pub readback0: Option<u8>,
    pub irq: Option<u8>,
    pub mask_readback: Option<u8>,
    pub packet: Option<[u8; 80]>,
}
impl Trace {
    fn new() -> Self {
        Self {
            stage: Stage::Prepared,
            control23: None,
            control28: None,
            control20: None,
            control8: None,
            status: None,
            control0: None,
            expected0: None,
            expected_readback: None,
            readback0: None,
            irq: None,
            mask_readback: None,
            packet: None,
        }
    }
}
/// The sensor maxima (F12 control 8) of the panels this driver reports for:
/// the OnePlus 6's 1080x2280 and the 6T's 1080x2340.
pub const PANELS: [(u16, u16); 2] = [(1079, 2279), (1079, 2339)];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// The sensor's maximum x and y, one of PANELS.
    pub max: (u16, u16),
    pub frame: Option<Frame>,
    pub status: u8,
    pub seed: bool,
}
/// No Clone/Default: actual configured state stays with its retained owner.
pub struct Reporting {
    phase: Phase,
    pub trace: Trace,
    layout: Discovery,
}
impl Reporting {
    pub fn prepare(layout: &Discovery) -> Result<Self> {
        let f = layout.functions;
        if !PANELS.contains(&(layout.max_x, layout.max_y))
            || layout.objects != 10
            || f.f01.control != 0x0d
            || f.f01.data != 6
            || f.f01.irq_start != 1
            || f.f01.irq_count != 1
            || f.f12.control != 0x13
            || f.f12.data != 8
            || f.f12.irq_start != 2
            || f.f12.irq_count != 1
            || f.irq_count != 3
            || layout.control8.offset != 0
            || layout.control8.size != 15
            || layout.data1.offset != 0
            || layout.data1.size != 80
            || layout.data1.subpackets != 0x3ff
        {
            return Err(Error::Unsupported);
        }
        for (number, offset, size, subpackets) in [(20, 6, 3, 3), (23, 8, 3, 7), (28, 10, 1, 1)] {
            let item = layout.descriptors[1].item(number)?;
            if (item.offset, item.size, item.subpackets) != (offset, size, subpackets) {
                return Err(Error::Unsupported);
            }
        }
        if layout.control20_value != [1, 1, 0] {
            return Err(Error::Unsupported);
        }
        Ok(Self { phase: Phase::Prepared, trace: Trace::new(), layout: layout.clone() })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn poison(&mut self) {
        self.phase = Phase::Faulted
    }
    fn status<B: I2c>(&mut self, bus: &mut Transport<B>, configured: bool) -> Result<u8> {
        let status = bus.byte(6)?;
        self.trace.status = Some(status);
        if status & 0x40 != 0 || status & 15 > 1 || configured && status & 0x80 != 0 {
            return Err(Error::DeviceReset);
        }
        Ok(status)
    }
    fn prerequisites<B: I2c>(&mut self, bus: &mut Transport<B>) -> Result<()> {
        self.trace.stage = Stage::Ctrl23;
        let mut c23 = [0; 3];
        bus.read(0x1b, &mut c23)?;
        self.trace.control23 = Some(c23);
        self.trace.stage = Stage::Ctrl28;
        let c28 = bus.byte(0x1d)?;
        self.trace.control28 = Some(c28);
        self.trace.stage = Stage::Ctrl8;
        let mut c8 = [0; 15];
        bus.read(0x13, &mut c8)?;
        self.trace.control8 = Some(c8);
        self.trace.stage = Stage::Ctrl20;
        let mut c20 = [0; 3];
        bus.read(0x19, &mut c20)?;
        self.trace.control20 = Some(c20);
        // R11 DSX Ctrl23: finger-enable bit0/max_reported_objects byte1.
        // RPT_TYPE/X/Y/Z/WX/WY bits0..7 are all present in the8-byte record.
        if !object_policy(c23, c28)
            || c8 != self.layout.control8_value
            || c20 != self.layout.control20_value
            || c20[2] & 2 != 0
        {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
    fn frame<B: I2c>(&mut self, bus: &mut Transport<B>, seed: bool) -> Result<Report> {
        self.trace.stage = Stage::Frame;
        let mut packet = [0; 80];
        bus.read(8, &mut packet)?;
        self.trace.packet = Some(packet);
        let frame = decode_s3706(&packet, self.layout.max_x, self.layout.max_y)?;
        self.trace.stage = Stage::StatusAfterFrame;
        let status = self.status(bus, true)?;
        Ok(Report { max: (self.layout.max_x, self.layout.max_y), frame: Some(frame), status, seed })
    }
    pub fn configure<B: I2c>(
        &mut self,
        bus: &mut Transport<B>,
        mut now: impl FnMut() -> Result<u64>,
    ) -> Result<Report> {
        if self.phase != Phase::Prepared {
            return Err(Error::BadRequest);
        }
        self.phase = Phase::Configuring;
        let result = (|| {
            self.prerequisites(bus)?;
            self.trace.stage = Stage::StatusBefore;
            self.status(bus, false)?;
            self.trace.stage = Stage::ControlRead;
            let old = bus.byte(0x0d)?;
            self.trace.control0 = Some(old);
            let expected = configured_control0(old);
            self.trace.expected0 = Some(expected);
            self.trace.expected_readback = Some(configured_readback(old));
            self.trace.stage = Stage::ControlWrite;
            bus.write(0x0d, &[expected])?;
            self.trace.stage = Stage::ControlReadback;
            let readback = bus.byte(0x0d)?;
            self.trace.readback0 = Some(readback);
            if readback != configured_readback(old) {
                return Err(Error::Malformed);
            }
            self.trace.stage = Stage::WaitConfigured;
            let end = now()?.checked_add(100_000_000).ok_or(Error::Timeout)?;
            loop {
                if now()? >= end {
                    return Err(Error::Timeout);
                }
                if self.status(bus, false)? & 0x80 == 0 {
                    break;
                }
            }
            self.trace.stage = Stage::ClearAttention;
            self.trace.irq = Some(bus.byte(7)?);
            self.trace.stage = Stage::MaskWrite;
            bus.write(0x0e, &[0x06])?;
            self.trace.stage = Stage::MaskReadback;
            let mask = bus.byte(0x0e)?;
            self.trace.mask_readback = Some(mask);
            if mask != 6 {
                return Err(Error::Malformed);
            }
            self.trace.stage = Stage::StatusAfter;
            self.status(bus, true)?;
            self.trace.stage = Stage::PrerequisitesAfter;
            self.prerequisites(bus)?;
            let report = self.frame(bus, true)?;
            self.trace.stage = Stage::Complete;
            Ok(report)
        })();
        self.phase = if result.is_ok() { Phase::Configured } else { Phase::Faulted };
        result
    }
    pub fn poll<B: I2c>(&mut self, bus: &mut Transport<B>) -> Result<Report> {
        if self.phase != Phase::Configured {
            return Err(Error::BadRequest);
        }
        self.trace.packet = None;
        let result = (|| {
            self.trace.stage = Stage::StatusBefore;
            let mut word = [0; 2];
            bus.read(6, &mut word)?;
            let status = word[0];
            self.trace.status = Some(status);
            self.trace.irq = Some(word[1]);
            if status & 0xc0 != 0 || status & 15 > 1 {
                return Err(Error::DeviceReset);
            }
            if word[1] & 4 == 0 {
                return Ok(Report { max: (self.layout.max_x, self.layout.max_y), frame: None, status, seed: false });
            }
            self.frame(bus, false)
        })();
        if result.is_err() {
            self.phase = Phase::Faulted
        } else {
            self.trace.stage = Stage::Complete
        }
        result
    }
}
/// S3706 R11 int_touch uses twelve-bit nibble expressions, not generic16-bit
/// coordinate fields. Known inactive/nonfinger slots may contain stale bytes.
pub fn decode_s3706(packet: &[u8], max_x: u16, max_y: u16) -> Result<Frame> {
    if packet.len() != 80 || !PANELS.contains(&(max_x, max_y)) {
        return Err(Error::Malformed);
    }
    let mut frame = Frame::default();
    for (id, b) in packet.chunks_exact(8).enumerate() {
        match b[0] {
            1 | 6 => {}
            0 | 2 | 3 | 4 | 7 | 8 | 10 | 11 | 12 | 13 => continue,
            _ => return Err(Error::Malformed),
        }
        let x = ((u16::from(b[2] & 0x0f)) << 8) | u16::from(b[1]);
        let y = ((u16::from(b[4] & 0x0f)) << 8) | u16::from(b[3]);
        if x > max_x || y > max_y {
            return Err(Error::Malformed);
        }
        frame.contacts[frame.count as usize] = Contact { id: id as u8, x, y, pressure: b[5] };
        frame.count += 1;
    }
    Ok(frame)
}
#[cfg(test)]
#[path = "reporting_tests.rs"]
mod tests;

/// Exact fixed transaction boundary used by the kernel reporting owner. The
/// readback-derived RMW value is not a caller operand or a powered boolean.
pub struct FixedBus<B: I2c> {
    bus: B,
    configure: bool,
    old0: Option<u8>,
    attempted0: bool,
    ack0: bool,
    readback0: bool,
    configured_seen: bool,
    cleared: bool,
    attempted1: bool,
    ack1: bool,
    readback1: bool,
}
impl<B: I2c> FixedBus<B> {
    pub fn configuration(bus: B) -> Self {
        Self::new(bus, true)
    }
    pub fn polling(bus: B) -> Self {
        Self::new(bus, false)
    }
    fn new(bus: B, configure: bool) -> Self {
        Self {
            bus,
            configure,
            old0: None,
            attempted0: false,
            ack0: false,
            readback0: false,
            configured_seen: false,
            cleared: false,
            attempted1: false,
            ack1: false,
            readback1: false,
        }
    }
}
impl<B: I2c> I2c for FixedBus<B> {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<()> {
        if address != 0x20 {
            return Err(Error::BadRequest);
        }
        if bytes == [0xff, 0] {
            return self.bus.write(address, bytes);
        }
        if !self.configure {
            return Err(Error::BadRequest);
        }
        match bytes {
            [0x0d, value] if !self.attempted0 && self.old0.is_some_and(|old| *value == configured_control0(old)) => {
                self.attempted0 = true;
                self.bus.write(address, bytes)?;
                self.ack0 = true;
                Ok(())
            }
            [0x0e, 6] if !self.attempted1 && self.ack0 && self.readback0 && self.configured_seen && self.cleared => {
                self.attempted1 = true;
                self.bus.write(address, bytes)?;
                self.ack1 = true;
                Ok(())
            }
            _ => Err(Error::BadRequest),
        }
    }
    fn write_read(&mut self, address: u8, pointer: &[u8], response: &mut [u8]) -> Result<()> {
        if address != 0x20 || pointer.len() != 1 {
            return Err(Error::BadRequest);
        }
        let reg = pointer[0];
        let n = response.len();
        let admitted = if self.configure {
            matches!((reg, n), (0x1b, 3) | (0x1d, 1) | (0x13, 15) | (0x19, 3) | (6, 1) | (0x0d, 1) | (7, 1) | (0x0e, 1))
                || reg == 8 && n == 80 && self.readback1
        } else {
            matches!((reg, n), (6, 2) | (8, 80) | (6, 1))
        };
        if !admitted {
            return Err(Error::BadRequest);
        }
        if self.configure && reg == 7 && !(self.ack0 && self.readback0 && self.configured_seen && !self.cleared) {
            return Err(Error::BadRequest);
        }
        if self.configure && reg == 0x0e && !self.ack1 {
            return Err(Error::BadRequest);
        }
        self.bus.write_read(address, pointer, response)?;
        if self.configure {
            if reg == 0x0d {
                if !self.attempted0 {
                    self.old0 = Some(response[0])
                } else if self.ack0 {
                    self.readback0 = self.old0.is_some_and(|old| response[0] == configured_readback(old))
                }
            }
            if reg == 6 && self.ack0 && response[0] & 0xc0 == 0 && response[0] & 15 <= 1 {
                self.configured_seen = true
            }
            if reg == 7 {
                self.cleared = true
            }
            if reg == 0x0e {
                self.readback1 = response[0] == 6
            }
        }
        Ok(())
    }
}

/// Linux F01 normal/no-sleep/configured policy, preserving every other bit.
pub fn configured_control0(old: u8) -> u8 {
    (old & !0x03) | 0x84
}

/// Exact source-defined Ctrl23 object and Ctrl28 eight-field prerequisites.
pub fn object_policy(c23: [u8; 3], c28: u8) -> bool {
    c23[0] & 1 != 0 && c23[1] == 10 && c28 == 0xff
}

/// RMI4 Rev.E section3.2.1/page31: Configured is a write event and reads0.
/// Check the complete expected byte; never mask an unexpected actual read.
/// Actual configuration is separately proven by DeviceStatus.Unconfigured.
pub fn configured_readback(old: u8) -> u8 {
    configured_control0(old) & !0x80
}
