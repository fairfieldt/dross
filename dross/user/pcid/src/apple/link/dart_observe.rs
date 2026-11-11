// SPDX-License-Identifier: GPL-2.0-or-later
//! One read-only DART diagnostic after this Engine's private chip receipt.
use super::*;
use alloc::vec::Vec;

pub const MAX_DART_READS: usize = 614;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DartArea {
    Dart,
    Port,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DartRegister {
    area: DartArea,
    offset: u16,
}
impl DartRegister {
    pub fn new(area: DartArea, offset: u16) -> Result<Self, Fault> {
        let allowed = match area {
            DartArea::Dart => {
                matches!(
                    offset,
                    0 | 4 | 8 | 12 | 0x200 | 0x208 | 0x80 | 0x170 | 0x174 | 0x104 | 0x100
                ) || (0xc00..=0xc1c).contains(&offset)
                    || (0x1000..=0x17fc).contains(&offset)
                    || (0x230..=0x23c).contains(&offset)
            }
            DartArea::Port => {
                matches!(
                    offset,
                    0x100
                        | 0x104
                        | 0x124
                        | 0x128
                        | 0x168
                        | 0x284
                        | 0x288
                        | 0x28c
                        | 0x290
                        | 0x980
                        | 0x984
                ) || (0x828..=0x924).contains(&offset)
            }
        };
        if !allowed || offset & 3 != 0 {
            return Err(Fault::Hardware);
        }
        Ok(Self { area, offset })
    }
    pub const fn area(self) -> DartArea {
        self.area
    }
    pub const fn offset(self) -> u16 {
        self.offset
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DartGeometry {
    pub page_shift: u8,
    pub version: u16,
    pub pa_width: u8,
    pub va_width: u8,
    pub sids: u16,
    pub clients: u16,
    pub ports: u8,
}
impl DartGeometry {
    pub fn decode(params: [u32; 4]) -> Result<Self, Fault> {
        let [p1, p2, p3, p4] = params;
        let value = Self {
            page_shift: ((p1 >> 24) & 15) as u8,
            version: p3 as u16,
            pa_width: ((p3 >> 24) & 63) as u8,
            va_width: ((p3 >> 16) & 63) as u8,
            sids: (p4 & 0x1ff) as u16,
            clients: ((p4 >> 16) & 0x1ff) as u16,
            ports: (((p2 >> 16) & 7).max((p2 >> 20) & 7)) as u8,
        };
        if params.contains(&u32::MAX)
            || value.page_shift != 14
            || !(1..=256).contains(&value.sids)
            || value.pa_width == 0
            || value.va_width == 0
            || value.version >= 0x0202
        {
            return Err(Fault::Unsupported);
        }
        Ok(value)
    }
    pub fn plan(self) -> Result<Vec<DartRegister>, Fault> {
        if self.page_shift != 14
            || !(1..=256).contains(&self.sids)
            || !(1..=63).contains(&self.pa_width)
            || !(1..=63).contains(&self.va_width)
            || self.version >= 0x0202
            || self.ports > 7
            || self.clients > 511
        {
            return Err(Fault::Unsupported);
        }
        let mut plan = Vec::new();
        plan.try_reserve_exact(MAX_DART_READS - 8)
            .map_err(|_| Fault::Snapshot)?;
        let mut push = |area, offset| plan.push(DartRegister::new(area, offset).unwrap());
        for offset in [0x200, 0x208, 0x80, 0x170, 0x174, 0x104, 0x100] {
            push(DartArea::Dart, offset);
        }
        for word in 0..self.sids.div_ceil(32) {
            push(DartArea::Dart, 0xc00 + 4 * word);
        }
        for sid in 0..self.sids {
            push(DartArea::Dart, 0x1000 + 4 * sid);
        }
        for sid in 0..self.sids {
            push(DartArea::Dart, 0x1400 + 4 * sid);
        }
        if (1..=4).contains(&self.ports) {
            for port in 0..self.ports {
                push(DartArea::Dart, 0x230 + 4 * port as u16);
            }
        }
        for offset in [0x100, 0x104, 0x124, 0x128, 0x168] {
            push(DartArea::Port, offset);
        }
        for index in 0..64 {
            push(DartArea::Port, 0x828 + 4 * index);
        }
        for offset in [0x284, 0x288, 0x28c, 0x290, 0x980, 0x984] {
            push(DartArea::Port, offset);
        }
        Ok(plan)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DartPower {
    pub raw: u32,
    pub measured_ns: u64,
    pub uncertain: bool,
}
impl DartPower {
    pub fn active(self) -> bool {
        let blocked = (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10);
        !self.uncertain && self.raw & (blocked | 255) == 255
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DartWord {
    pub register: DartRegister,
    pub value: u32,
    pub sampled_ns: u64,
}
pub trait DartHardware: RegisterHardware {
    fn dart_group(
        &mut self,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(BarSnapshot, u32), Fault>;
    fn dart_power(&mut self, deadline: u64) -> Result<DartPower, Fault>;
    fn dart_read(
        &mut self,
        register: DartRegister,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Sample<u32>;
}
impl<H: DartHardware> Engine<H> {
    pub fn dart_capture(&self) -> Option<&DartCapture> {
        self.dart.as_ref()
    }
    fn dart_guard(&mut self, expected: BarSnapshot, deadline: u64) -> Result<BarSnapshot, Fault> {
        let before = self.time(deadline)?;
        let power = self.hardware.dart_power(deadline);
        let checked = self.time(deadline)?;
        let power = power?;
        self.dart.as_mut().unwrap().last_power = Some(power);
        if !power.active() || !(before..=checked).contains(&power.measured_ns) {
            return Err(Fault::Hardware);
        }
        let port = self.port(deadline)?;
        if [port.clock, port.status, port.reset, port.link].contains(&u32::MAX)
            || port.clock & 1 != 1
            || port.status & 1 != 1
            || port.reset & 1 != 1
            || port.link & 5 != 1
        {
            return Err(Fault::Hardware);
        }
        let observed = self.hardware.dart_group(deadline, &mut self.clock);
        self.time(deadline)?;
        let (group, selector) = observed?;
        self.dart.as_mut().unwrap().selector = selector;
        if !snapshot::active_group(group) || !expected.stable_eq(group) {
            return Err(Fault::Config);
        }
        if selector != 0x18000000 {
            return Err(Fault::Readback);
        }
        let now = self.time(deadline)?;
        let capture = self.dart.as_mut().unwrap();
        capture.last_guard_ns = now;
        capture.guards = capture.guards.checked_add(1).ok_or(Fault::Snapshot)?;
        Ok(group)
    }
    fn dart_word(
        &mut self,
        expected: BarSnapshot,
        register: DartRegister,
        deadline: u64,
    ) -> Result<u32, Fault> {
        self.dart_guard(expected, deadline)?;
        self.time(deadline)?;
        let mut sample = self.hardware.dart_read(register, deadline, &mut self.clock);
        let sampled = self.time(deadline);
        if let Err(fault) = sampled {
            sample.outcome = Err(fault);
        }
        if let Some(value) = sample.raw {
            let capture = self.dart.as_mut().unwrap();
            if capture.words.len() >= MAX_DART_READS {
                return Err(Fault::Snapshot);
            }
            capture.words.push(DartWord {
                register,
                value,
                sampled_ns: sampled.unwrap_or(0),
            });
        }
        sample.outcome?;
        let value = sample.raw.ok_or(Fault::Hardware)?;
        self.dart_guard(expected, deadline)?;
        Ok(value)
    }
    pub fn observe_dart(&mut self, deadline: u64) -> Result<DartGeometry, Failure> {
        if self.phase != Phase::ChipIdentified || self.dart.is_some() {
            if let Some(capture) = self.dart.as_mut() {
                capture.complete = false;
                capture.fault = Some(Fault::Reused);
            }
            return Err(self.failure(Fault::Reused));
        }
        let receipt = self.identified.ok_or_else(|| self.failure(Fault::Reused))?;
        self.phase = Phase::DartObserving;
        self.dart = Some(DartCapture::new(
            receipt.identity.raw,
            receipt.finished_ns,
            self.deadline.unwrap_or(0),
        ));
        let result = self.observe_dart_inner(receipt, deadline);
        if let Err(fault) = result {
            let capture = self.dart.as_mut().unwrap();
            capture.fault = Some(fault);
            capture.complete = false;
        }
        result.map_err(|fault| self.failure(fault))
    }
    fn observe_dart_inner(
        &mut self,
        receipt: registers::RegisterReceipt,
        deadline: u64,
    ) -> Result<DartGeometry, Fault> {
        if self.deadline != Some(deadline) {
            return Err(Fault::Deadline);
        }
        let start = self.time(deadline)?;
        let capture = self.dart.as_mut().unwrap();
        capture.started_ns = start;
        capture
            .words
            .try_reserve_exact(MAX_DART_READS)
            .map_err(|_| Fault::Snapshot)?;
        if receipt.finished_ns > start
            || receipt.identity.raw != 0x10074387
            || receipt.selector != 0x18000000
        {
            return Err(Fault::Chip);
        }
        let before = self.sizing_snapshot(deadline)?;
        if !snapshot::active_group(before) || !receipt.snapshot.stable_eq(before) {
            return Err(Fault::Config);
        }
        self.dart.as_mut().unwrap().before = Some(before);
        let mut params = [0; 4];
        for (index, offset) in [0, 4, 8, 12].into_iter().enumerate() {
            params[index] =
                self.dart_word(before, DartRegister::new(DartArea::Dart, offset)?, deadline)?;
        }
        let geometry = DartGeometry::decode(params)?;
        for register in geometry.plan()? {
            let value = self.dart_word(before, register, deadline)?;
            if register.area == DartArea::Port {
                if register.offset == 0x124 && value != before.msi_config {
                    return Err(Fault::Config);
                }
                if (0x828..=0x924).contains(&register.offset)
                    && value != before.routes[(register.offset as usize - 0x828) / 4]
                {
                    return Err(Fault::LiveRoute);
                }
            }
            if register.area == DartArea::Dart
                && ((register.offset == 0x80 || register.offset == 0x100) && value & (1 << 31) != 0)
            {
                return Err(Fault::Hardware);
            }
        }
        let mut after_params = [0; 4];
        for (index, offset) in [0, 4, 8, 12].into_iter().enumerate() {
            after_params[index] =
                self.dart_word(before, DartRegister::new(DartArea::Dart, offset)?, deadline)?;
        }
        if after_params != params {
            return Err(Fault::Readback);
        }
        let after = self.dart_guard(before, deadline)?;
        let finished = self.time(deadline)?;
        let capture = self.dart.as_mut().unwrap();
        capture.after = Some(after);
        capture.finished_ns = finished;
        capture.complete = true;
        capture.qualified_data().map_err(|_| Fault::Snapshot)?;
        self.phase = Phase::DartObserved;
        Ok(geometry)
    }
}
