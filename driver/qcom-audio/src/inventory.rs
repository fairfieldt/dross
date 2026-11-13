// SPDX-License-Identifier: GPL-2.0-only
//! Fixed copied ADSP inventory record. This contains metadata, never a power,
//! quiescence, LPASS epoch or readiness receipt. Shared by kernel and checker.
pub const PAGE_BYTES: usize = 4096;
pub const WIRE_BYTES: usize = 568;
pub const SMEM_BYTES: usize = 0x200000;
pub const MAX_CAPTURED_BYTES: u32 = 16384;
pub const MAX_HEADERS: u32 = 512;
pub const COMMAND_NAMES: [&[u8]; 8] = [b"cx.lvl", b"xo.lvl", b"CE0", b"SN11", b"SN0", b"SH0", b"MC0", b"ACV"];
pub const ITEM_IDS: [u16; 5] = [429, 443, 478, 479, 480];
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Length, Version, Malformed, Range }
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Command {
    pub address: u32,
    pub kind: u16,
    pub auxiliary_len: u16,
    pub auxiliary: [u8; 32],
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Item {
    pub present: bool,
    pub cached: bool,
    pub offset: u32,
    pub bytes: u32,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Snapshot {
    pub partition_offset: u32,
    pub partition_bytes: u32,
    pub cacheline: u32,
    pub host0: u16,
    pub host1: u16,
    pub low: u32,
    pub high: u32,
    pub captured_bytes: u32,
    pub headers: u32,
    pub timestamp_ns: u64,
    pub commands: [Command; 8],
    pub items: [Item; 5],
}
impl Snapshot {
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!((self.host0, self.host1), (0, 2) | (2, 0))
            || self.partition_offset == 0 || self.partition_offset & 7 != 0
            || self.partition_bytes < 32
            || self.partition_offset.checked_add(self.partition_bytes).is_none_or(|end| end > (SMEM_BYTES - 4096) as u32)
            || !self.cacheline.is_power_of_two() || !(8..=4096).contains(&self.cacheline)
            || self.low < 32 || self.low & 7 != 0 || self.high < self.low || self.high > self.partition_bytes
            || self.captured_bytes > MAX_CAPTURED_BYTES || self.headers > MAX_HEADERS
            || self.captured_bytes != 4368 + 16 * self.headers {
            return Err(Error::Range);
        }
        for (index, c) in self.commands.iter().enumerate() {
            let kind = if index < 2 { 3 } else { 5 };
            if c.kind != kind || c.address == 0 || c.address & 3 != 0 || c.address >> 16 & 7 != kind as u32
                || c.auxiliary_len > 32 || c.auxiliary[usize::from(c.auxiliary_len)..].iter().any(|&b| b != 0)
                || self.commands[..index].iter().any(|old| old.address == c.address) {
                return Err(Error::Malformed);
            }
        }
        for item in self.items {
            if !item.present {
                if item.cached || item.offset != 0 || item.bytes != 0 { return Err(Error::Malformed); }
            } else {
                let start = item.offset.checked_sub(self.partition_offset).ok_or(Error::Range)?;
                let end = start.checked_add(item.bytes).ok_or(Error::Range)?;
                if start < 32 || end > self.partition_bytes
                    || (!item.cached && end > self.low) || (item.cached && start < self.high) {
                    return Err(Error::Range);
                }
            }
        }
        Ok(())
    }
    pub fn encode(&self, page: &mut [u8]) -> Result<(), Error> {
        if page.len() != PAGE_BYTES { return Err(Error::Length); }
        self.validate()?;
        page.fill(0);
        page[..8].copy_from_slice(b"ADSPINV1");
        put16(page, 8, 1); put16(page, 10, WIRE_BYTES as u16);
        for (at, value) in [(16, self.partition_offset), (20, self.partition_bytes), (24, self.cacheline),
            (32, self.low), (36, self.high), (40, self.captured_bytes), (44, self.headers)] { put32(page, at, value); }
        put16(page, 28, self.host0); put16(page, 30, self.host1);
        page[48..56].copy_from_slice(&self.timestamp_ns.to_le_bytes());
        for (index, c) in self.commands.iter().enumerate() {
            let at = 64 + index * 48;
            page[at..at + COMMAND_NAMES[index].len()].copy_from_slice(COMMAND_NAMES[index]);
            put16(page, at + 8, c.kind); put16(page, at + 10, c.auxiliary_len);
            put32(page, at + 12, c.address); page[at + 16..at + 48].copy_from_slice(&c.auxiliary);
        }
        for (index, item) in self.items.iter().enumerate() {
            let at = 448 + index * 24;
            put16(page, at, ITEM_IDS[index]);
            put16(page, at + 2, u16::from(item.present) | (u16::from(item.cached) << 1));
            put32(page, at + 4, item.offset); put32(page, at + 8, item.bytes);
        }
        Ok(())
    }
    pub fn decode(page: &[u8]) -> Result<Self, Error> {
        if page.len() != PAGE_BYTES { return Err(Error::Length); }
        if &page[..8] != b"ADSPINV1" || get16(page, 8) != 1 || get16(page, 10) as usize != WIRE_BYTES {
            return Err(Error::Version);
        }
        if page[12..16].iter().chain(&page[56..64]).chain(&page[WIRE_BYTES..]).any(|&b| b != 0) { return Err(Error::Malformed); }
        let mut s = Self { partition_offset: get32(page, 16), partition_bytes: get32(page, 20), cacheline: get32(page, 24),
            host0: get16(page, 28), host1: get16(page, 30), low: get32(page, 32), high: get32(page, 36),
            captured_bytes: get32(page, 40), headers: get32(page, 44), timestamp_ns: u64::from_le_bytes(page[48..56].try_into().unwrap()),
            ..Self::default() };
        for (index, c) in s.commands.iter_mut().enumerate() {
            let at = 64 + index * 48;
            let mut name = [0; 8]; name[..COMMAND_NAMES[index].len()].copy_from_slice(COMMAND_NAMES[index]);
            if page[at..at + 8] != name { return Err(Error::Malformed); }
            *c = Command { kind: get16(page, at + 8), auxiliary_len: get16(page, at + 10), address: get32(page, at + 12),
                auxiliary: page[at + 16..at + 48].try_into().unwrap() };
        }
        for (index, item) in s.items.iter_mut().enumerate() {
            let at = 448 + index * 24; let flags = get16(page, at + 2);
            if get16(page, at) != ITEM_IDS[index] || flags & !3 != 0 || page[at + 12..at + 24].iter().any(|&b| b != 0) { return Err(Error::Malformed); }
            *item = Item { present: flags & 1 != 0, cached: flags & 2 != 0, offset: get32(page, at + 4), bytes: get32(page, at + 8) };
        }
        s.validate()?; Ok(s)
    }
}
fn put16(b: &mut [u8], at: usize, value: u16) { b[at..at + 2].copy_from_slice(&value.to_le_bytes()); }
fn put32(b: &mut [u8], at: usize, value: u32) { b[at..at + 4].copy_from_slice(&value.to_le_bytes()); }
fn get16(b: &[u8], at: usize) -> u16 { u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) }
fn get32(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot() -> Snapshot {
        let mut s = Snapshot { partition_offset: 0x40000, partition_bytes: 0x80000, cacheline: 32,
            host0: 0, host1: 2, low: 32, high: 0x80000, captured_bytes: 4368, ..Snapshot::default() };
        for (i, c) in s.commands.iter_mut().enumerate() {
            c.kind = if i < 2 { 3 } else { 5 }; c.address = (u32::from(c.kind) << 16) | (i as u32 + 1) * 4;
        }
        s
    }
    #[test] fn versioned_zero_padded_record_and_no_partial_encode() {
        let s = snapshot(); let mut page = [0xa5; PAGE_BYTES]; s.encode(&mut page).unwrap();
        assert_eq!(Snapshot::decode(&page), Ok(s)); assert!(page[WIRE_BYTES..].iter().all(|&b| b == 0));
        let mut bad = s; bad.host1 = 1; let before = page;
        assert!(bad.encode(&mut page).is_err()); assert_eq!(page, before);
        page[8] = 2; assert_eq!(Snapshot::decode(&page), Err(Error::Version));
    }
    #[test] fn wrong_kind_alias_auxiliary_or_reserved_bytes_are_refused() {
        let s = snapshot();
        for variant in 0..4 {
            let mut bad = s;
            match variant { 0 => bad.commands[0].address = bad.commands[1].address,
                1 => bad.commands[2].kind = 3, 2 => bad.commands[0].auxiliary_len = 33,
                _ => bad.commands[1].auxiliary[31] = 1 }
            assert!(bad.validate().is_err());
        }
        let mut page = [0; PAGE_BYTES]; s.encode(&mut page).unwrap();
        for at in [12, 56, 64, 448, 450, 460, WIRE_BYTES] {
            let mut changed = page; changed[at] ^= 0x80; assert!(Snapshot::decode(&changed).is_err(), "byte {at}");
        }
    }
    #[test] fn payload_descriptors_and_capture_bounds_do_not_create_readiness() {
        let mut s = snapshot(); s.low = 128; s.headers = 1; s.captured_bytes = 4384;
        s.items[0] = Item { present: true, offset: s.partition_offset + 48, bytes: 32, cached: false };
        assert!(s.validate().is_ok());
        s.items[0].bytes = 129; assert!(s.validate().is_err());
        s.items[0] = Item::default(); s.headers = 513; assert!(s.validate().is_err());
        s.headers = 0; s.captured_bytes = MAX_CAPTURED_BYTES; assert!(s.validate().is_err());
    }
}
