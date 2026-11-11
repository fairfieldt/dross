// SPDX-License-Identifier: GPL-2.0-or-later
//! AWDO is a private DART diagnostic, separate from the unchanged AWOT codec.
//! Offline consistency never establishes live hardware provenance or DMA safety.
use super::*;
use alloc::vec::Vec;
const HEADER: usize = 96;
const GROUP: usize = 452;
pub const MAX_DART_FRAME: usize = HEADER + 2 * GROUP + MAX_DART_READS * 16 + 4;
pub const DART_READY: &[u8] = b"AWDO-ready-v1";
pub const DART_FILE: &str = "wifi-dart.snapshot";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DartDataError {
    Malformed,
    Incomplete,
    Time,
    Group,
    Plan,
}
#[derive(Clone, Debug)]
pub struct DartCapture {
    pub chip: u32,
    pub chip_finished_ns: u64,
    pub started_ns: u64,
    pub finished_ns: u64,
    pub deadline: u64,
    pub selector: u32,
    pub before: Option<BarSnapshot>,
    pub after: Option<BarSnapshot>,
    pub words: Vec<DartWord>,
    pub guards: u32,
    pub last_power: Option<DartPower>,
    pub last_guard_ns: u64,
    pub complete: bool,
    pub fault: Option<Fault>,
}
impl DartCapture {
    pub(super) fn new(chip: u32, chip_finished_ns: u64, deadline: u64) -> Self {
        Self {
            chip,
            chip_finished_ns,
            started_ns: 0,
            finished_ns: 0,
            deadline,
            selector: 0,
            before: None,
            after: None,
            words: Vec::new(),
            guards: 0,
            last_power: None,
            last_guard_ns: 0,
            complete: false,
            fault: None,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>, DartDataError> {
        if self.words.len() > MAX_DART_READS {
            return Err(DartDataError::Malformed);
        }
        let flags = u32::from(self.before.is_some())
            | u32::from(self.after.is_some()) << 1
            | u32::from(self.complete) << 2
            | u32::from(self.last_power.is_some()) << 3;
        let len = HEADER
            + usize::from(self.before.is_some()) * GROUP
            + self.words.len() * 16
            + usize::from(self.after.is_some()) * GROUP
            + 4;
        let mut b = alloc::vec![0;HEADER];
        b[..4].copy_from_slice(b"AWDO");
        for (at, value) in [
            (4, 1u16),
            (6, HEADER as u16),
            (16, snapshot::fault_code(self.fault)),
            (18, self.words.len() as u16),
        ] {
            b[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [
            (8, len as u32),
            (12, flags),
            (20, self.chip),
            (24, self.selector),
            (64, self.guards),
        ] {
            b[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [
            (32, self.started_ns),
            (40, self.finished_ns),
            (48, self.deadline),
            (56, self.chip_finished_ns),
            (88, self.last_guard_ns),
        ] {
            b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        if let Some(power) = self.last_power {
            b[72..76].copy_from_slice(&power.raw.to_le_bytes());
            b[76..80].copy_from_slice(&u32::from(power.uncertain).to_le_bytes());
            b[80..88].copy_from_slice(&power.measured_ns.to_le_bytes());
        }
        if let Some(group) = self.before {
            snapshot::group_write(&mut b, group);
        }
        for word in &self.words {
            b.extend_from_slice(
                &(match word.register.area() {
                    DartArea::Dart => 0u16,
                    DartArea::Port => 1,
                })
                .to_le_bytes(),
            );
            b.extend_from_slice(&word.register.offset().to_le_bytes());
            b.extend_from_slice(&word.value.to_le_bytes());
            b.extend_from_slice(&word.sampled_ns.to_le_bytes());
        }
        if let Some(group) = self.after {
            snapshot::group_write(&mut b, group);
        }
        let crc = snapshot_crc32(&b);
        b.extend_from_slice(&crc.to_le_bytes());
        debug_assert_eq!(b.len(), len);
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self, DartDataError> {
        let bad = || DartDataError::Malformed;
        if b.len() < HEADER + 4 || b.len() > MAX_DART_FRAME || &b[..4] != b"AWDO" {
            return Err(bad());
        }
        let short = |at| u16::from_le_bytes(b[at..at + 2].try_into().unwrap());
        let word = |at| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let long = |at| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        if short(4) != 1
            || short(6) != HEADER as u16
            || word(8) as usize != b.len()
            || word(12) & !15 != 0
            || word(28) != 0
            || word(68) != 0
            || word(b.len() - 4) != snapshot_crc32(&b[..b.len() - 4])
            || short(18) as usize > MAX_DART_READS
            || word(76) > 1
        {
            return Err(bad());
        }
        let flags = word(12);
        let count = short(18) as usize;
        let expected = HEADER
            + usize::from(flags & 1 != 0) * GROUP
            + count * 16
            + usize::from(flags & 2 != 0) * GROUP
            + 4;
        if b.len() != expected || flags & 8 == 0 && b[72..88] != [0; 16] {
            return Err(bad());
        }
        let fault = snapshot::decode_fault(short(16)).map_err(|_| bad())?;
        let mut at = HEADER;
        let before = (flags & 1 != 0).then(|| snapshot::group_read(b, &mut at));
        let mut words = Vec::new();
        words.try_reserve_exact(count).map_err(|_| bad())?;
        for _ in 0..count {
            let area = match short(at) {
                0 => DartArea::Dart,
                1 => DartArea::Port,
                _ => return Err(bad()),
            };
            let register = DartRegister::new(area, short(at + 2)).map_err(|_| bad())?;
            words.push(DartWord {
                register,
                value: word(at + 4),
                sampled_ns: long(at + 8),
            });
            at += 16;
        }
        let after = (flags & 2 != 0).then(|| snapshot::group_read(b, &mut at));
        Ok(Self {
            chip: word(20),
            chip_finished_ns: long(56),
            started_ns: long(32),
            finished_ns: long(40),
            deadline: long(48),
            selector: word(24),
            before,
            after,
            words,
            guards: word(64),
            last_power: (flags & 8 != 0).then(|| DartPower {
                raw: word(72),
                uncertain: word(76) != 0,
                measured_ns: long(80),
            }),
            last_guard_ns: long(88),
            complete: flags & 4 != 0,
            fault,
        })
    }
    pub fn qualified_data(&self) -> Result<DartGeometry, DartDataError> {
        if !self.complete
            || self.fault.is_some()
            || self.chip != 0x10074387
            || self.selector != 0x18000000
            || self.words.len() < 8
        {
            return Err(DartDataError::Incomplete);
        }
        if self.chip_finished_ns > self.started_ns
            || self.started_ns > self.finished_ns
            || self.finished_ns == 0
            || self.finished_ns >= self.deadline
            || self.deadline == u64::MAX
            || self.deadline - self.started_ns > MAX_RUN_NS
        {
            return Err(DartDataError::Time);
        }
        let before = self.before.ok_or(DartDataError::Incomplete)?;
        let after = self.after.ok_or(DartDataError::Incomplete)?;
        if !snapshot::active_group(before)
            || !snapshot::active_group(after)
            || !before.stable_eq(after)
        {
            return Err(DartDataError::Group);
        }
        let params = core::array::from_fn(|i| self.words[i].value);
        let geometry = DartGeometry::decode(params).map_err(|_| DartDataError::Plan)?;
        let mut plan = Vec::new();
        for offset in [0, 4, 8, 12] {
            plan.push(DartRegister::new(DartArea::Dart, offset).unwrap());
        }
        plan.extend(geometry.plan().map_err(|_| DartDataError::Plan)?);
        for offset in [0, 4, 8, 12] {
            plan.push(DartRegister::new(DartArea::Dart, offset).unwrap());
        }
        if plan.len() != self.words.len() || self.guards != 2 * self.words.len() as u32 + 1 {
            return Err(DartDataError::Plan);
        }
        let mut last = self.started_ns;
        for (register, word) in plan.into_iter().zip(&self.words) {
            if register != word.register
                || word.sampled_ns < last
                || word.sampled_ns > self.finished_ns
            {
                return Err(DartDataError::Plan);
            }
            if register.area() == DartArea::Dart
                && matches!(register.offset(), 0x80 | 0x100)
                && word.value & (1 << 31) != 0
            {
                return Err(DartDataError::Incomplete);
            }
            if register.area() == DartArea::Port {
                if register.offset() == 0x124 && word.value != before.msi_config {
                    return Err(DartDataError::Group);
                }
                if (0x828..=0x924).contains(&register.offset())
                    && word.value != before.routes[(register.offset() as usize - 0x828) / 4]
                {
                    return Err(DartDataError::Group);
                }
            }
            last = word.sampled_ns;
        }
        if self.words[self.words.len() - 4..]
            .iter()
            .map(|w| w.value)
            .ne(params)
        {
            return Err(DartDataError::Plan);
        }
        let power = self.last_power.ok_or(DartDataError::Incomplete)?;
        if !power.active()
            || !(last..=self.last_guard_ns).contains(&power.measured_ns)
            || self.last_guard_ns > self.finished_ns
        {
            return Err(DartDataError::Time);
        }
        Ok(geometry)
    }
}
pub fn dart_saved_ack(frame: &[u8]) -> Option<[u8; 16]> {
    if frame.len() < 4 || frame.len() > dross_abi::MSG_BYTES {
        return None;
    }
    let mut ack = [0; 16];
    ack[..8].copy_from_slice(b"AWDOSAVE");
    ack[8..12].copy_from_slice(&(frame.len() as u32).to_le_bytes());
    ack[12..].copy_from_slice(&frame[frame.len() - 4..]);
    Some(ack)
}
