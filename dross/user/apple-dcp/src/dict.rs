// SPDX-License-Identifier: GPL-2.0-or-later
//! The serialized dictionaries the DCP sends through IOMFB prop_start/chunk/end:
//! enough to read the panel's timing modes. Reference: Asahi Linux 6ba0637d
//! drivers/gpu/drm/apple/parser.c, copyright Alyssa Rosenzweig.
use crate::Error;

const HEADER: u32 = 0xd3;
const DICTIONARY: u32 = 1;
const ARRAY: u32 = 2;
const INT64: u32 = 4;
const STRING: u32 = 9;
const BLOB: u32 = 10;
const BOOL: u32 = 11;
/// Nesting the DCP's dictionaries never approach; bounds the recursion.
const NESTING: usize = 16;

struct Cursor<'a> {
    blob: &'a [u8],
    pos: usize,
}
impl<'a> Cursor<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Bounds)?;
        let out = self.blob.get(self.pos..end).ok_or(Error::Bounds)?;
        self.pos = end;
        Ok(out)
    }
    /// (type, size).
    fn tag(&mut self) -> Result<(u32, u32), Error> {
        self.pos = self.pos.next_multiple_of(4);
        let word = u32::from_le_bytes(self.bytes(4)?.try_into().unwrap());
        if word >> 29 & 3 != 0 {
            return Err(Error::Format);
        }
        Ok((word >> 24 & 31, word & 0xff_ffff))
    }
    fn of(&mut self, kind: u32) -> Result<u32, Error> {
        let (t, size) = self.tag()?;
        if t != kind {
            return Err(Error::Format);
        }
        Ok(size)
    }
    fn skip(&mut self, depth: usize) -> Result<(), Error> {
        if depth > NESTING {
            return Err(Error::Bounds);
        }
        let (t, size) = self.tag()?;
        match t {
            DICTIONARY => (0..size * 2).try_for_each(|_| self.skip(depth + 1)),
            ARRAY => (0..size).try_for_each(|_| self.skip(depth + 1)),
            INT64 => self.bytes(8).map(|_| ()),
            STRING | BLOB => self.bytes(size as usize).map(|_| ()),
            BOOL => Ok(()),
            _ => Err(Error::Format),
        }
    }
    fn string(&mut self) -> Result<&'a [u8], Error> {
        let n = self.of(STRING)?;
        self.bytes(n as usize)
    }
    fn int(&mut self) -> Result<i64, Error> {
        self.of(INT64)?;
        Ok(i64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn bool(&mut self) -> Result<bool, Error> {
        Ok(self.of(BOOL)? != 0)
    }
    /// Visit each key of a dictionary; `value` must consume its value.
    fn dict(
        &mut self,
        mut value: impl FnMut(&mut Self, &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let n = self.of(DICTIONARY)?;
        for _ in 0..n {
            let key = self.string()?;
            value(self, key)?;
        }
        Ok(())
    }
}

/// One timing mode and the colour mode to use with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mode {
    pub id: u32,
    pub color: u32,
    pub width: u32,
    pub height: u32,
    /// 16.16 fixed point.
    pub refresh: u32,
    /// Higher is better; the preferred mode has bit 32 set, as in Asahi.
    pub score: i64,
}

#[derive(Default, Clone, Copy)]
struct Color {
    score: i64,
    id: i64,
}

fn dimension(c: &mut Cursor<'_>) -> Result<(i64, i64), Error> {
    let (mut active, mut rate) = (0, 0);
    c.dict(|c, key| {
        match key {
            b"Active" => active = c.int()?,
            b"PreciseSyncRate" => rate = c.int()?,
            _ => c.skip(1)?,
        }
        Ok(())
    })?;
    Ok((active, rate))
}

/// The best colour mode, preferring SDR RGB at 10 bits or fewer, then SDR
/// 4:4:4, then any SDR, then anything, each by score (Asahi's order).
fn color_modes(c: &mut Cursor<'_>) -> Result<Option<u32>, Error> {
    let mut best = [Color { score: -1, id: -1 }; 4];
    let n = c.of(ARRAY)?;
    for _ in 0..n {
        let (mut virt, mut score, mut id, mut eotf, mut encoding, mut depth) =
            (true, -1, -1, -1, -1, 0);
        c.dict(|c, key| {
            match key {
                b"IsVirtual" => virt = c.bool()?,
                b"Score" => score = c.int()?,
                b"ID" => id = c.int()?,
                b"EOTF" => eotf = c.int()?,
                b"PixelEncoding" => encoding = c.int()?,
                b"Depth" => depth = c.int()?,
                _ => c.skip(1)?,
            }
            Ok(())
        })?;
        if virt || score < 0 || id < 0 || !(8..=12).contains(&depth) {
            continue;
        }
        let mut offer = |slot: usize| {
            if best[slot].score < score {
                best[slot] = Color { score, id };
            }
        };
        if eotf == 0 {
            if encoding == 0 && depth <= 10 {
                offer(0);
            } else if encoding == 2 && depth <= 10 {
                offer(1);
            }
            offer(2);
        }
        offer(3);
    }
    Ok(best
        .iter()
        .find(|m| m.score >= 0)
        .and_then(|m| u32::try_from(m.id).ok()))
}

fn mode(c: &mut Cursor<'_>) -> Result<Option<Mode>, Error> {
    let (mut h, mut v) = ((0, 0), (0, 0));
    let (mut id, mut color, mut virt, mut preferred, mut score) = (-1i64, None, false, false, 0i64);
    c.dict(|c, key| {
        if virt {
            return c.skip(1);
        }
        match key {
            b"HorizontalAttributes" => h = dimension(c)?,
            b"VerticalAttributes" => v = dimension(c)?,
            b"ColorModes" => color = color_modes(c)?,
            b"ID" => id = c.int()?,
            b"IsVirtual" => virt = c.bool()?,
            b"IsPreferred" => preferred = c.bool()?,
            b"Score" => score = c.int()?,
            _ => c.skip(1)?,
        }
        Ok(())
    })?;
    let (Some(color), false, Ok(id)) = (color, virt, u32::try_from(id)) else {
        return Ok(None);
    };
    if preferred {
        score |= 1 << 32;
    }
    Ok(Some(Mode {
        id,
        color,
        width: u32::try_from(h.0).map_err(|_| Error::Format)?,
        height: u32::try_from(v.0).map_err(|_| Error::Format)?,
        refresh: u32::try_from(v.1).map_err(|_| Error::Format)?,
        score,
    }))
}

/// The usable modes in a "TimingElements" dictionary, in order, into `out`;
/// returns how many. Virtual modes and modes without a colour mode are left out.
pub fn timing_modes(blob: &[u8], out: &mut [Mode]) -> Result<usize, Error> {
    let mut c = Cursor { blob, pos: 0 };
    if u32::from_le_bytes(c.bytes(4)?.try_into().unwrap()) != HEADER {
        return Err(Error::Format);
    }
    let n = c.of(ARRAY)?;
    let mut count = 0;
    for _ in 0..n {
        // Like Asahi, one bad mode is skipped, not fatal; a malformed stream is.
        let start = c.pos;
        match mode(&mut c) {
            Ok(Some(m)) if count < out.len() => {
                out[count] = m;
                count += 1;
            }
            Ok(_) => {}
            Err(_) => {
                c.pos = start;
                c.skip(0)?;
            }
        }
    }
    Ok(count)
}
/// The highest-scoring mode.
pub fn best(modes: &[Mode]) -> Option<&Mode> {
    modes
        .iter()
        .reduce(|a, b| if b.score > a.score { b } else { a })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    /// A tiny encoder for test dictionaries.
    pub struct W(pub Vec<u8>);
    impl W {
        pub fn new() -> Self {
            W(HEADER.to_le_bytes().to_vec())
        }
        fn tag(&mut self, t: u32, size: u32) -> &mut Self {
            while self.0.len() % 4 != 0 {
                self.0.push(0);
            }
            self.0.extend_from_slice(&(t << 24 | size).to_le_bytes());
            self
        }
        pub fn dict(&mut self, n: u32) -> &mut Self {
            self.tag(DICTIONARY, n)
        }
        pub fn array(&mut self, n: u32) -> &mut Self {
            self.tag(ARRAY, n)
        }
        pub fn s(&mut self, s: &str) -> &mut Self {
            self.tag(STRING, s.len() as u32);
            self.0.extend_from_slice(s.as_bytes());
            self
        }
        pub fn i(&mut self, v: i64) -> &mut Self {
            self.tag(INT64, 0);
            self.0.extend_from_slice(&v.to_le_bytes());
            self
        }
        pub fn b(&mut self, v: bool) -> &mut Self {
            self.tag(BOOL, v as u32)
        }
        pub fn kv(&mut self, k: &str, v: i64) -> &mut Self {
            self.s(k).i(v)
        }
    }
    fn color(w: &mut W, id: i64, score: i64, encoding: i64, depth: i64) {
        w.dict(6)
            .kv("ID", id)
            .kv("Score", score)
            .kv("EOTF", 0)
            .kv("PixelEncoding", encoding);
        w.kv("Depth", depth).s("IsVirtual").b(false);
    }
    fn timing(w: &mut W, id: i64, width: i64, height: i64, preferred: bool, virt: bool) {
        w.dict(6).kv("ID", id);
        w.s("HorizontalAttributes")
            .dict(2)
            .kv("Active", width)
            .kv("Total", width + 100);
        w.s("VerticalAttributes")
            .dict(2)
            .kv("Active", height)
            .kv("PreciseSyncRate", 60 << 16);
        w.s("ColorModes").array(2);
        color(w, 7, 10, 2, 8);
        color(w, 9, 5, 0, 10);
        w.s("IsPreferred").b(preferred).s("IsVirtual").b(virt);
    }

    #[test]
    fn reads_modes_and_prefers_rgb_sdr() {
        let mut w = W::new();
        w.array(3);
        timing(&mut w, 1, 2560, 1664, true, false);
        timing(&mut w, 2, 1280, 832, false, false);
        timing(&mut w, 3, 9999, 9999, false, true);
        let mut modes = [Mode::default(); 4];
        let n = timing_modes(&w.0, &mut modes).unwrap();
        assert_eq!(n, 2, "the virtual mode is left out");
        assert_eq!(
            modes[0],
            Mode {
                id: 1,
                color: 9,
                width: 2560,
                height: 1664,
                refresh: 60 << 16,
                score: 1 << 32
            }
        );
        assert_eq!(
            modes[1].color, 9,
            "RGB at 10 bits beats a higher-scored 4:4:4"
        );
        assert_eq!(best(&modes[..n]).unwrap().id, 1);
    }

    #[test]
    fn malformed_streams_fail_closed() {
        let mut w = W::new();
        w.array(1);
        timing(&mut w, 1, 2560, 1664, true, false);
        let full = w.0.clone();
        let mut modes = [Mode::default(); 2];
        for cut in 0..full.len() {
            let _ = timing_modes(&full[..cut], &mut modes);
        }
        assert_eq!(
            timing_modes(&[0xd4, 0, 0, 0], &mut modes),
            Err(Error::Format)
        );
        // Padding bits set in a tag.
        let mut bad = full.clone();
        bad[7] |= 0x20;
        assert!(timing_modes(&bad, &mut modes).is_err());
        // Deep nesting is bounded.
        let mut deep = W::new();
        deep.array(1);
        for _ in 0..64 {
            deep.array(1);
        }
        assert!(timing_modes(&deep.0, &mut modes).is_err());
    }
}
