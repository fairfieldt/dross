//! The ELF fields a loader reads, in either class: programs are ELF64 where addresses are 64 bits and ELF32 on
//! 32-bit x86. Layouts: the System V gABI's file header and program header (Elf32_Ehdr and Elf32_Phdr, and the
//! 64-bit pair), little-endian.
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Elf32,
    Elf64,
}
/// The class of this architecture's programs.
#[cfg(target_arch = "x86")]
pub const CLASS: Class = Class::Elf32;
#[cfg(not(target_arch = "x86"))]
pub const CLASS: Class = Class::Elf64;

/// The file header's fields.
#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    /// ET_EXEC (2) or ET_DYN (3), for what can be loaded.
    pub kind: u16,
    pub machine: u16,
    pub flags: u32,
    pub entry: u64,
    /// Where the program headers are in the file, how long each is and how many there are.
    pub segments: u64,
    pub segment_bytes: u64,
    pub segment_count: u64,
}
/// One program header's fields.
#[derive(Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub address: u64,
    pub file_bytes: u64,
    pub memory_bytes: u64,
}
fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
impl Class {
    /// The size of an address, and of a word on the initial stack.
    pub const fn word(self) -> usize {
        match self {
            Self::Elf32 => 4,
            Self::Elf64 => 8,
        }
    }
    /// The size of a program header.
    pub const fn segment_bytes(self) -> usize {
        match self {
            Self::Elf32 => 32,
            Self::Elf64 => 56,
        }
    }
    fn word_at(self, b: &[u8], o: usize) -> u64 {
        match self {
            Self::Elf32 => u32_at(b, o) as u64,
            Self::Elf64 => u64::from_le_bytes(b[o..o + 8].try_into().unwrap()),
        }
    }
    /// The header of a little-endian file of this class; `None` for anything else.
    pub fn header(self, b: &[u8; 64]) -> Option<Header> {
        let class = match self {
            Self::Elf32 => 1,
            Self::Elf64 => 2,
        };
        if &b[..4] != b"\x7fELF" || b[4] != class || b[5] != 1 {
            return None;
        }
        let (segments, flags, segment_bytes) = match self {
            Self::Elf32 => (28, 36, 42),
            Self::Elf64 => (32, 48, 54),
        };
        Some(Header {
            kind: u16_at(b, 16),
            machine: u16_at(b, 18),
            flags: u32_at(b, flags),
            entry: self.word_at(b, 24),
            segments: self.word_at(b, segments),
            segment_bytes: u16_at(b, segment_bytes) as u64,
            segment_count: u16_at(b, segment_bytes + 2) as u64,
        })
    }
    /// A program header, from its `segment_bytes()` bytes.
    pub fn segment(self, b: &[u8]) -> Segment {
        match self {
            Self::Elf32 => Segment {
                kind: u32_at(b, 0),
                offset: self.word_at(b, 4),
                address: self.word_at(b, 8),
                file_bytes: self.word_at(b, 16),
                memory_bytes: self.word_at(b, 20),
                flags: u32_at(b, 24),
            },
            Self::Elf64 => Segment {
                kind: u32_at(b, 0),
                flags: u32_at(b, 4),
                offset: self.word_at(b, 8),
                address: self.word_at(b, 16),
                file_bytes: self.word_at(b, 32),
                memory_bytes: self.word_at(b, 40),
            },
        }
    }
    /// Words as a program of this class reads them: its initial stack's argc, pointers and auxiliary vector.
    pub fn words(self, words: &[u64]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes().into_iter().take(self.word())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A header and one program header as `zig cc -target x86-linux-musl -static` writes them (readelf -h -l).
    #[test]
    fn elf32_header_and_segment_fields() {
        let mut file = [0u8; 64];
        file[..16].copy_from_slice(b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0");
        file[16..18].copy_from_slice(&2u16.to_le_bytes());
        file[18..20].copy_from_slice(&3u16.to_le_bytes());
        file[24..28].copy_from_slice(&0x0804_9000u32.to_le_bytes());
        file[28..32].copy_from_slice(&52u32.to_le_bytes());
        file[36..40].copy_from_slice(&0u32.to_le_bytes());
        file[42..44].copy_from_slice(&32u16.to_le_bytes());
        file[44..46].copy_from_slice(&7u16.to_le_bytes());
        let header = Class::Elf32.header(&file).unwrap();
        assert_eq!(
            header,
            Header { kind: 2, machine: 3, flags: 0, entry: 0x0804_9000, segments: 52, segment_bytes: 32, segment_count: 7 }
        );
        assert_eq!(Class::Elf64.header(&file), None);
        let mut ph = [0u8; 32];
        for (at, value) in [(0, 1u32), (4, 0x1000), (8, 0x0804_9000), (12, 0x0804_9000), (16, 0x2345), (20, 0x4567), (24, 5), (28, 0x1000)] {
            ph[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(
            Class::Elf32.segment(&ph),
            Segment { kind: 1, flags: 5, offset: 0x1000, address: 0x0804_9000, file_bytes: 0x2345, memory_bytes: 0x4567 }
        );
    }
    #[test]
    fn elf64_header_and_segment_fields() {
        let mut file = [0u8; 64];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[16..18].copy_from_slice(&3u16.to_le_bytes());
        file[18..20].copy_from_slice(&62u16.to_le_bytes());
        file[24..32].copy_from_slice(&0x1_0000_1234u64.to_le_bytes());
        file[32..40].copy_from_slice(&64u64.to_le_bytes());
        file[48..52].copy_from_slice(&5u32.to_le_bytes());
        file[54..56].copy_from_slice(&56u16.to_le_bytes());
        file[56..58].copy_from_slice(&9u16.to_le_bytes());
        let header = Class::Elf64.header(&file).unwrap();
        assert_eq!(
            header,
            Header { kind: 3, machine: 62, flags: 5, entry: 0x1_0000_1234, segments: 64, segment_bytes: 56, segment_count: 9 }
        );
        assert_eq!(Class::Elf32.header(&file), None);
        let mut ph = [0u8; 56];
        ph[..4].copy_from_slice(&3u32.to_le_bytes());
        ph[4..8].copy_from_slice(&4u32.to_le_bytes());
        for (at, value) in [(8, 0x238u64), (16, 0x40_0238), (32, 0x1c), (40, 0x1d)] {
            ph[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(
            Class::Elf64.segment(&ph),
            Segment { kind: 3, flags: 4, offset: 0x238, address: 0x40_0238, file_bytes: 0x1c, memory_bytes: 0x1d }
        );
    }
    #[test]
    fn stack_words_take_the_class_width() {
        assert_eq!(Class::Elf32.words(&[1, 0xbfff_f000]), [1, 0, 0, 0, 0, 0xf0, 0xff, 0xbf]);
        assert_eq!(Class::Elf64.words(&[0x7fff_0000_1000]), 0x7fff_0000_1000u64.to_le_bytes());
    }
}
