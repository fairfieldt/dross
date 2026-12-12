//! IDENTIFY DEVICE data: what a disk says it is and can do (ATA/ATAPI-6, 8.15).
//!
//! Only what this driver acts on is read. A group of words that a device of an earlier standard leaves zero or all
//! ones is taken as absent, never as a capability: each group is used only when its own validity bits say so.

/// The data's length: 256 words, each read from the Data register low byte first.
pub const BYTES: usize = 512;
/// A sector of every disk this driver serves.
pub const SECTOR: usize = 512;
/// The sectors 28-bit commands reach: addresses up to 0x0FFF_FFFE, the most words 60 and 61 can say.
pub const LBA28_SECTORS: u64 = 0x0fff_ffff;
/// Word 0 of a CompactFlash card, which every other disk gives with bit 15 clear.
const COMPACT_FLASH: u16 = 0x848a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub serial: [u8; 20],
    pub firmware: [u8; 8],
    pub model: [u8; 40],
    /// Sectors that can be asked for.
    pub sectors: u64,
    /// The device takes 48-bit addresses, in the EXT commands.
    pub lba48: bool,
    /// The most sectors a data block of READ MULTIPLE and WRITE MULTIPLE can have; 0 without the commands.
    pub multiple_most: u8,
    /// Sectors to a block as the device was set when this was read (SET MULTIPLE MODE); 0 while the commands are off.
    pub multiple_now: u8,
    /// The write cache is on: what was written is on the disk only after FLUSH CACHE.
    pub write_cache: bool,
    /// The device has FLUSH CACHE EXT.
    pub flush_ext: bool,
    /// The Ultra DMA modes the device has, a bit for each from mode 0; 0 for none.
    pub udma_modes: u8,
    /// The Ultra DMA mode the device is set to (SET FEATURES), if it is set to one.
    pub udma_now: Option<u8>,
    /// Words 49, 53, 63, 88 and 93 as read (DMA, its modes, and the cable as the device sees it), for a survey.
    pub dma_words: [u16; 5],
}

impl Identity {
    /// The identity in `data`, or why this driver doesn't serve such a device.
    pub fn parse(data: &[u8; BYTES]) -> Result<Self, &'static str> {
        let word = |n: usize| u16::from_le_bytes([data[2 * n], data[2 * n + 1]]);
        let pair = |n: usize| word(n) as u64 | (word(n + 1) as u64) << 16;
        // Bits 15 and 14 of a group's last word are 0 and 1 where the device filled the group in.
        let filled = |n: usize| word(n) & 0xc000 == 0x4000;
        if word(0) & 0x8000 != 0 && word(0) != COMPACT_FLASH {
            return Err("not an ATA disk");
        }
        if word(49) & 1 << 9 == 0 {
            return Err("no LBA addressing");
        }
        if filled(106) && word(106) & 1 << 12 != 0 && pair(117) != SECTOR as u64 / 2 {
            return Err("sectors are not 512 bytes");
        }
        let extended = pair(100) | pair(102) << 32;
        let lba48 = filled(83) && word(83) & 1 << 10 != 0 && extended != 0;
        let sectors = if lba48 { extended } else { pair(60).min(LBA28_SECTORS) };
        if sectors == 0 {
            return Err("no sectors");
        }
        Ok(Self {
            serial: characters(data, 10),
            firmware: characters(data, 23),
            model: model(data),
            sectors,
            lba48,
            multiple_most: word(47) as u8,
            multiple_now: if word(59) & 1 << 8 != 0 { word(59) as u8 } else { 0 },
            write_cache: filled(87) && word(85) & 1 << 5 != 0,
            flush_ext: lba48 && word(83) & 1 << 13 != 0,
            // Word 88 is filled in where word 53 bit 2 says so: modes the device has in bits 0 to 6, the one it is
            // set to in bits 8 to 14.
            udma_modes: if word(53) & 1 << 2 != 0 { word(88) as u8 & 0x7f } else { 0 },
            udma_now: match word(88) >> 8 & 0x7f {
                set if word(53) & 1 << 2 != 0 && set != 0 => Some(set.ilog2() as u8),
                _ => None,
            },
            dma_words: [49, 53, 63, 88, 93].map(word),
        })
    }

    /// Whether `other` is this disk read again: the same device, whatever its settings are now.
    pub fn same_disk(&self, other: &Self) -> bool {
        (self.serial, self.firmware, self.model, self.sectors, self.lba48) == (other.serial, other.firmware, other.model, other.sectors, other.lba48)
    }
}

