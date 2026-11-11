// SPDX-License-Identifier: GPL-2.0-only
//! Bounded private raw frame and exact-file ACK. Never hardware success proof.
use crate::read::{Capture, GROUPS, MAX_SAMPLES, Register};
use alloc::vec::Vec;
pub const FILE: &str = "audio-transport.snapshot";
pub const DIRECTORY: &str = "/tmp/dross-audio-transport";
pub const READY: &[u8] = b"AATR-ready-v1";
pub const MAX_BYTES: usize = 64 + GROUPS * 8 + MAX_SAMPLES * 32 + 4;
fn push(out: &mut Vec<u8>, v: u64) {
    out.extend(v.to_le_bytes())
}
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}
pub fn encode(c: &Capture) -> Option<Vec<u8>> {
    if c.epoch == 0 || c.samples.len() > MAX_SAMPLES {
        return None;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(MAX_BYTES).ok()?;
    out.extend(b"AATR");
    out.extend(1u16.to_le_bytes());
    out.extend((c.ram_only as u16).to_le_bytes());
    for value in [c.epoch, c.started, c.finished, c.deadline] {
        push(&mut out, value)
    }
    out.extend((c.samples.len() as u32).to_le_bytes());
    out.extend((c.fault.map_or(0, |f| f as u16)).to_le_bytes());
    out.extend((GROUPS as u16).to_le_bytes());
    out.extend(crate::inventory::FDT_PROFILE.to_le_bytes());
    out.extend([0; 12]);
    for g in c.groups {
        out.extend(g.status.to_le_bytes());
        out.extend(g.first.to_le_bytes());
        out.extend(g.count.to_le_bytes());
        out.extend(0u16.to_le_bytes());
    }
    for s in &c.samples {
        out.extend(s.register.page.to_le_bytes());
        out.extend(s.register.offset.to_le_bytes());
        out.push(s.register.width);
        out.extend([0; 3]);
        push(&mut out, s.raw);
        push(&mut out, s.started);
        push(&mut out, s.finished)
    }
    let crc = crc32(&out);
    out.extend(crc.to_le_bytes());
    Some(out)
}
pub fn inspect(bytes: &[u8]) -> Option<(usize, bool, u16)> {
    if !(64 + GROUPS * 8 + 4..=MAX_BYTES).contains(&bytes.len())
        || &bytes[..4] != b"AATR"
        || bytes[4..6] != 1u16.to_le_bytes()
        || bytes[6..8] != [bytes[6] & 1, 0]
        || bytes[48..52] != crate::inventory::FDT_PROFILE.to_le_bytes()
        || bytes[52..64] != [0; 12]
    {
        return None;
    }
    let count = u32::from_le_bytes(bytes[40..44].try_into().ok()?) as usize;
    let fault = u16::from_le_bytes(bytes[44..46].try_into().ok()?);
    if count > MAX_SAMPLES
        || bytes.len() != 64 + GROUPS * 8 + count * 32 + 4
        || bytes[46..48] != (GROUPS as u16).to_le_bytes()
        || u64::from_le_bytes(bytes[8..16].try_into().ok()?) == 0
        || fault > 10
    {
        return None;
    }
    if crc32(&bytes[..bytes.len() - 4])
        != u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().ok()?)
    {
        return None;
    }
    for row in bytes[64..64 + GROUPS * 8].chunks_exact(8) {
        let status = u16::from_le_bytes(row[..2].try_into().ok()?);
        if !([0, 1].contains(&status)
            || ([0x100, 0x200].contains(&(status & 0xff00)) && (1..=10).contains(&(status & 255))))
            || row[6..] != [0; 2]
        {
            return None;
        }
        let first = u16::from_le_bytes(row[2..4].try_into().ok()?) as usize;
        let n = u16::from_le_bytes(row[4..6].try_into().ok()?) as usize;
        if first > count || n > count - first {
            return None;
        }
    }
    for row in bytes[64 + GROUPS * 8..bytes.len() - 4].chunks_exact(32) {
        let r = Register {
            page: u16::from_le_bytes(row[..2].try_into().ok()?),
            offset: u16::from_le_bytes(row[2..4].try_into().ok()?),
            width: row[4],
        };
        if row[5..8] != [0; 3] || !r.allowed() {
            return None;
        }
        let raw = u64::from_le_bytes(row[8..16].try_into().ok()?);
        if r.width == 4 && raw > u32::MAX as u64 {
            return None;
        }
    }
    Some((count, bytes[6] & 1 != 0, fault))
}
pub fn ack(bytes: &[u8]) -> Option<[u8; 16]> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut a = [0; 16];
    a[..4].copy_from_slice(b"AARS");
    a[4..8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    a[8..12].copy_from_slice(&crc32(bytes).to_le_bytes());
    Some(a)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveError {
    Size,
    Write,
    Readback,
    Mismatch,
}
pub trait Sink {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SaveError>;
    fn readback(&mut self) -> Result<Vec<u8>, SaveError>;
}
pub fn save(sink: &mut impl Sink, bytes: &[u8]) -> Result<[u8; 16], SaveError> {
    let expected = ack(bytes).ok_or(SaveError::Size)?;
    sink.write(bytes)?;
    if sink.readback()?.as_slice() != bytes {
        return Err(SaveError::Mismatch);
    }
    Ok(expected)
}
