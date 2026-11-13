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
/// The sensor maxima a report may carry: the OnePlus 6's 1080x2280 panel and
/// the 6T's 1080x2340 (qcom_geni::rmi4::reporting::PANELS).
pub const PANELS: [(u16, u16); 2] = [(1079, 2279), (1079, 2339)];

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
    /// The sensor's maximum x and y, one of PANELS; contacts lie within them.
    pub max_x: u16,
    pub max_y: u16,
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
        let max_x = u16::from_le_bytes([bytes[24], bytes[25]]);
        let max_y = u16::from_le_bytes([bytes[26], bytes[27]]);
        if epoch == 0
            || time_ns == 0
            || !PANELS.contains(&(max_x, max_y))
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
                || x > max_x
                || y > max_y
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
            max_x,
            max_y,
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