/// Text of `N` characters from word `first` on. Each word has its first character in its high byte.
fn characters<const N: usize>(data: &[u8; BYTES], first: usize) -> [u8; N] {
    core::array::from_fn(|at| data[2 * first + (at ^ 1)])
}

/// The model name, which IDENTIFY PACKET DEVICE data has in the same words.
pub fn model(data: &[u8; BYTES]) -> [u8; 40] {
    characters(data, 27)
}

/// Text from identify data without its padding.
pub fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?").trim_matches([' ', '\0'])
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// IDENTIFY DEVICE data from words, as the Data register gives them.
    pub fn data(words: &[u16; 256]) -> [u8; BYTES] {
        let mut data = [0u8; BYTES];
        for (word, bytes) in words.iter().zip(data.chunks_exact_mut(2)) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        data
    }

    fn put_text(words: &mut [u16; 256], first: usize, length: usize, text: &str) {
        let mut padded = [b' '; 40];
        padded[..text.len()].copy_from_slice(text.as_bytes());
        for at in 0..length / 2 {
            words[first + at] = u16::from_be_bytes([padded[2 * at], padded[2 * at + 1]]);
        }
    }

    /// A disk as QEMU's IDE model describes it: 48-bit addresses, 16 sectors to a block, the write cache on, Ultra DMA
    /// modes up to 5 with mode 5 set.
    pub fn modern(sectors: u64) -> [u16; 256] {
        let mut words = [0u16; 256];
        words[0] = 0x0040;
        put_text(&mut words, 10, 20, "QM00001");
        put_text(&mut words, 23, 8, "2.5+");
        put_text(&mut words, 27, 40, "QEMU HARDDISK");
        words[47] = 0x8010;
        words[49] = 1 << 11 | 1 << 9 | 1 << 8;
        words[53] = 7;
        words[59] = 0x0110;
        let within = sectors.min(LBA28_SECTORS);
        (words[60], words[61]) = (within as u16, (within >> 16) as u16);
        words[82] = 1 << 14 | 1 << 5 | 1;
        words[83] = 1 << 14 | 1 << 13 | 1 << 12 | 1 << 10;
        words[84] = 1 << 14;
        words[85] = 1 << 14 | 1 << 5 | 1;
        words[86] = 1 << 13 | 1 << 12 | 1 << 10;
        words[87] = 1 << 14;
        words[88] = 1 << 13 | 0x3f;
        for (at, word) in words[100..104].iter_mut().enumerate() {
            *word = (sectors >> (16 * at)) as u16;
        }
        words
    }

    /// The disk in our C1MSX (vaio/HARDWARE.md, "Our machine"): a Toshiba MK8026GAX of 80 GB with 28-bit addresses
    /// only and Ultra DMA modes up to 5, as measured. Its serial, firmware and the other feature words beyond word 83
    /// are made up: 16 sectors to a block, none set, the write cache on, no DMA mode set.
    pub const MK8026GAX_SECTORS: u64 = 156_301_488;
    pub fn mk8026gax() -> [u16; 256] {
        let mut words = [0u16; 256];
        words[0] = 0x0040;
        put_text(&mut words, 10, 20, "53A1234T");
        put_text(&mut words, 23, 8, "LB012J");
        put_text(&mut words, 27, 40, "TOSHIBA MK8026GAX");
        words[47] = 0x8010;
        words[49] = 1 << 11 | 1 << 9 | 1 << 8;
        words[53] = 7;
        (words[60], words[61]) = (MK8026GAX_SECTORS as u16, (MK8026GAX_SECTORS >> 16) as u16);
        words[80] = 0x007e;
        words[82] = 0x346b;
        words[83] = 0x4108;
        words[84] = 0x4000;
        words[85] = 0x3469;
        words[86] = 0x0008;
        words[87] = 0x4000;
        words[88] = 0x003f;
        words
    }

    #[test]
    fn a_disk_with_48_bit_addresses_is_as_large_as_words_100_to_103_say() {
        let identity = Identity::parse(&data(&modern(300_000_000))).unwrap();
        assert_eq!((identity.sectors, identity.lba48), (300_000_000, true));
        assert_eq!((identity.multiple_most, identity.multiple_now), (16, 16));
        assert!(identity.write_cache && identity.flush_ext);
        assert_eq!((identity.udma_modes, identity.udma_now), (0x3f, Some(5)));
        assert_eq!((text(&identity.model), text(&identity.serial), text(&identity.firmware)), ("QEMU HARDDISK", "QM00001", "2.5+"));
    }

    #[test]
    fn a_disk_mk8026gax_has_28_bit_addresses_and_no_ext_commands() {
        let identity = Identity::parse(&data(&mk8026gax())).unwrap();
        assert_eq!((identity.sectors, identity.lba48, identity.flush_ext), (MK8026GAX_SECTORS, false, false));
        assert_eq!((identity.multiple_most, identity.multiple_now), (16, 0), "none set until SET MULTIPLE MODE");
        assert_eq!((identity.udma_modes, identity.udma_now), (0x3f, None), "none set until SET FEATURES");
        assert!(identity.write_cache);
        assert_eq!(text(&identity.model), "TOSHIBA MK8026GAX");
    }

    #[test]
    fn feature_words_a_device_left_empty_grant_nothing() {
        // An ATA-2 disk: words 82 and up are zero, or all ones on some.
        for empty in [0u16, 0xffff] {
            let mut words = mk8026gax();
            words[82..=87].fill(empty);
            words[100..104].fill(empty);
            words[106] = empty;
            let identity = Identity::parse(&data(&words)).unwrap();
            assert_eq!((identity.lba48, identity.sectors), (false, MK8026GAX_SECTORS));
            assert!(!identity.write_cache && !identity.flush_ext);
        }
        // Without word 53 bit 2, word 88 says nothing.
        let mut words = modern(1000);
        words[53] = 3;
        let identity = Identity::parse(&data(&words)).unwrap();
        assert_eq!((identity.udma_modes, identity.udma_now), (0, None));
        // The 48-bit bit with no 48-bit size is no 48-bit disk.
        let mut words = modern(1000);
        words[100..104].fill(0);
        assert!(!Identity::parse(&data(&words)).unwrap().lba48);
    }

    #[test]
    fn a_28_bit_disk_never_has_more_sectors_than_its_commands_reach() {
        let mut words = mk8026gax();
        (words[60], words[61]) = (0xffff, 0xffff);
        assert_eq!(Identity::parse(&data(&words)).unwrap().sectors, LBA28_SECTORS);
    }

    #[test]
    fn devices_this_driver_does_not_serve_are_refused_with_the_reason() {
        let refused = |change: &dyn Fn(&mut [u16; 256])| {
            let mut words = modern(1 << 20);
            change(&mut words);
            Identity::parse(&data(&words))
        };
        assert_eq!(refused(&|w| w[0] = 0x85c0), Err("not an ATA disk"));
        assert_eq!(refused(&|w| w[49] &= !(1 << 9)), Err("no LBA addressing"));
        assert_eq!(refused(&|w| (w[106], w[117], w[118]) = (1 << 14 | 1 << 12, 2048, 0)), Err("sectors are not 512 bytes"));
        assert_eq!(refused(&|w| { w[60..62].fill(0); w[100..104].fill(0) }), Err("no sectors"));
        // A CompactFlash card has bit 15 of word 0 set and is a disk; 4096-byte physical sectors under 512-byte
        // logical ones are fine too.
        assert!(refused(&|w| w[0] = 0x848a).is_ok());
        assert!(refused(&|w| w[106] = 1 << 14 | 1 << 13 | 3).is_ok());
        assert!(refused(&|w| (w[106], w[117], w[118]) = (1 << 14 | 1 << 12, 256, 0)).is_ok());
    }

    #[test]
    fn the_same_disk_is_known_again_whatever_its_settings() {
        let first = Identity::parse(&data(&mk8026gax())).unwrap();
        let mut words = mk8026gax();
        words[59] = 0x0110;
        let set = Identity::parse(&data(&words)).unwrap();
        assert!(first.same_disk(&set) && first != set);
        words[61] += 1;
        assert!(!first.same_disk(&Identity::parse(&data(&words)).unwrap()));
    }
}
