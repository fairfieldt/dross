//! AMD's firmware IP discovery binary, used to locate SoC15 register segments.
//! Format reference: Linux `amd/include/discovery.h` and `amdgpu_discovery.c`.
//! Parsing performs no hardware access and leaves the firmware image unchanged.

use crate::prelude::*;
use crate::{Error, Result};
use core::ops::Range;

const BINARY_SIGNATURE: u32 = 0x2821_1407;
const IP_SIGNATURE: u32 = 0x5344_5049;
const BINARY_HEADER: usize = 60;
const IP_HEADER: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ip {
    pub die: u16,
    pub hw_id: u16,
    pub instance: u8,
    pub version: [u8; 3],
    /// Harvest nibble on IP table v1/v2; subrevision/variant nibbles on v3/v4.
    pub flags: u8,
    /// Raw firmware addresses, in dwords. Preserve the ASIC-specific upper bits.
    pub bases: Vec<u64>,
    wide: bool,
}

impl Ip {
    /// Segment base in Linux's register namespace, including indirect registers.
    pub fn segment_base(&self, segment: usize) -> Result<u64> {
        let base = *self.bases.get(segment).ok_or_else(|| bad("missing register segment"))?;
        Ok(if self.wide { base & 0x3fff_ffff } else { base })
    }
    /// Resolve a segment-relative dword register into a byte offset in a mapped
    /// BAR. Like Linux, v4 wide bases use their low 30 bits for MMIO; the raw
    /// address remains available above. This helper never performs an indirect
    /// register write or accepts a direct access beyond the BAR.
    pub fn register_offset(&self, segment: usize, register: u32, bar_len: usize) -> Result<usize> {
        let base = self.segment_base(segment)?;
        let offset = base
            .checked_add(register as u64)
            .and_then(|v| v.checked_mul(4))
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| bad("register offset overflow"))?;
        if offset.checked_add(4).is_none_or(|end| end > bar_len) {
            return Err(bad("register outside MMIO BAR"));
        }
        Ok(offset)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    pub binary_version: [u16; 2],
    pub table_version: u16,
    pub binary_size: usize,
    pub ips: Vec<Ip>,
}

/// GC info v1.0/1.1 dwords in Linux discovery.h field order. v1.0 has 19
/// fields; its three v1.1 additions are zero. Geometry is separate from the IP
/// register segments and carries its own table checksum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graphics {
    pub version: [u16; 2],
    pub values: [u32; 22],
}

fn bad(message: &str) -> Error {
    Error::Invalid(format!("AMD discovery: {message}"))
}

