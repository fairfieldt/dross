//! Cached private health only. No command authorizes hardware access or resume.
pub const QUERY: &[u8; 8] = b"DPK1GET\n";
pub const STORAGE_READY: &[u8] = b"deck-park storage-ready\n";
pub const LEN: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Health {
    pub parked: u32,
    pub failed: u32,
    pub unsupported: u32,
    pub error: u32,
    pub completed_us: u64,
}
impl Health {
    pub fn storage_ready(self) -> bool {
        self.parked == crate::NVME_MASK | crate::SD_MASK && self.failed == 0 && self.error == 0
    }
    pub fn encode(self) -> [u8; LEN] {
        let mut bytes = [0; LEN];
        bytes[..4].copy_from_slice(b"DPK1");
        bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
        bytes[6..8].copy_from_slice(&(LEN as u16).to_le_bytes());
        bytes[8..12].copy_from_slice(&self.parked.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.failed.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.unsupported.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.error.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.completed_us.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != LEN || &bytes[..4] != b"DPK1" || bytes[4..8] != [1, 0, 32, 0] {
            return None;
        }
        Some(Self {
            parked: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            failed: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            unsupported: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            error: u32::from_le_bytes(bytes[20..24].try_into().ok()?),
            completed_us: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
        })
    }
    /// Parsing/querying a frozen owner is a pure cached operation.
    pub fn reply(self, request: &[u8]) -> Option<[u8; LEN]> {
        if request == QUERY {
            Some(self.encode())
        } else {
            None
        }
    }
}
