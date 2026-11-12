//! Fixed Cold5 descriptor and semantic reporting records, little-endian version1.
pub const DISCOVER: u64 = 0;
pub const SNAPSHOT_BYTES: u64 = 4096;
pub const MAGIC: &[u8; 4] = b"TCH1";
pub const VERSION: u32 = 1;
/// Three query/control/data descriptors. Each row: presence count at0,
/// structure length LE16 at2, presence35B at4, structure512B at40.
pub const DESCRIPTORS: usize = 80;
pub const DESCRIPTOR_BYTES: usize = 552;

/// One-shot F01 normal/configured operation, returning a complete seed frame.
pub const CONFIGURE: u64 = 1;
/// Bounded status/report polling; NoFrame differs from a complete empty frame.
pub const POLL: u64 = 2;
pub const CONFIGURED_MAGIC: &[u8; 4] = b"TCC1";
pub const POLL_MAGIC: &[u8; 4] = b"TCF1";
pub const NO_FRAME: u8 = 0;
pub const FRAME: u8 = 1;
// Reporting records: version4,epoch8,time16,maxX24,maxY26,status28,
// seed29,kind30,count31; ten8-byte contacts start32 (id,pressure,xLE,yLE,0,0).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    pub id: u8,
    pub pressure: u8,
    pub x: u16,
    pub y: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contacts {
    pub count: u8,
    pub slots: [Contact; 10],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub epoch: u64,
    pub time_ns: u64,
    pub status: u8,
    pub seed: bool,
    pub frame: Option<Contacts>,
}
impl Report {
    pub fn decode(bytes: &[u8], operation: u64) -> Result<Self, crate::Error> {
        let bad = crate::Error::InvalidArgs;
        if bytes.len() != SNAPSHOT_BYTES as usize || !matches!(operation, CONFIGURE | POLL) {
            return Err(bad);
        }
        let expected = if operation == CONFIGURE {
            CONFIGURED_MAGIC
        } else {
            POLL_MAGIC
        };
        if &bytes[..4] != expected || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != VERSION
        {
            return Err(bad);
        }
        let epoch = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let time_ns = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        if epoch == 0
            || time_ns == 0
            || bytes[24..28] != [0x37, 4, 0xe7, 8]
            || bytes[28] & 0xc0 != 0
            || bytes[28] & 15 > 1
            || bytes[29] != u8::from(operation == CONFIGURE)
            || bytes[30] > FRAME
            || bytes[31] > 10
            || bytes[30] == NO_FRAME && bytes[31] != 0
            || operation == CONFIGURE && bytes[30] != FRAME
        {
            return Err(bad);
        }
        let mut slots = [Contact::default(); 10];
        let mut ids = 0u16;
        for (i, slot) in slots.iter_mut().enumerate().take(bytes[31] as usize) {
            let at = 32 + i * 8;
            let id = bytes[at];
            let x = u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]);
            let y = u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]);
            if id >= 10
                || ids & (1 << id) != 0
                || x > 1079
                || y > 2279
                || bytes[at + 6..at + 8] != [0, 0]
            {
                return Err(bad);
            }
            ids |= 1 << id;
            *slot = Contact {
                id,
                pressure: bytes[at + 1],
                x,
                y,
            };
        }
        if bytes[32 + usize::from(bytes[31]) * 8..]
            .iter()
            .any(|v| *v != 0)
        {
            return Err(bad);
        }
        Ok(Self {
            epoch,
            time_ns,
            status: bytes[28],
            seed: bytes[29] != 0,
            frame: if bytes[30] == FRAME {
                Some(Contacts {
                    count: bytes[31],
                    slots,
                })
            } else {
                None
            },
        })
    }
}
