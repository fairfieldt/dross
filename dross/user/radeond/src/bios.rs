//! An RV100's video BIOS, the legacy kind (not AtomBIOS), read as xf86-video-ati 6.14.6 reads it (radeon_bios.c,
//! RADEONGetClockInfoFromBIOS and RADEONGetLVDSInfoFromBIOS): the option ROM's 16-bit pointer at 0x48 leads to its
//! header, whose pointer at 0x30 leads to the PLL block and at 0x40 to the flat-panel table. The ROM must be ATI's
//! by its PCI data structure (the PCI firmware specification's, which the pointer at 0x18 leads to). Every read is
//! bounded by the image, and a table that is missing or makes no sense is an error that says which.
use crate::{Error, Mode, pll::{Dividers, Limits}};

/// What the BIOS says about the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    /// The table's identification, 24 bytes of text ("1280x600" and spaces on the VAIO's).
    pub id: [u8; 24],
    pub width: u32,
    pub height: u32,
    /// The dividers the BIOS gives for the panel's clock, when it gives a reference divider and a feedback divider
    /// above 3 (as xf86-video-ati takes them) with a valid post divider code.
    pub dividers: Option<Dividers>,
    /// The panel's own timing: the first of the table's timing entries for the panel's size.
    pub mode: Result<Mode, Error>,
    /// The table's setup word at 0x39, which Linux's radeon_combios.c reads into LVDS_GEN_CNTL: bit 0 its
    /// LVDS_PANEL_FORMAT, bit 4 LVDS_PANEL_TYPE, bits 8-10 frame modulation (0 none, 1 two grey levels, 2 four).
    pub setup: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bios {
    /// The device ID the ROM's PCI data structure names.
    pub device: u16,
    /// The image's size, from its third byte.
    pub bytes: usize,
    pub limits: Result<Limits, Error>,
    pub panel: Result<Panel, Error>,
}

struct Image<'a>(&'a [u8]);

impl Image<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8], Error> {
        at.checked_add(n).and_then(|end| self.0.get(at..end)).ok_or("a table runs past the end of the image")
    }
    fn u8(&self, at: usize) -> Result<u32, Error> {
        Ok(self.bytes(at, 1)?[0] as u32)
    }
    fn u16(&self, at: usize) -> Result<u32, Error> {
        Ok(u16::from_le_bytes(self.bytes(at, 2)?.try_into().unwrap()) as u32)
    }
    fn u32(&self, at: usize) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.bytes(at, 4)?.try_into().unwrap()))
    }
    /// A clock or limit the BIOS gives in 10 kHz units, in kHz.
    fn khz(&self, value: Result<u32, Error>) -> Result<u32, Error> {
        value?.checked_mul(10).ok_or("a clock beyond any PLL's")
    }
}

/// Reads the BIOS image `rom`, the option ROM at C000:0 or a copy of it.
pub fn parse(rom: &[u8]) -> Result<Bios, Error> {
    if rom.len() < 3 || rom[..2] != [0x55, 0xaa] {
        return Err("no option ROM signature (55 AA)");
    }
    // The size byte counts 512-byte blocks; a larger claim than the window given is read as far as the window goes.
    let size = rom[2] as usize * 512;
    if size == 0 {
        return Err("the ROM's size is 0");
    }
    let image = Image(&rom[..size.min(rom.len())]);
    let data = image.u16(0x18)? as usize;
    if image.bytes(data, 4)? != b"PCIR" || image.u16(data + 4)? != 0x1002 {
        return Err("not an ATI option ROM (its PCI data structure)");
    }
    let header = image.u16(0x48)? as usize;
    if header == 0 {
        return Err("no ROM header pointer at 0x48");
    }
    if matches!(image.bytes(header + 4, 4)?, b"ATOM" | b"MOTA") {
        return Err("an AtomBIOS, which no RV100 has");
    }
    Ok(Bios { device: image.u16(data + 6)? as u16, bytes: size, limits: limits(&image, header), panel: panel(&image, header) })
}

fn limits(image: &Image, header: usize) -> Result<Limits, Error> {
    let block = image.u16(header + 0x30)? as usize;
    if block == 0 {
        return Err("no PLL block");
    }
    // A block of revision 9 or less has no input range; xf86-video-ati assumes 400 kHz to 5 MHz.
    let (input_min, input_max) = match image.u8(block)? {
        0..=9 => (400, 5_000),
        _ => (image.khz(image.u32(block + 0x36))?, image.khz(image.u32(block + 0x3a))?),
    };
    let limits = Limits {
        reference: image.khz(image.u16(block + 0x0e))?,
        reference_divider: image.u16(block + 0x10)?,
        vco_min: image.khz(image.u32(block + 0x12))?,
        vco_max: image.khz(image.u32(block + 0x16))?,
        input_min,
        input_max,
    };
    limits.check().map(|()| limits)
}