fn bytes(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    b.get(at..at.checked_add(len).ok_or_else(|| bad("offset overflow"))?).ok_or_else(|| bad("truncated table"))
}
fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(bytes(b, at, 2)?.try_into().unwrap()))
}
fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(b, at, 4)?.try_into().unwrap()))
}
fn sum(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |v, b| v.wrapping_add(*b as u16))
}
fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Discovery {
    pub fn graphics(input: &[u8]) -> Result<Option<Graphics>> {
        let discovery = Self::parse(input)?;
        let b = &input[..discovery.binary_size];
        let start = u16_at(b, 20)? as usize;
        if start == 0 { return Ok(None); }
        let size = u16_at(b, 24)? as usize;
        let ip_start = u16_at(b, 12)? as usize;
        let ip_size = u16_at(b, ip_start + 6)? as usize;
        if start < BINARY_HEADER || overlaps(&(start..start + size), &(ip_start..ip_start + ip_size)) {
            return Err(bad("GC table overlaps IP/header"));
        }
        let table = bytes(b, start, size)?;
        if sum(table) != u16_at(b, 22)? { return Err(bad("GC table checksum")); }
        if u32_at(table, 0)? != 0x4347 || u32_at(table, 8)? as usize != size {
            return Err(bad("GC table signature/size"));
        }
        let version = [u16_at(table, 4)?, u16_at(table, 6)?];
        let fields = match version {
            [1, 0] => 19,
            [1, 1] => 22,
            _ => return Err(Error::Unsupported(format!("AMD GC info {}.{}", version[0], version[1]))),
        };
        if size != 12 + fields * 4 { return Err(bad("GC field count")); }
        let mut values = [0; 22];
        for (i, value) in values[..fields].iter_mut().enumerate() { *value = u32_at(table, 12 + i * 4)?; }
        // Bound the dimensions used by register selection and array indexing.
        if !(1..=4).contains(&values[0]) || !(1..=2).contains(&values[16])
            || values[1].checked_add(values[2]).is_none_or(|n| n == 0 || n > 16)
            || values[15] == 0 || values[15] % values[16] != 0 {
            return Err(bad("GC shader geometry"));
        }
        Ok(Some(Graphics { version, values }))
    }
    pub fn parse(input: &[u8]) -> Result<Self> {
        bytes(input, 0, BINARY_HEADER)?;
        if u32_at(input, 0)? != BINARY_SIGNATURE {
            return Err(bad("binary signature"));
        }
        let binary_size = u16_at(input, 10)? as usize;
        if binary_size < BINARY_HEADER {
            return Err(bad("binary size"));
        }
        // debugfs includes padding after binary_size; checksum excludes that padding.
        let b = bytes(input, 0, binary_size)?;
        if sum(&b[10..]) != u16_at(b, 8)? {
            return Err(bad("binary checksum"));
        }
        let start = u16_at(b, 12)? as usize;
        if start < BINARY_HEADER {
            return Err(bad("IP table overlaps binary header"));
        }
        let h = bytes(b, start, IP_HEADER)?;
        if u32_at(h, 0)? != IP_SIGNATURE {
            return Err(bad("IP signature"));
        }
        let table_version = u16_at(h, 4)?;
        if !(1..=4).contains(&table_version) {
            return Err(Error::Unsupported(format!("AMD discovery IP table version {table_version}")));
        }
        let size = u16_at(h, 6)? as usize;
        if size < IP_HEADER {
            return Err(bad("IP table size"));
        }
        let table = bytes(b, start, size)?;
        if sum(table) != u16_at(b, 14)? {
            return Err(bad("IP table checksum"));
        }
        // Linux uses the IP header's size. Some producers leave table_info.size zero.
        let listed_size = u16_at(b, 16)? as usize;
        if listed_size != 0 && listed_size != size {
            return Err(bad("inconsistent IP table sizes"));
        }
        let limit = start + size;
        let dies = u16_at(h, 12)? as usize;
        if dies == 0 || dies > 16 {
            return Err(bad("die count"));
        }
        let wide = table_version == 4 && h[78] & 1 != 0;
        let stride = if wide { 8 } else { 4 };
        let mut ips = Vec::new();
        let mut ranges = Vec::<Range<usize>>::new();
        let mut die_ids = Vec::new();
        for i in 0..dies {
            let die_id = u16_at(h, 14 + i * 4)?;
            let offset = u16_at(h, 16 + i * 4)? as usize;
            if die_ids.contains(&die_id) {
                return Err(bad("duplicate die ID"));
            }
            die_ids.push(die_id);
            // Die offsets are relative to the binary, not to the IP header.
            if offset < start + IP_HEADER || offset >= limit {
                return Err(bad("die outside IP table"));
            }
            let die = bytes(&b[..limit], offset, 4)?;
            if u16_at(die, 0)? != die_id {
                return Err(bad("die ID mismatch"));
            }
            let count = u16_at(die, 2)? as usize;
            let mut pos = offset + 4;
            for _ in 0..count {
                let header = bytes(&b[..limit], pos, 8)?;
                let n = header[3] as usize;
                let addresses = bytes(&b[..limit], pos + 8, n * stride)?;
                let hw_id = u16_at(header, 0)?;
                let instance = header[2];
                if ips.iter().any(|ip: &Ip| (ip.die, ip.hw_id, ip.instance) == (die_id, hw_id, instance)) {
                    return Err(bad("duplicate IP instance"));
                }
                let bases = addresses
                    .chunks_exact(stride)
                    .map(|v| {
                        if wide {
                            u64::from_le_bytes(v.try_into().unwrap())
                        } else {
                            u32::from_le_bytes(v.try_into().unwrap()) as u64
                        }
                    })
                    .collect();
                ips.push(Ip {
                    die: die_id,
                    hw_id,
                    instance,
                    version: [header[4], header[5], header[6]],
                    flags: header[7],
                    bases,
                    wide,
                });
                pos += 8 + n * stride;
            }
            let range = offset..pos;
            if ranges.iter().any(|other| overlaps(other, &range)) {
                return Err(bad("overlapping dies"));
            }
            ranges.push(range);
        }
        Ok(Self { binary_version: [u16_at(b, 4)?, u16_at(b, 6)?], table_version, binary_size, ips })
    }

    pub fn find(&self, die: u16, hw_id: u16, instance: u8) -> Option<&Ip> {
        self.ips.iter().find(|ip| (ip.die, ip.hw_id, ip.instance) == (die, hw_id, instance))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deck_firmware_matches_all_linux_decoded_instances() {
        let d = Discovery::parse(include_bytes!("../tests/data/steamdeck-lcd-discovery.bin")).unwrap();
        assert_eq!((d.binary_version, d.table_version, d.binary_size), ([1, 2], 2, 1068));
        let oracle = include_str!("../tests/data/steamdeck-lcd-discovery.txt");
        assert_eq!(d.ips.len(), oracle.lines().count());
        for line in oracle.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let ip =
                d.find(fields[0].parse().unwrap(), fields[1].parse().unwrap(), fields[2].parse().unwrap()).unwrap();
            assert_eq!(
                ip.version,
                [fields[3].parse().unwrap(), fields[4].parse().unwrap(), fields[5].parse().unwrap()]
            );
            let bases: Vec<u64> =
                fields[6..].iter().map(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap()).collect();
            assert_eq!(ip.bases, bases, "Linux instance {line}");
        }
    }

    // Synthetic layout, deliberately not an acceptance fixture from a real GPU.
    fn fixture(version: u16, wide: bool) -> Vec<u8> {
        let mut b = vec![0; 64 + IP_HEADER + 4 + 8 + if wide { 16 } else { 8 }];
        b[0..4].copy_from_slice(&BINARY_SIGNATURE.to_le_bytes());
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        let len = b.len() as u16;
        b[10..12].copy_from_slice(&len.to_le_bytes());
        b[12..14].copy_from_slice(&64u16.to_le_bytes());
        b[64..68].copy_from_slice(&IP_SIGNATURE.to_le_bytes());
        b[68..70].copy_from_slice(&version.to_le_bytes());
        b[76..78].copy_from_slice(&1u16.to_le_bytes());
        b[80..82].copy_from_slice(&144u16.to_le_bytes());
        b[142] = wide as u8;
        b[146..148].copy_from_slice(&1u16.to_le_bytes());
        b[148..156].copy_from_slice(&[11, 0, 0, 2, 10, 3, 1, 0x21]);
        if wide {
            b[156..164].copy_from_slice(&0xabcd_0000_c000_2000u64.to_le_bytes());
            b[164..172].copy_from_slice(&0x3000u64.to_le_bytes());
        } else {
            b[156..160].copy_from_slice(&0x2000u32.to_le_bytes());
            b[160..164].copy_from_slice(&0x3000u32.to_le_bytes());
        }
        let size = len - 64;
        b[70..72].copy_from_slice(&size.to_le_bytes());
        b[16..18].copy_from_slice(&size.to_le_bytes());
        checksums(&mut b);
        b
    }
    fn binary_checksum(b: &mut [u8]) {
        let s = sum(&b[10..]);
        b[8..10].copy_from_slice(&s.to_le_bytes());
    }
    fn checksums(b: &mut [u8]) {
        let s = sum(&b[64..]);
        b[14..16].copy_from_slice(&s.to_le_bytes());
        binary_checksum(b);
    }

    #[test]
    fn versions_and_segment_resolution() {
        for version in 1..=4 {
            let b = fixture(version, false);
            let d = Discovery::parse(&b).unwrap();
            let gc = d.find(0, 11, 0).unwrap();
            assert_eq!(gc.version, [10, 3, 1]);
            assert_eq!(gc.flags, 0x21);
            assert_eq!(gc.register_offset(1, 4, 0x10000).unwrap(), 0xc010);
            assert!(gc.register_offset(2, 0, 0x10000).is_err());
            assert!(gc.register_offset(0, u32::MAX, usize::MAX).is_ok());
            assert!(gc.register_offset(0, 0, 0x8000).is_err());
        }
        let b = fixture(4, true);
        let d = Discovery::parse(&b).unwrap();
        assert_eq!(d.ips[0].bases[0], 0xabcd_0000_c000_2000);
        assert_eq!(d.ips[0].register_offset(0, 3, 0x10000).unwrap(), 0x800c);
        let mut padded = b.clone();
        padded.resize(10 << 10, 0xff);
        assert_eq!(Discovery::parse(&padded).unwrap(), d);
    }

    #[test]
    fn corruption_truncation_and_malformed_entries_are_rejected() {
        for wide in [false, true] {
            let b = fixture(4, wide);
            for n in 0..b.len() {
                assert!(Discovery::parse(&b[..n]).is_err(), "length {n}");
            }
            let mut corrupt = b.clone();
            corrupt[156] ^= 1;
            assert!(Discovery::parse(&corrupt).is_err());
            binary_checksum(&mut corrupt);
            assert!(Discovery::parse(&corrupt).is_err(), "independent IP checksum");
            for (at, value) in [(76, 17), (80, 63), (144, 1), (146, 255), (151, 255), (68, 5)] {
                let mut invalid = b.clone();
                invalid[at] = value;
                checksums(&mut invalid);
                assert!(Discovery::parse(&invalid).is_err(), "offset {at}");
            }
        }
    }

    #[test]
    fn die_ranges_and_identity_are_checked() {
        let mut b = fixture(3, false);
        b[76] = 2; // Two die references cannot point at the same die.
        b[84..86].copy_from_slice(&144u16.to_le_bytes());
        checksums(&mut b);
        assert!(Discovery::parse(&b).is_err());
        b[82] = 1;
        checksums(&mut b);
        assert!(Discovery::parse(&b).is_err(), "distinct ID must match die header");

        let mut b = fixture(3, false);
        b[76] = 2;
        // A second, internally consistent empty die points inside the first
        // die's segment list: those bytes happen to encode ID 0x2000/count 0.
        b[82..84].copy_from_slice(&0x2000u16.to_le_bytes());
        b[84..86].copy_from_slice(&156u16.to_le_bytes());
        checksums(&mut b);
        assert!(Discovery::parse(&b).unwrap_err().to_string().contains("overlapping dies"));
    }

    #[test]
    fn deck_gc_geometry_and_independent_checksum() {
        let mut b = include_bytes!("../tests/data/steamdeck-lcd-discovery.bin").to_vec();
        let gc = Discovery::graphics(&b).unwrap().unwrap();
        assert_eq!(gc.version, [1, 1]);
        assert_eq!((gc.values[0], gc.values[1], gc.values[2], gc.values[16]), (1, 4, 0, 1));
        assert_eq!((gc.values[11], gc.values[12], gc.values[14]), (32, 16, 64));
        b[844] ^= 1;
        binary_checksum(&mut b);
        assert!(Discovery::graphics(&b).unwrap_err().to_string().contains("GC table checksum"));
    }
}
