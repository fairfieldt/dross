//! Fixed read-only Cold5 descriptor snapshot, little-endian version1.
pub const DISCOVER: u64 = 0;
pub const SNAPSHOT_BYTES: u64 = 4096;
pub const MAGIC: &[u8; 4] = b"TCH1";
pub const VERSION: u32 = 1;
/// Three query/control/data descriptors. Each row: presence count at0,
/// structure length LE16 at2, presence35B at4, structure512B at40.
pub const DESCRIPTORS: usize = 80;
pub const DESCRIPTOR_BYTES: usize = 552;
