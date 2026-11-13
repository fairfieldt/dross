// SPDX-License-Identifier: GPL-2.0-or-later
//! Serialized DCP timing dimension dictionaries. Definitions: Aurora
//! fc0a0695 drivers/gpu/drm/apple/parser.c, parse_dimension/parse_tag/skip_value.
//! This is a dimension, not a selectable mode or a scanout allocation size.
use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimension {
    pub active: u16,
    pub total: u16,
    pub front_porch: u16,
    pub sync_width: u16,
    /// Firmware's raw fixed point value. No Hz conversion or mode selection.
    pub precise_sync_rate: u32,
}

pub(crate) struct Reader<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) pos: usize,
    pub(crate) budget: usize,
}
impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Bounds)?;
        let out = self.bytes.get(self.pos..end).ok_or(Error::Bounds)?;
        self.pos = end;
        Ok(out)
    }
    pub(crate) fn word(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn tag(&mut self) -> Result<(u32, usize), Error> {
        self.budget = self.budget.checked_sub(1).ok_or(Error::Bounds)?;
        self.pos = self.pos.checked_add(3).ok_or(Error::Bounds)? & !3;
        let tag = self.word()?;
        // The source ignores LAST (bit 31) and uses container counts. Reserved
        // bits 29:30 are invalid; integer size metadata is not a payload length.
        if tag & 0x6000_0000 != 0 {
            return Err(Error::Format);
        }
        Ok(((tag >> 24) & 31, (tag & 0xff_ffff) as usize))
    }
    pub(crate) fn skip(&mut self, depth: usize) -> Result<(), Error> {
        if depth >= 16 {
            return Err(Error::Bounds);
        }
        let (kind, size) = self.tag()?;
        match kind {
            1 | 2 => {
                let count = size
                    .checked_mul(if kind == 1 { 2 } else { 1 })
                    .ok_or(Error::Bounds)?;
                if count > self.budget {
                    return Err(Error::Bounds);
                }
                for _ in 0..count {
                    self.skip(depth + 1)?;
                }
            }
            4 => {
                self.take(8)?;
            }
            9 | 10 => {
                self.take(size)?;
            }
            11 => (),
            _ => return Err(Error::Format),
        }
        Ok(())
    }
}

/// Decode one complete offline serialized dimension (header 0xd3). Unknown
/// fields are skipped with explicit byte, tag and stack bounds. No allocation.
/// Duplicate known keys, invalid geometry and trailing objects are rejected.
pub fn decode(bytes: &[u8]) -> Result<Dimension, Error> {
    if bytes.len() > 65536 {
        return Err(Error::Bounds);
    }
    let mut r = Reader {
        bytes,
        pos: 0,
        budget: 4096,
    };
    if r.word()? != 0xd3 {
        return Err(Error::Format);
    }
    let (kind, pairs) = r.tag()?;
    if kind != 1 {
        return Err(Error::Format);
    }
    if pairs > r.budget / 2 {
        return Err(Error::Bounds);
    }
    let mut values = [None; 5];
    for _ in 0..pairs {
        let (kind, len) = r.tag()?;
        if kind != 9 {
            return Err(Error::Format);
        }
        let key = r.take(len)?;
        let index = match key {
            b"Active" => 0,
            b"Total" => 1,
            b"FrontPorch" => 2,
            b"SyncWidth" => 3,
            b"PreciseSyncRate" => 4,
            _ => {
                r.skip(0)?;
                continue;
            }
        };
        if values[index].is_some() {
            return Err(Error::Duplicate);
        }
        if r.tag()?.0 != 4 {
            return Err(Error::Format);
        }
        let v = i64::from_le_bytes(r.take(8)?.try_into().unwrap());
        let max = if index == 4 {
            u32::MAX as i64
        } else {
            u16::MAX as i64
        };
        if v < 0 || v > max {
            return Err(Error::Bounds);
        }
        values[index] = Some(v as u32);
    }
    // Final alignment padding is allowed, but a second object is not.
    if r.pos != bytes.len() && (r.pos + 3) & !3 != bytes.len() {
        return Err(Error::Format);
    }
    let [a, t, f, s, rate] = values.map(|v| v.ok_or(Error::Missing));
    let (a, t, f, s, rate) = (a?, t?, f?, s?, rate?);
    if a == 0 || t < a || f + s > t - a {
        return Err(Error::Bounds);
    }
    Ok(Dimension {
        active: a as u16,
        total: t as u16,
        front_porch: f as u16,
        sync_width: s as u16,
        precise_sync_rate: rate,
    })
}
