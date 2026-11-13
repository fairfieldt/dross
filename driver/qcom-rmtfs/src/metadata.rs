//! Fixed board metadata/alias policy only. An accepted transcript is not a
//! media-read, provenance, VMID, allocation or process/session authority.
use crate::wire::Path;
pub const LUN: u8 = 5;
pub const BLOCK_BYTES: u32 = 4096;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition<'a> {
    pub name: &'a str,
    pub first: u64,
    pub last: u64,
    pub attributes: u64,
    pub kind: [u8; 16],
    pub unique: [u8; 16],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Metadata<'a> {
    pub lun: u8,
    pub block_bytes: u32,
    pub blocks: u64,
    pub entry_count: u32,
    pub entry_array_crc32: u32,
    pub usable_first: u64,
    pub usable_last: u64,
    pub disk: [u8; 16],
    pub partitions: &'a [Partition<'a>],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Lun,
    Geometry,
    Entries,
    Usable,
    Disk,
    Partitions,
    Partition(usize),
    Alias,
}
/// A pure policy match. This is explicitly NOT an ownership/provenance receipt. It names the matched handset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Validated(usize);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub lun: u8,
    pub first: u64,
    pub blocks: u64,
    pub bytes: u64,
}
pub const PARTITIONS: [Partition<'static>; 5] = [
    Partition {
        name: "ALIGN_TO_128K_2",
        first: 6,
        last: 31,
        attributes: 0x1000000000000000,
        kind: [0xb7, 0xa3, 0x91, 0x68, 0xcc, 0x0c, 0x05, 0x47, 0xbb, 0x53, 0x26, 0x73, 0xca, 0xc1, 0x93, 0xbd],
        unique: [0x59, 0x4f, 0x43, 0x08, 0x81, 0x36, 0x0e, 0xc8, 0x49, 0x1d, 0x2c, 0xc4, 0x32, 0x10, 0xad, 0xd2],
    },
    Partition {
        name: "modemst1",
        first: 32,
        last: 543,
        attributes: 0x0000000000000000,
        kind: [0xaf, 0xad, 0xbe, 0xeb, 0xc9, 0x22, 0x3b, 0xe3, 0x8f, 0x5d, 0x0e, 0x81, 0x68, 0x6a, 0x68, 0xcb],
        unique: [0xb6, 0xae, 0x1f, 0x8d, 0x74, 0x86, 0xa8, 0xa0, 0x5b, 0xdf, 0xd4, 0x66, 0x93, 0x6f, 0x5c, 0x9d],
    },
    Partition {
        name: "modemst2",
        first: 544,
        last: 1055,
        attributes: 0x0000000000000000,
        kind: [0x1f, 0x8b, 0x28, 0x0a, 0xc9, 0x22, 0x3b, 0xe3, 0x8f, 0x5d, 0x0e, 0x81, 0x68, 0x6a, 0x68, 0xcb],
        unique: [0x70, 0x59, 0x35, 0xc1, 0x61, 0xda, 0x05, 0x83, 0xae, 0xa2, 0xdf, 0x19, 0x3f, 0x53, 0xda, 0xae],
    },
    Partition {
        name: "fsg",
        first: 1056,
        last: 1567,
        attributes: 0x1000000000000000,
        kind: [0xe2, 0xf8, 0x8f, 0x63, 0xc9, 0x22, 0x3b, 0xe3, 0x8f, 0x5d, 0x0e, 0x81, 0x68, 0x6a, 0x68, 0xcb],
        unique: [0xe7, 0xdf, 0x15, 0x8c, 0x8e, 0x5d, 0x6b, 0x83, 0x48, 0xc5, 0x98, 0x35, 0xbc, 0x98, 0x54, 0xb3],
    },
    Partition {
        name: "fsc",
        first: 1568,
        last: 1599,
        attributes: 0x0000000000000000,
        kind: [0x16, 0x0a, 0xb9, 0x57, 0xc9, 0x22, 0x3b, 0xe3, 0x8f, 0x5d, 0x0e, 0x81, 0x68, 0x6a, 0x68, 0xcb],
        unique: [0xac, 0xa3, 0xe1, 0x34, 0x5b, 0x92, 0xf4, 0x2c, 0x02, 0xd1, 0xbe, 0x72, 0xa5, 0x36, 0x88, 0xcf],
    },
];
pub const CAPTURED: Metadata<'static> = Metadata {
    lun: LUN,
    block_bytes: BLOCK_BYTES,
    blocks: 8192,
    entry_count: 32,
    entry_array_crc32: 0x8f7d11bd,
    usable_first: 6,
    usable_last: 8186,
    disk: [0x68, 0x6a, 0xa8, 0x2e, 0xc6, 0xa1, 0xf8, 0x4b, 0x9a, 0xcf, 0xf7, 0x9d, 0x8d, 0xb4, 0xd8, 0xc4],
    partitions: &PARTITIONS,
};
/// The OnePlus 6T (fajita, handset 26f89353) after its 11.1.2.2 update, read over its USB console by dwc3d's
/// nv-inventory check (results/oneplus-6t/port-20261112/console-7.log): the 6's layout, types and attributes, with
/// its own partition and disk GUIDs and so its own entry-array CRC.
pub const FAJITA_PARTITIONS: [Partition<'static>; 5] = [
    Partition { unique: [0x14, 0x5e, 0xbd, 0x1c, 0xa7, 0xaf, 0xfa, 0x8a, 0xde, 0x3a, 0x8a, 0xb8, 0x5b, 0x8a, 0x88, 0x4d], ..partition("ALIGN_TO_128K_2") },
    Partition { unique: [0x13, 0xd2, 0x47, 0xf7, 0xa7, 0x59, 0x00, 0x7e, 0xdc, 0x23, 0x3e, 0xcd, 0x70, 0x3b, 0xc2, 0x52], ..partition("modemst1") },
    Partition { unique: [0xaa, 0x26, 0x9b, 0x3c, 0xc0, 0x0a, 0xa5, 0xd2, 0x5e, 0x5c, 0x9d, 0xdc, 0xc6, 0x2e, 0x3b, 0x9a], ..partition("modemst2") },
    Partition { unique: [0xa9, 0x70, 0x3d, 0xb8, 0x5e, 0x4b, 0x31, 0x9d, 0xec, 0xe5, 0x7f, 0x80, 0x55, 0x78, 0x3b, 0x9e], ..partition("fsg") },
    Partition { unique: [0xc9, 0xfd, 0xef, 0x35, 0xcf, 0x98, 0xe3, 0xd0, 0x69, 0x94, 0x7d, 0x7b, 0xff, 0x77, 0x05, 0x95], ..partition("fsc") },
];
pub const FAJITA_CAPTURED: Metadata<'static> = Metadata {
    entry_array_crc32: 0x25551fbd,
    disk: [0xf5, 0x94, 0x97, 0x9c, 0x51, 0x7c, 0x75, 0xc2, 0xb0, 0x97, 0xcd, 0xdd, 0x21, 0x7b, 0x41, 0x4c],
    partitions: &FAJITA_PARTITIONS,
    ..CAPTURED
};
/// Every handset whose NV partitions this policy admits, told apart by disk GUID: the OnePlus 6 (CAPTURED), the 6T.
pub const HANDSETS: [Metadata<'static>; 2] = [CAPTURED, FAJITA_CAPTURED];
const fn partition(name: &str) -> Partition<'static> {
    let mut i = 0;
    while i < PARTITIONS.len() {
        if PARTITIONS[i].name.len() == name.len() && const_eq(PARTITIONS[i].name.as_bytes(), name.as_bytes()) {
            return PARTITIONS[i];
        }
        i += 1;
    }
    panic!("no such partition")
}
const fn const_eq(a: &[u8], b: &[u8]) -> bool {
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
pub fn validate(m: &Metadata<'_>) -> core::result::Result<Validated, Refusal> {
    if m.lun != LUN {
        return Err(Refusal::Lun);
    }
    // The handset whose disk GUID this is; any other disk is checked against the 6's, and refused at Disk at the latest.
    let index = HANDSETS.iter().position(|h| h.disk == m.disk).unwrap_or(0);
    let expected = &HANDSETS[index];
    if m.block_bytes != expected.block_bytes || m.blocks != expected.blocks {
        return Err(Refusal::Geometry);
    }
    if m.entry_count != expected.entry_count || m.entry_array_crc32 != expected.entry_array_crc32 {
        return Err(Refusal::Entries);
    }
    if m.usable_first != expected.usable_first || m.usable_last != expected.usable_last {
        return Err(Refusal::Usable);
    }
    if m.disk != expected.disk {
        return Err(Refusal::Disk);
    }
    if m.partitions.len() != expected.partitions.len() {
        return Err(Refusal::Partitions);
    }
    for (i, (a, b)) in m.partitions.iter().zip(expected.partitions.iter()).enumerate() {
        if a != b {
            return Err(Refusal::Partition(i));
        }
    }
    Ok(Validated(index))
}
impl Validated {
    pub fn span(self, path: Path) -> Span {
        let p = HANDSETS[self.0].partitions[path.index() + 1];
        let blocks = p.last - p.first + 1;
        Span { lun: LUN, first: p.first, blocks, bytes: blocks * u64::from(BLOCK_BYTES) }
    }
    pub fn partition(self, path: Path) -> &'static str {
        HANDSETS[self.0].partitions[path.index() + 1].name
    }
    /// Exact sourced RMTFS aliases only; OEM backup names never fall through.
    pub fn alias(self, name: &[u8]) -> core::result::Result<Path, Refusal> {
        Path::parse(name).ok_or(Refusal::Alias)
    }
}
