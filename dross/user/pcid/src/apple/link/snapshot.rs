// SPDX-License-Identifier: GPL-2.0-or-later
//! Private bounded capture data, never a Wi-Fi service or hardware capability.
//! Decoding a file proves data consistency only, not native hardware provenance.
use super::*;
use alloc::vec::Vec;

const HEADER: usize = 96;
const GROUP: usize = (3 * 16 + 1 + RID2SID_ENTRIES) * 4;
pub const MAX_SNAPSHOT_BYTES: usize = HEADER + 2 * GROUP + EROM_MAX_WORDS * 4 + OTP_WORDS * 2 + 4;
pub const SNAPSHOT_READY: &[u8] = b"AWOT-ready-v1";
pub const SNAPSHOT_FILE: &str = "wifi-otp.snapshot";
pub fn snapshot_saved_ack(frame: &[u8]) -> Option<[u8; 16]> {
    if frame.len() < 4 || frame.len() > dross_abi::MSG_BYTES {
        return None;
    }
    let mut reply = [0; 16];
    reply[..8].copy_from_slice(b"AWOTSAVE");
    reply[8..12].copy_from_slice(&(frame.len() as u32).to_le_bytes());
    reply[12..].copy_from_slice(&frame[frame.len() - 4..]);
    Some(reply)
}

#[derive(Clone, Debug)]
pub struct Capture {
    pub chip: u32,
    pub chip_after: u32,
    pub erom_pointer: u32,
    pub erom_pointer_after: u32,
    pub gci_base: u32,
    pub erom: Vec<u32>,
    pub otp: Vec<u16>,
    pub component_count: usize,
    pub before: Option<BarSnapshot>,
    pub after: Option<BarSnapshot>,
    pub topology_complete: bool,
    pub otp_complete: bool,
    pub hardware_complete: bool,
    pub fault: Option<Fault>,
    pub erom_error: Option<EromError>,
    pub chip_finished_ns: u64,
    pub started_ns: u64,
    pub finished_ns: u64,
    pub deadline: u64,
    pub selector_before: u32,
    pub selector_after: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    Malformed,
    Incomplete,
    Time,
    Group,
    Topology(EromError),
}

