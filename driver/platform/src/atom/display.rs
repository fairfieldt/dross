//! Legacy ATOM object-table connector wiring. Offsets are relative to Object_Header.
use super::{Image, Result, invalid, word};
use alloc::{format, vec::Vec};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connector {
    pub object: u16,
    pub device: u16,
    pub encoder: u16,
    pub i2c: Option<u8>,
    pub hpd: Option<(u8, u8)>,
}
impl Connector {
    pub fn hdmi(&self) -> bool {
        matches!(self.object & 255, 12 | 13)
    }
}

/// Inspect direct GPU -> internal encoder -> connector paths. Router/external
/// encoder paths need their own setup and are deliberately rejected here.
pub fn connectors(image: &Image<'_>) -> Result<Vec<Connector>> {
    let table = image.data(22)?.ok_or_else(|| invalid("ATOM Object_Header missing"))?;
    if table.format != 1 || !(1..=3).contains(&table.revision) {
        return Err(super::Error::Unsupported(format!("ATOM objects {}.{}", table.format, table.revision)));
    }
    let b = table.bytes;
    let objects = word(b, 6)? as usize;
    let paths = word(b, 14)? as usize;
    let count = *b.get(objects).ok_or_else(|| invalid("ATOM connector table"))? as usize;
    let npaths = *b.get(paths).ok_or_else(|| invalid("ATOM display paths"))? as usize;
    if objects < 16 || paths < 16 {
        return Err(invalid("ATOM object subtable overlaps header"));
    }
    b.get(objects..objects + 4 + count * 8).ok_or_else(|| invalid("ATOM connector table bounds"))?;
    b.get(paths..paths + 4).ok_or_else(|| invalid("ATOM path table bounds"))?;
    if count > 32 || npaths > 32 {
        return Err(invalid("ATOM connector/path count"));
    }
    let mut at = paths + 4;
    let mut out = Vec::new();
    for _ in 0..npaths {
        let size = word(b, at + 2)? as usize;
        let path = b
            .get(at..at.checked_add(size).ok_or_else(|| invalid("ATOM path size"))?)
            .filter(|_| size >= 10 && size % 2 == 0)
            .ok_or_else(|| invalid("ATOM path bounds"))?;
        at += size;
        let device = word(path, 0)?;
        let object = word(path, 4)?;
        if object & 0x7000 != 0x3000 || word(path, 6)? & 0x7000 != 0x1000 {
            return Err(invalid("ATOM connector/GPU object type"));
        }
        if size != 10 || word(path, 8)? & 0x7000 != 0x2000 {
            return Err(super::Error::Unsupported("ATOM external/routed display path".into()));
        }
        let mut records = None;
        for i in 0..count {
            let entry = objects + 4 + 8 * i;
            // Validate the complete object entry, including unused reserved word.
            b.get(entry..entry + 8).ok_or_else(|| invalid("ATOM connector entry"))?;
            if word(b, entry)? == object {
                if records.is_some() {
                    return Err(invalid("duplicate ATOM connector object"));
                }
                records = Some(word(b, entry + 4)? as usize);
            }
        }
        let mut rec = records.ok_or_else(|| invalid("ATOM path connector missing"))?;
        let mut i2c = None;
        let mut hpd = None;
        if rec != 0 {
            loop {
                let kind = *b.get(rec).ok_or_else(|| invalid("ATOM record bounds"))?;
                if kind == 0xff || kind == 0 {
                    break;
                }
                let len = *b.get(rec + 1).ok_or_else(|| invalid("ATOM record header"))? as usize;
                let record = b
                    .get(rec..rec.checked_add(len).ok_or_else(|| invalid("ATOM record size"))?)
                    .filter(|_| len >= 2)
                    .ok_or_else(|| invalid("ATOM record length"))?;
                match kind {
                    1 => {
                        if len != 4 || i2c.is_some() {
                            return Err(invalid("ATOM I2C record"));
                        }
                        // Nonzero address describes a chip, not display DDC.
                        if record[3] == 0 {
                            i2c = Some(record[2]);
                        }
                    }
                    2 => {
                        if len != 4 || hpd.is_some() {
                            return Err(invalid("ATOM HPD record"));
                        }
                        hpd = Some((record[2], record[3]));
                    }
                    _ => (),
                }
                rec += len;
            }
        }
        out.push(Connector { object, device, encoder: word(path, 8)?, i2c, hpd });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn fixture() -> Vec<u8> {
        let mut b = super::super::tests::fixture();
        put(&mut b, 0x190, 0x300); // master data index 22
        put(&mut b, 0x300, 64);
        b[0x302] = 1;
        b[0x303] = 3;
        put(&mut b, 0x306, 18);
        put(&mut b, 0x30e, 30);
        b[0x312] = 1;
        put(&mut b, 0x316, 0x310c);
        put(&mut b, 0x31a, 44);
        b[0x31e] = 1;
        put(&mut b, 0x322, 8);
        put(&mut b, 0x324, 10);
        put(&mut b, 0x326, 0x310c);
        put(&mut b, 0x328, 0x1100);
        put(&mut b, 0x32a, 0x2220);
        b[0x32c..0x335].copy_from_slice(&[1, 4, 0x91, 0, 2, 4, 2, 0, 0xff]);
        super::super::tests::sum(&mut b);
        b
    }
    #[test]
    fn associates_path_records_and_rejects_bad_offsets_and_lengths() {
        let b = fixture();
        let image = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        assert_eq!(
            connectors(&image).unwrap(),
            [Connector { object: 0x310c, device: 8, encoder: 0x2220, i2c: Some(0x91), hpd: Some((2, 0)) }]
        );
        for (at, v) in [(0x306, 63), (0x30e, 63), (0x324, 9), (0x31a, 64), (0x32d, 0)] {
            let mut bad = b.clone();
            put(&mut bad, at, v);
            super::super::tests::sum(&mut bad);
            assert!(connectors(&Image::parse(&bad, 0x1002, 0x68f9).unwrap()).is_err(), "{at:x}");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub clock_10khz: u16,
    pub width: u16,
    pub hblank: u16,
    pub height: u16,
    pub vblank: u16,
    pub hfront: u16,
    pub hsync: u16,
    pub vfront: u16,
    pub vsync: u16,
    pub negative_hsync: bool,
    pub negative_vsync: bool,
}
impl Timing {
    /// 1024x768 at 60 Hz (VESA DMT), for when no EDID says otherwise. It's also
    /// what Linux's DRM assumes for a connector it can't read.
    pub fn fallback() -> Self {
        Self {
            clock_10khz: 6500,
            width: 1024,
            hblank: 320,
            height: 768,
            vblank: 38,
            hfront: 24,
            hsync: 136,
            vfront: 3,
            vsync: 6,
            negative_hsync: true,
            negative_vsync: true,
        }
    }
    /// First detailed timing in an EDID 1.x base block. Reject interlaced,
    /// composite-sync and bordered timings until those paths are implemented.
    pub fn preferred(edid: &[u8]) -> Result<Self> {
        if edid.len() < 128
            || edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
            || edid[..128].iter().fold(0u8, |s, &v| s.wrapping_add(v)) != 0
            || edid[18] != 1
            || !(3..=4).contains(&edid[19])
        {
            return Err(invalid("EDID base block"));
        }
        let d = &edid[54..72];
        if d[17] & 0x98 != 0x18 || d[15] != 0 || d[16] != 0 {
            return Err(super::Error::Unsupported("EDID interlaced/composite/bordered timing".into()));
        }
        let mode = Self {
            clock_10khz: word(d, 0)?,
            width: d[2] as u16 | ((d[4] as u16 & 0xf0) << 4),
            hblank: d[3] as u16 | ((d[4] as u16 & 15) << 8),
            height: d[5] as u16 | ((d[7] as u16 & 0xf0) << 4),
            vblank: d[6] as u16 | ((d[7] as u16 & 15) << 8),
            hfront: d[8] as u16 | ((d[11] as u16 & 0xc0) << 2),
            hsync: d[9] as u16 | ((d[11] as u16 & 0x30) << 4),
            vfront: (d[10] >> 4) as u16 | ((d[11] as u16 & 12) << 2),
            vsync: (d[10] & 15) as u16 | ((d[11] as u16 & 3) << 4),
            negative_hsync: d[17] & 2 == 0,
            negative_vsync: d[17] & 4 == 0,
        };
        if mode.clock_10khz == 0
            || mode.width == 0
            || mode.height == 0
            || mode.hfront == 0
            || mode.hsync == 0
            || mode.vfront == 0
            || mode.vsync == 0
            || mode.hfront + mode.hsync > mode.hblank
            || mode.vfront + mode.vsync > mode.vblank
        {
            return Err(invalid("EDID detailed timing bounds"));
        }
        Ok(mode)
    }
    pub fn dtd_parameters(self) -> [u32; 16] {
        let mut p = [0; 16];
        for (i, v) in [
            self.width,
            self.hblank,
            self.height,
            self.vblank,
            self.hfront,
            self.hsync,
            self.vfront,
            self.vsync,
            (if self.negative_hsync { 2 } else { 0 }) | (if self.negative_vsync { 4 } else { 0 }),
        ]
        .into_iter()
        .enumerate()
        {
            p[i / 2] |= (v as u32) << ((i % 2) * 16);
        }
        p // CRTC0, zero borders and padding
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dividers {
    pub reference: u8,
    pub feedback: u16,
    pub post: u8,
}
/// Cedar's v1.5 command ABI has an 8-bit reference divider. Use only exact
/// integer solutions within this ROM's input/VCO limits; no guessed clocks.
pub fn integer_pixel_pll(image: &Image<'_>, target: u16) -> Result<Dividers> {
    let t = image.data(4)?.ok_or_else(|| invalid("FirmwareInfo missing"))?;
    if (t.format, t.revision) != (2, 1) {
        return Err(super::Error::Unsupported("Cedar PLL requires FirmwareInfo 2.1".into()));
    }
    let b = t.bytes;
    let reference = word(b, 0x52)? as u64;
    let min_in = word(b, 0x4a)? as u64;
    let max_in = word(b, 0x4c)? as u64;
    let min_out = super::dword(b, 0x38)? as u64;
    let max_out = super::dword(b, 0x20)? as u64;
    if reference == 0 || min_in == 0 || max_in < min_in || min_out == 0 || max_out < min_out || target == 0 {
        return Err(invalid("Cedar PLL limits"));
    }
    for post in (2u64..=127).rev() {
        let vco = target as u64 * post;
        if vco < min_out || vco > max_out {
            continue;
        }
        for div in 2..=255 {
            if reference < min_in * div || reference > max_in * div {
                continue;
            }
            let product = vco * div;
            if product % reference != 0 {
                continue;
            }
            let feedback = product / reference;
            if (4..=4095).contains(&feedback) {
                return Ok(Dividers { reference: div as u8, feedback: feedback as u16, post: post as u8 });
            }
        }
    }
    Err(super::Error::Unsupported("no exact integer Cedar pixel PLL".into()))
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    fn edid() -> [u8; 128] {
        let mut b = [0u8; 128];
        b[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        b[18] = 1;
        b[19] = 3;
        // 1600x1200, 162 MHz, 2160x1250 total, positive separate sync.
        b[54..72].copy_from_slice(&[
            0x48, 0x3f, 0x40, 0x30, 0x62, 0xb0, 0x32, 0x40, 0x40, 0xc0, 0x13, 0, 0, 0, 0, 0, 0, 0x1e,
        ]);
        checksum(&mut b);
        b
    }
    fn checksum(b: &mut [u8]) {
        let n = b.len() - 1;
        b[n] = 0;
        b[n] = 0u8.wrapping_sub(b.iter().fold(0u8, |s, &v| s.wrapping_add(v)));
    }
    #[test]
    fn detailed_timing_preserves_blank_and_sync_fields() {
        let b = edid();
        let mode = Timing::preferred(&b).unwrap();
        assert_eq!((mode.clock_10khz, mode.width, mode.height), (16200, 1600, 1200));
        assert_eq!(
            (mode.hblank, mode.vblank, mode.hfront, mode.hsync, mode.vfront, mode.vsync),
            (560, 50, 64, 192, 1, 3)
        );
        assert_eq!(
            &mode.dtd_parameters()[..6],
            &[1600 | (560 << 16), 1200 | (50 << 16), 64 | (192 << 16), 1 | (3 << 16), 0, 0]
        );
        for end in 0..128 {
            assert!(Timing::preferred(&b[..end]).is_err());
        }
        for (at, v) in [(54, 0), (55, 0), (71, 0x9e), (70, 1), (65, 0xff), (18, 2), (19, 2)] {
            let mut bad = b;
            bad[at] = v;
            checksum(&mut bad);
            // Either clock byte alone remains valid; zero both for that case.
            if at == 54 || at == 55 {
                bad[54] = 0;
                bad[55] = 0;
                checksum(&mut bad);
            }
            assert!(Timing::preferred(&bad).is_err(), "{at}");
        }
    }
    #[test]
    fn pll_uses_only_exact_dividers_within_rom_limits() {
        let mut b = super::super::tests::fixture();
        let t = &mut b[0x220..0x27c];
        t.fill(0);
        t[..4].copy_from_slice(&[92, 0, 2, 1]);
        t[0x20..0x24].copy_from_slice(&120000u32.to_le_bytes());
        t[0x38..0x3c].copy_from_slice(&60000u32.to_le_bytes());
        t[0x4a..0x4c].copy_from_slice(&675u16.to_le_bytes());
        t[0x4c..0x4e].copy_from_slice(&2700u16.to_le_bytes());
        t[0x52..0x54].copy_from_slice(&2700u16.to_le_bytes());
        super::super::tests::sum(&mut b);
        let image = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        assert_eq!(integer_pixel_pll(&image, 16200).unwrap(), Dividers { reference: 2, feedback: 84, post: 7 });
        assert!(integer_pixel_pll(&image, 0).is_err());
        assert!(integer_pixel_pll(&image, 16201).is_err());
        let fallback = Timing::fallback();
        assert_eq!(integer_pixel_pll(&image, fallback.clock_10khz).unwrap(), Dividers { reference: 3, feedback: 130, post: 18 });
    }
}
