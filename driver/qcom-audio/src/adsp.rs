// SPDX-License-Identifier: GPL-2.0-only
//! Pure fixed-board ADSP image admission. No power, PAS, SMEM or memory writes.
//!
//! Exact OxygenOS11.1.2.2 metadata/segment geometry is recorded in
//! results/oneplus-6/port-20261111/audio/adsp-static-metadata.json. Image hashes
//! are checked separately against the public OTA; this is not authentication.
use qcom_mdt::{Error, Image, Plan, Program, Region, Result};

pub const PAS: u64 = 1;
pub const REGION: Region = Region { base: 0x8c500000, size: 0x1a00000 };
pub const METADATA_BYTES: usize = 7452;
pub const AOP_PACKET_BYTES: usize = 96;
pub const AOP_ON: &[u8] = b"{class: image, res: load_state, name: adsp, val: on}";

/// R11 peripheral-loader.c: pil_notify_aop, MAX_LEN=96. Only the shared AOP
/// broker may send this packet, before the actual ADSP proxy power/PAS session.
/// This helper grants neither mailbox ownership nor proof that AOP ACKed it.
pub fn aop_on_packet() -> [u8; AOP_PACKET_BYTES] {
    let mut bytes = [0; AOP_PACKET_BYTES];
    bytes[..AOP_ON.len()].copy_from_slice(AOP_ON);
    bytes
}

#[derive(Clone, Copy)]
struct Load {
    address: u32,
    offset: u32,
    files: u32,
    memory: u32,
    flags: u32,
    alignment: u32,
}
const LOADS: [Load; 13] = [
    Load { address: 0x8c500000, offset: 0x3000, files: 8408, memory: 12288, flags: 0x8000005, alignment: 0x100000 },
    Load { address: 0x8c503000, offset: 0x6000, files: 120932, memory: 122880, flags: 0x8000007, alignment: 4096 },
    Load { address: 0x8c521000, offset: 0x24000, files: 1849248, memory: 1851392, flags: 0x8000005, alignment: 4096 },
    Load { address: 0x8c6e5000, offset: 0x1e8000, files: 1144444, memory: 3850240, flags: 0x8000006, alignment: 4096 },
    Load { address: 0x8ca91000, offset: 0x300000, files: 2880, memory: 4096, flags: 0x8000006, alignment: 4096 },
    Load { address: 0x8ca92000, offset: 0x301000, files: 34096, memory: 36864, flags: 0x8000004, alignment: 4096 },
    Load { address: 0x8ca9b000, offset: 0x30a000, files: 313984, memory: 313984, flags: 0x8000004, alignment: 4096 },
    Load { address: 0x8cae8000, offset: 0x357000, files: 84, memory: 84, flags: 0x8000004, alignment: 4096 },
    Load { address: 0x8cb00000, offset: 0x358000, files: 7131580, memory: 7135232, flags: 0x8000005, alignment: 4096 },
    Load { address: 0x8d1ce000, offset: 0xa26000, files: 314312, memory: 10547200, flags: 0x8000006, alignment: 4096 },
    Load { address: 0x8dbdd000, offset: 0xa73000, files: 2896, memory: 4096, flags: 0x8000006, alignment: 4096 },
    Load { address: 0x8dbde000, offset: 0xa74000, files: 167848, memory: 167936, flags: 0x8000004, alignment: 4096 },
    Load { address: 0x8dc08000, offset: 0xa9d000, files: 0, memory: 3112960, flags: 0x8000004, alignment: 4096 },
];

pub struct Firmware {
    plan: Plan,
}
impl Firmware {
    /// Uses the shared MDT parser and exact board envelope; split blobs are
    /// indexed by ELF program-header number, not by compacted PT_LOAD ordinal.
    /// Zero-file b14 is pure BSS and must never request a nonexistent .b14 file.
    pub fn parse<'a>(metadata: &[u8], split: impl FnMut(u16) -> Option<&'a [u8]>) -> Result<Self> {
        if metadata.len() != METADATA_BYTES
            || metadata.get(16..20) != Some(&[2, 0, 164, 0])
            || metadata.get(24..28) != Some(&(REGION.base as u32).to_le_bytes())
        {
            return Err(Error::Unsupported);
        }
        let image = Image::parse(metadata)?;
        let p = image.programs();
        if !image.is_split()
            || p.len() != 15
            || p[0]
                != (Program {
                    index: 0,
                    kind: 0,
                    offset: 0,
                    address: 0,
                    files: 532,
                    memory: 0,
                    flags: 0x7000000,
                    alignment: 0,
                })
            || p[1]
                != (Program {
                    index: 1,
                    kind: 0,
                    offset: 0x1000,
                    address: 0x8df00000,
                    files: 6920,
                    memory: 8192,
                    flags: 0x2200000,
                    alignment: 4096,
                })
        {
            return Err(Error::Unsupported);
        }
        for (n, load) in LOADS.iter().enumerate() {
            if p[n + 2]
                != (Program {
                    index: (n + 2) as u16,
                    kind: 1,
                    offset: load.offset,
                    address: load.address,
                    files: load.files,
                    memory: load.memory,
                    flags: load.flags,
                    alignment: load.alignment,
                })
            {
                return Err(Error::Unsupported);
            }
        }
        let plan = image.plan(REGION, split)?;
        if plan.region != REGION
            || plan.relocation_base != REGION.base
            || plan.footprint != REGION.size
            || !plan.relocatable
            || plan.metadata != metadata
            || plan.segments.len() != LOADS.len()
        {
            return Err(Error::Outside);
        }
        Ok(Self { plan })
    }
    /// This immutable plan is not a write/reset receipt. Native staging must
    /// separately retain actual PAS1 quiescence, power, allocator and recovery
    /// custody before touching any byte in the reservation.
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
}
