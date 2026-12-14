//! The one-shot C1MSX CMS-memory capture handed from atad to cms-save.

/// The fitted 128 MiB begins at zero; the CPU-visible 112 MiB ends here. The remaining 16 MiB is where this
/// machine's Transmeta CMS reserves its translation memory (vaio/HARDWARE.md, "Memory map").
pub const SOURCE: u64 = 0x0700_0000;
pub const BYTES: usize = 16 << 20;

pub const MAGIC: [u8; 4] = *b"CMA1";
pub const MESSAGE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub valid: bool,
    pub host_command: u16,
    pub host_status: u16,
    pub top_of_memory: u16,
    pub ide_status_before: u16,
    pub ide_status_after: u16,
    pub host_revision: u8,
    pub sm_ram_control: u8,
    pub extended_sm_ram_control: u8,
    pub bus_master_before: u8,
    pub bus_master_after: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub status: i32,
    pub bytes: u32,
    pub source: u64,
    pub scratch_lba: u64,
    pub zero: u32,
    pub ff: u32,
    pub fnv1a: u32,
    pub chunks: u32,
    pub evidence: Evidence,
}

impl Message {
    pub fn encode(self) -> [u8; MESSAGE_BYTES] {
        let mut out = [0u8; MESSAGE_BYTES];
        out[..4].copy_from_slice(&MAGIC);
        out[4..8].copy_from_slice(&self.status.to_le_bytes());
        out[8..12].copy_from_slice(&self.bytes.to_le_bytes());
        out[16..24].copy_from_slice(&self.source.to_le_bytes());
        out[24..32].copy_from_slice(&self.scratch_lba.to_le_bytes());
        out[32..36].copy_from_slice(&self.zero.to_le_bytes());
        out[36..40].copy_from_slice(&self.ff.to_le_bytes());
        out[40..44].copy_from_slice(&self.fnv1a.to_le_bytes());
        out[44..48].copy_from_slice(&self.chunks.to_le_bytes());
        out[48..50].copy_from_slice(&self.evidence.host_command.to_le_bytes());
        out[50..52].copy_from_slice(&self.evidence.host_status.to_le_bytes());
        out[52..54].copy_from_slice(&self.evidence.top_of_memory.to_le_bytes());
        out[54..56].copy_from_slice(&self.evidence.ide_status_before.to_le_bytes());
        out[56..58].copy_from_slice(&self.evidence.ide_status_after.to_le_bytes());
        out[58] = self.evidence.host_revision;
        out[59] = self.evidence.sm_ram_control;
        out[60] = self.evidence.extended_sm_ram_control;
        out[61] = self.evidence.bus_master_before;
        out[62] = self.evidence.bus_master_after;
        out[63] = u8::from(self.evidence.valid);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != MESSAGE_BYTES || bytes[..4] != MAGIC || bytes[12..16] != [0; 4] || bytes[63] > 1 {
            return None;
        }
        Some(Self {
            status: i32::from_le_bytes(bytes[4..8].try_into().ok()?),
            bytes: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            source: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            scratch_lba: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
            zero: u32::from_le_bytes(bytes[32..36].try_into().ok()?),
            ff: u32::from_le_bytes(bytes[36..40].try_into().ok()?),
            fnv1a: u32::from_le_bytes(bytes[40..44].try_into().ok()?),
            chunks: u32::from_le_bytes(bytes[44..48].try_into().ok()?),
            evidence: Evidence {
                valid: bytes[63] != 0,
                host_command: u16::from_le_bytes(bytes[48..50].try_into().ok()?),
                host_status: u16::from_le_bytes(bytes[50..52].try_into().ok()?),
                top_of_memory: u16::from_le_bytes(bytes[52..54].try_into().ok()?),
                ide_status_before: u16::from_le_bytes(bytes[54..56].try_into().ok()?),
                ide_status_after: u16::from_le_bytes(bytes[56..58].try_into().ok()?),
                host_revision: bytes[58],
                sm_ram_control: bytes[59],
                extended_sm_ram_control: bytes[60],
                bus_master_before: bytes[61],
                bus_master_after: bytes[62],
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_round_trip_and_reserved_bytes() {
        let message = Message {
            status: -5,
            bytes: BYTES as u32,
            source: SOURCE,
            scratch_lba: 0x950_e4d1,
            zero: 17,
            ff: 23,
            fnv1a: 0x1234_5678,
            chunks: 129,
            evidence: Evidence {
                valid: true,
                host_command: 6,
                host_status: 0x200,
                top_of_memory: 0x700,
                ide_status_before: 0x280,
                ide_status_after: 0x2280,
                host_revision: 3,
                sm_ram_control: 0x1a,
                extended_sm_ram_control: 0xbf,
                bus_master_before: 0x60,
                bus_master_after: 0x64,
            },
        };
        let encoded = message.encode();
        assert_eq!(Message::decode(&encoded), Some(message));
        assert_eq!(&encoded[12..16], &[0; 4]);
        let mut bad = encoded;
        bad[12] = 1;
        assert_eq!(Message::decode(&bad), None);
        let mut bad = encoded;
        bad[63] = 2;
        assert_eq!(Message::decode(&bad), None);
    }
}