fn panel(image: &Image, header: usize) -> Result<Panel, Error> {
    let table = image.u16(header + 0x40)? as usize;
    if table == 0 {
        return Err("no flat-panel table");
    }
    let (width, height) = (image.u16(table + 25)?, image.u16(table + 27)?);
    if width == 0 || height == 0 {
        return Err("the flat-panel table gives no size");
    }
    let (reference, code, feedback) = (image.u16(table + 46)?, image.u8(table + 48)?, image.u16(table + 49)?);
    Ok(Panel {
        id: image.bytes(table + 1, 24)?.try_into().unwrap(),
        width,
        height,
        dividers: (reference != 0 && feedback > 3).then(|| Dividers::from_code(reference, feedback, code)).flatten(),
        mode: timing(image, table, width, height),
        setup: image.u32(table + 0x39).ok(),
    })
}

/// The table's timing entry for the panel's size: up to 32 pointers from offset 64, ending at a zero. In an entry,
/// the horizontal values are in characters of 8 pixels: the total at 17, the display's end at 19, the sync's start
/// at 21 and its width at 23; vertically the total at 24, the display's end at 26 and the sync at 28 (the start in
/// the low 11 bits, the width in the top 5); the clock at 9. xf86-video-ati gives such a mode no sync polarity
/// flags, and the VAIO's panel needs both syncs active high (HARDWARE.md, quirk 3).
fn timing(image: &Image, table: usize, width: u32, height: u32) -> Result<Mode, Error> {
    const NEGATIVE: Error = "a timing entry's blanking ends before the display";
    for slot in 0..32 {
        let entry = image.u16(table + 64 + slot * 2)? as usize;
        if entry == 0 {
            break;
        }
        if (image.u16(entry)?, image.u16(entry + 2)?) != (width, height) {
            continue;
        }
        let field = |at| image.u16(entry + at);
        let h_blank = field(17)?.checked_sub(field(19)?).ok_or(NEGATIVE)? * 8;
        let h_front = field(21)?.checked_sub(field(19)? + 1).ok_or(NEGATIVE)? * 8;
        let h_sync = image.u8(entry + 23)? * 8;
        let v_blank = field(24)?.checked_sub(field(26)?).ok_or(NEGATIVE)?;
        let v_front = (field(28)? & 0x7ff).checked_sub(field(26)?).ok_or(NEGATIVE)?;
        let v_sync = field(28)? >> 11;
        let mode = Mode {
            clock: image.khz(field(9))?,
            width,
            h_sync_start: width + h_front,
            h_sync_end: width + h_front + h_sync,
            h_total: width + h_blank,
            height,
            v_sync_start: height + v_front,
            v_sync_end: height + v_front + v_sync,
            v_total: height + v_blank,
            h_sync_negative: false,
            v_sync_negative: false,
        };
        return mode.check().map(|()| mode);
    }
    Err("no timing entry for the panel's size")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VAIO;
    use std::vec::Vec;

    /// A 32 KiB legacy BIOS image: the header at 0x100, a PLL block of revision 9 at 0x200 with what XFree86 logged
    /// on a PCG-C1 (vaio/HARDWARE.md, quirk 3: reference 27 MHz, divider 60, VCO 120-350 MHz), and a flat-panel table
    /// at 0x300 for a 1280x600 panel with entries for 1024x768 (0x400) and 1280x600 (0x440). The 1280x600 entry is
    /// 65 MHz, 1680 x 645 (59.98 Hz), sync after 24 pixels for 136, and lines 603-609: a made-up panel, as the VAIO's
    /// own timing is not recorded anywhere public.
    fn image() -> Vec<u8> {
        let mut rom = std::vec![0u8; 0x8000];
        let mut put = |at: usize, bytes: &[u8]| rom[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, &[0x55, 0xaa, 0x40]);
        put(0x18, &0x80u16.to_le_bytes());
        put(0x80, b"PCIR\x02\x10\x59\x4c");
        put(0x48, &0x100u16.to_le_bytes());
        put(0x104, b"ATI ");
        put(0x130, &0x200u16.to_le_bytes());
        put(0x140, &0x300u16.to_le_bytes());
        put(0x200, &[9]);
        put(0x20e, &2700u16.to_le_bytes());
        put(0x210, &60u16.to_le_bytes());
        put(0x212, &12000u32.to_le_bytes());
        put(0x216, &35000u32.to_le_bytes());
        put(0x301, b"1280x600                ");
        put(0x300 + 25, &1280u16.to_le_bytes());
        put(0x300 + 27, &600u16.to_le_bytes());
        put(0x300 + 64, &0x400u16.to_le_bytes());
        put(0x300 + 66, &0x440u16.to_le_bytes());
        for (entry, (w, h), [total, display, sync], clock, [v_total, v_display, v_sync]) in [
            (0x400, (1024u16, 768u16), [168u16, 128, 131], 6500u16, [806u16, 768, 771 | 6 << 11]),
            (0x440, (1280, 600), [210, 160, 164], 6500, [645, 600, 603 | 6 << 11]),
        ] {
            put(entry, &w.to_le_bytes());
            put(entry + 2, &h.to_le_bytes());
            put(entry + 9, &clock.to_le_bytes());
            put(entry + 17, &total.to_le_bytes());
            put(entry + 19, &display.to_le_bytes());
            put(entry + 21, &sync.to_le_bytes());
            put(entry + 23, &[17]);
            put(entry + 24, &v_total.to_le_bytes());
            put(entry + 26, &v_display.to_le_bytes());
            put(entry + 28, &v_sync.to_le_bytes());
        }
        rom
    }

    const MODE: Mode = Mode {
        clock: 65_000, width: 1280, h_sync_start: 1304, h_sync_end: 1440, h_total: 1680,
        height: 600, v_sync_start: 603, v_sync_end: 609, v_total: 645, h_sync_negative: false, v_sync_negative: false,
    };

    #[test]
    fn reads_the_tables() {
        let bios = parse(&image()).unwrap();
        assert_eq!((bios.device, bios.bytes), (0x4c59, 0x8000));
        assert_eq!(bios.limits, Ok(VAIO));
        let panel = bios.panel.unwrap();
        assert_eq!((&panel.id[..8], panel.width, panel.height, panel.dividers), (&b"1280x600"[..], 1280, 600, None));
        assert_eq!(panel.mode, Ok(MODE));
        assert_eq!(panel.setup, Some(0));
        assert_eq!(MODE.refresh(), 59_985);
        // The setup word at 0x39: four grey levels of frame modulation (bits 8-10), an 18-bit panel's.
        let mut rom = image();
        rom[0x300 + 0x39..0x300 + 0x3d].copy_from_slice(&0x0200u32.to_le_bytes());
        assert_eq!(parse(&rom).unwrap().panel.unwrap().setup.map(|setup| setup >> 8 & 7), Some(2));
        // The PLL for that clock, from those limits: crate::pll's own test of the same numbers.
        assert_eq!(crate::pll::search(&VAIO, MODE.clock).unwrap().feedback, 289);
    }

    #[test]
    fn panel_dividers() {
        let mut rom = image();
        rom[0x300 + 46..0x300 + 51].copy_from_slice(&[60, 0, 1, 0x21, 0x01]);
        let dividers = parse(&rom).unwrap().panel.unwrap().dividers;
        assert_eq!(dividers, Some(Dividers { reference: 60, feedback: 289, post: 2 }));
        // A feedback divider of 3 or less means none, as does a post divider code beyond the field.
        rom[0x300 + 49] = 3;
        rom[0x300 + 50] = 0;
        assert_eq!(parse(&rom).unwrap().panel.unwrap().dividers, None);
        rom[0x300 + 48] = 9;
        rom[0x300 + 49] = 0x21;
        rom[0x300 + 50] = 1;
        assert_eq!(parse(&rom).unwrap().panel.unwrap().dividers, None);
    }

    #[test]
    fn revision_10_has_an_input_range() {
        let mut rom = image();
        rom[0x200] = 10;
        rom[0x236..0x23a].copy_from_slice(&40u32.to_le_bytes());
        rom[0x23a..0x23e].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(parse(&rom).unwrap().limits, Ok(Limits { input_max: 10_000, ..VAIO }));
    }

    #[test]
    fn refusals() {
        let refused = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut rom = image();
            change(&mut rom);
            parse(&rom)
        };
        assert!(refused(&|rom| rom[0] = 0).is_err());
        assert!(refused(&|rom| rom[2] = 0).is_err());
        assert!(refused(&|rom| rom[0x48..0x4a].copy_from_slice(&[0, 0])).is_err());
        // Another vendor's ROM, or one with no PCI data structure.
        assert!(refused(&|rom| rom[0x84] = 0x86).is_err());
        assert!(refused(&|rom| rom[0x80] = b'X').is_err());
        assert!(refused(&|rom| rom[0x104..0x108].copy_from_slice(b"ATOM")).is_err());
        // The size byte bounds the image: 512 bytes hold the header but none of the tables.
        let short = refused(&|rom| rom[2] = 1).unwrap();
        assert!(short.limits.is_err() && short.panel.is_err());
        assert!(refused(&|rom| rom[0x130..0x132].copy_from_slice(&[0, 0])).unwrap().limits.is_err());
        assert!(refused(&|rom| rom[0x210] = 1).unwrap().limits.is_err());
        assert!(refused(&|rom| rom[0x140..0x142].copy_from_slice(&[0, 0])).unwrap().panel.is_err());
        // No entry for the panel's size, an entry whose blanking is negative, and one whose clock is far too low.
        let mode = |change: &dyn Fn(&mut Vec<u8>)| refused(change).unwrap().panel.unwrap().mode;
        assert!(mode(&|rom| rom[0x342..0x344].copy_from_slice(&[0, 0])).is_err());
        assert!(mode(&|rom| rom[0x440 + 17..0x440 + 19].copy_from_slice(&100u16.to_le_bytes())).is_err());
        assert!(mode(&|rom| rom[0x440 + 9..0x440 + 11].copy_from_slice(&1000u16.to_le_bytes())).is_err());
        // An entry the pointer list doesn't reach is not read: the list ends at its first zero.
        assert!(mode(&|rom| rom[0x340..0x342].copy_from_slice(&[0, 0])).is_err());
    }
}