pub fn snapshot_crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320u32.wrapping_mul(crc & 1));
        }
    }
    !crc
}
pub(super) fn fault_code(fault: Option<Fault>) -> u16 {
    match fault {
        None => 0,
        Some(Fault::Deadline) => 1,
        Some(Fault::Clock) => 2,
        Some(Fault::Readback) => 3,
        Some(Fault::Transport) => 4,
        Some(Fault::Hardware) => 5,
        Some(Fault::Unsupported) => 6,
        Some(Fault::LiveLink) => 7,
        Some(Fault::LiveRoute) => 8,
        Some(Fault::GpioBank) => 9,
        Some(Fault::Reset) => 10,
        Some(Fault::Radio) => 11,
        Some(Fault::Bridge) => 12,
        Some(Fault::Bar) => 13,
        Some(Fault::Config) => 14,
        Some(Fault::Chip) => 15,
        Some(Fault::Reused) => 16,
        Some(Fault::Topology) => 17,
        Some(Fault::Otp) => 18,
        Some(Fault::Snapshot) => 19,
    }
}
pub(super) fn decode_fault(value: u16) -> Result<Option<Fault>, SnapshotError> {
    Ok(match value {
        0 => None,
        1 => Some(Fault::Deadline),
        2 => Some(Fault::Clock),
        3 => Some(Fault::Readback),
        4 => Some(Fault::Transport),
        5 => Some(Fault::Hardware),
        6 => Some(Fault::Unsupported),
        7 => Some(Fault::LiveLink),
        8 => Some(Fault::LiveRoute),
        9 => Some(Fault::GpioBank),
        10 => Some(Fault::Reset),
        11 => Some(Fault::Radio),
        12 => Some(Fault::Bridge),
        13 => Some(Fault::Bar),
        14 => Some(Fault::Config),
        15 => Some(Fault::Chip),
        16 => Some(Fault::Reused),
        17 => Some(Fault::Topology),
        18 => Some(Fault::Otp),
        19 => Some(Fault::Snapshot),
        _ => return Err(SnapshotError::Malformed),
    })
}
fn erom_code(kind: EromErrorKind) -> u16 {
    match kind {
        EromErrorKind::Io => 1,
        EromErrorKind::Limit => 2,
        EromErrorKind::Truncated => 3,
        EromErrorKind::Descriptor => 4,
        EromErrorKind::Overflow => 5,
        EromErrorKind::Missing => 6,
        EromErrorKind::Ambiguous => 7,
        EromErrorKind::Aperture => 8,
    }
}
fn decode_erom(value: u16) -> Result<EromErrorKind, SnapshotError> {
    Ok(match value {
        1 => EromErrorKind::Io,
        2 => EromErrorKind::Limit,
        3 => EromErrorKind::Truncated,
        4 => EromErrorKind::Descriptor,
        5 => EromErrorKind::Overflow,
        6 => EromErrorKind::Missing,
        7 => EromErrorKind::Ambiguous,
        8 => EromErrorKind::Aperture,
        _ => return Err(SnapshotError::Malformed),
    })
}
pub(super) fn group_write(bytes: &mut Vec<u8>, snapshot: BarSnapshot) {
    for header in [snapshot.root, snapshot.wifi, snapshot.bluetooth] {
        for word in header.words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&snapshot.msi_config.to_le_bytes());
    for word in snapshot.routes {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
}
pub(super) fn group_read(bytes: &[u8], at: &mut usize) -> BarSnapshot {
    let mut next = || {
        let value = u32::from_le_bytes(bytes[*at..*at + 4].try_into().unwrap());
        *at += 4;
        value
    };
    let mut headers = [crate::apple::Header { words: [0; 16] }; 3];
    for header in &mut headers {
        for word in &mut header.words {
            *word = next();
        }
    }
    let msi_config = next();
    let mut routes = [0; RID2SID_ENTRIES];
    for word in &mut routes {
        *word = next();
    }
    BarSnapshot {
        root: headers[0],
        wifi: headers[1],
        bluetooth: headers[2],
        msi_config,
        routes,
    }
}
pub(super) fn active_group(snapshot: BarSnapshot) -> bool {
    snapshot.root.words[0] == 0x100c106b
        && snapshot.root.class() == 0x060400
        && snapshot.root.header_type() == 1
        && snapshot.root.words[6] & 0xffffff == ROOT_BUS_NUMBERS
        && snapshot.root.words[8..12] == [0xc100c000, 0x0001fff1, 0, 0]
        && snapshot.wifi.words[0] == 0x443314e4
        && snapshot.wifi.class() == 0x028000
        && snapshot.wifi.raw_bars() == [0xc1000004, 0, 0xc0000004, 0, 0, 0]
        && snapshot.bluetooth.words[0] == 0x5f7114e4
        && snapshot.bluetooth.class() == 0x028000
        && [
            snapshot.root.command(),
            snapshot.wifi.command(),
            snapshot.bluetooth.command(),
        ] == [2, 2, 0]
        && snapshot.msi_config != u32::MAX
        && snapshot.msi_config & 1 == 0
        && snapshot.routes.iter().all(|r| r & (1 << 31) == 0)
}
impl Capture {
    pub(super) fn new(chip: u32, chip_finished_ns: u64, deadline: u64) -> Self {
        Self {
            chip,
            chip_after: 0,
            erom_pointer: 0,
            erom_pointer_after: 0,
            gci_base: 0,
            erom: Vec::new(),
            otp: Vec::new(),
            component_count: 0,
            before: None,
            after: None,
            topology_complete: false,
            otp_complete: false,
            hardware_complete: false,
            fault: None,
            erom_error: None,
            chip_finished_ns,
            started_ns: 0,
            finished_ns: 0,
            deadline,
            selector_before: 0,
            selector_after: 0,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>, SnapshotError> {
        if self.erom.len() > EROM_MAX_WORDS
            || self.otp.len() > OTP_WORDS
            || self.component_count > EROM_MAX_COMPONENTS
            || self.erom_error.is_some_and(|e| e.index > EROM_MAX_WORDS)
        {
            return Err(SnapshotError::Malformed);
        }
        let flags = u32::from(self.before.is_some())
            | u32::from(self.topology_complete) << 1
            | u32::from(self.otp_complete) << 2
            | u32::from(self.after.is_some()) << 3
            | u32::from(self.hardware_complete) << 4;
        let len = HEADER
            + usize::from(self.before.is_some()) * GROUP
            + self.erom.len() * 4
            + self.otp.len() * 2
            + usize::from(self.after.is_some()) * GROUP
            + 4;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| SnapshotError::Malformed)?;
        bytes.resize(HEADER, 0);
        bytes[..4].copy_from_slice(b"AWOT");
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[6..8].copy_from_slice(&(HEADER as u16).to_le_bytes());
        for (at, value) in [
            (8, len as u32),
            (12, flags),
            (20, self.chip),
            (24, self.erom_pointer),
            (28, self.gci_base),
            (72, self.selector_before),
            (76, self.selector_after),
            (80, self.chip_after),
            (84, self.erom_pointer_after),
        ] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [
            (16, fault_code(self.fault)),
            (18, self.erom_error.map_or(0, |e| erom_code(e.kind))),
            (32, self.erom.len() as u16),
            (34, self.otp.len() as u16),
            (36, self.component_count as u16),
            (38, self.erom_error.map_or(0, |e| e.index as u16 + 1)),
        ] {
            bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [
            (40, self.chip_finished_ns),
            (48, self.started_ns),
            (56, self.finished_ns),
            (64, self.deadline),
        ] {
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        if let Some(snapshot) = self.before {
            group_write(&mut bytes, snapshot)
        }
        for word in &self.erom {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        for word in &self.otp {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        if let Some(snapshot) = self.after {
            group_write(&mut bytes, snapshot)
        }
        let crc = snapshot_crc32(&bytes);
        bytes.extend_from_slice(&crc.to_le_bytes());
        debug_assert_eq!(bytes.len(), len);
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, SnapshotError> {
        if bytes.len() < HEADER + 4 || bytes.len() > MAX_SNAPSHOT_BYTES || bytes[..4] != *b"AWOT" {
            return Err(SnapshotError::Malformed);
        }
        let short = |at| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let long = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        if short(4) != 1
            || short(6) != HEADER as u16
            || word(8) as usize != bytes.len()
            || word(12) & !31 != 0
            || bytes[88..96] != [0; 8]
            || word(bytes.len() - 4) != snapshot_crc32(&bytes[..bytes.len() - 4])
        {
            return Err(SnapshotError::Malformed);
        }
        let flags = word(12);
        let erom_words = short(32) as usize;
        let otp_words = short(34) as usize;
        let components = short(36) as usize;
        if erom_words > EROM_MAX_WORDS
            || otp_words > OTP_WORDS
            || components > EROM_MAX_COMPONENTS
            || short(38) as usize > EROM_MAX_WORDS + 1
        {
            return Err(SnapshotError::Malformed);
        }
        let expected = HEADER
            + usize::from(flags & 1 != 0) * GROUP
            + erom_words * 4
            + otp_words * 2
            + usize::from(flags & 8 != 0) * GROUP
            + 4;
        if expected != bytes.len() {
            return Err(SnapshotError::Malformed);
        }
        let erom_error = match (short(18), short(38)) {
            (0, 0) => None,
            (kind, index) if kind != 0 && index != 0 => Some(EromError {
                kind: decode_erom(kind)?,
                index: index as usize - 1,
            }),
            _ => return Err(SnapshotError::Malformed),
        };
        let mut at = HEADER;
        let before = if flags & 1 != 0 {
            Some(group_read(bytes, &mut at))
        } else {
            None
        };
        let mut erom = Vec::new();
        erom.try_reserve_exact(erom_words)
            .map_err(|_| SnapshotError::Malformed)?;
        for _ in 0..erom_words {
            erom.push(word(at));
            at += 4;
        }
        let mut otp = Vec::new();
        otp.try_reserve_exact(otp_words)
            .map_err(|_| SnapshotError::Malformed)?;
        for _ in 0..otp_words {
            otp.push(short(at));
            at += 2;
        }
        let after = if flags & 8 != 0 {
            Some(group_read(bytes, &mut at))
        } else {
            None
        };
        debug_assert_eq!(at + 4, bytes.len());
        Ok(Self {
            chip: word(20),
            chip_after: word(80),
            erom_pointer: word(24),
            erom_pointer_after: word(84),
            gci_base: word(28),
            erom,
            otp,
            component_count: components,
            before,
            after,
            topology_complete: flags & 2 != 0,
            otp_complete: flags & 4 != 0,
            hardware_complete: flags & 16 != 0,
            fault: decode_fault(short(16))?,
            erom_error,
            chip_finished_ns: long(40),
            started_ns: long(48),
            finished_ns: long(56),
            deadline: long(64),
            selector_before: word(72),
            selector_after: word(76),
        })
    }
    /// This validates captured data only. The receiver must separately bind
    /// its private live endpoint to the frozen native owner/epoch receipt.
    pub fn qualified_data(&self) -> Result<(EromTopology, EromOtpRegion), SnapshotError> {
        if !self.hardware_complete
            || !self.topology_complete
            || !self.otp_complete
            || self.fault.is_some()
            || self.erom_error.is_some()
            || self.otp.len() != OTP_WORDS
            || self.chip != 0x10074387
            || self.chip_after != self.chip
            || self.erom_pointer == 0
            || self.erom_pointer & 0xfff != 0
            || self.erom_pointer_after != self.erom_pointer
            || self.selector_before != 0x18000000
            || self.selector_after != self.selector_before
        {
            return Err(SnapshotError::Incomplete);
        }
        if self.chip_finished_ns > self.started_ns
            || self.finished_ns < self.started_ns
            || self.finished_ns >= self.deadline
            || self.finished_ns == 0
            || self.deadline == u64::MAX
            || self.deadline - self.started_ns > MAX_RUN_NS
        {
            return Err(SnapshotError::Time);
        }
        let before = self.before.ok_or(SnapshotError::Incomplete)?;
        let after = self.after.ok_or(SnapshotError::Incomplete)?;
        if !active_group(before) || !active_group(after) || !before.stable_eq(after) {
            return Err(SnapshotError::Group);
        }
        let topology = parse_erom(&self.erom).map_err(SnapshotError::Topology)?;
        if topology.components.len() != self.component_count {
            return Err(SnapshotError::Malformed);
        }
        let region = topology.otp_region().map_err(SnapshotError::Topology)?;
        if region.gci_base != self.gci_base {
            return Err(SnapshotError::Malformed);
        }
        Ok((topology, region))
    }
    pub fn otp_bytes(&self) -> Vec<u8> {
        self.otp
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect()
    }
}
