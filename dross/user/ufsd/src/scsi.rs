//! The SCSI commands the block protocol needs, and sense data. A CDB is always the 16 bytes a command UPIU holds.

pub const TEST_UNIT_READY: u8 = 0x00;
pub const REQUEST_SENSE: u8 = 0x03;
pub const INQUIRY: u8 = 0x12;
pub const READ_CAPACITY_10: u8 = 0x25;
pub const READ_10: u8 = 0x28;
pub const WRITE_10: u8 = 0x2a;
pub const SYNCHRONIZE_CACHE_10: u8 = 0x35;
pub const REPORT_LUNS: u8 = 0xa0;

pub const GOOD: u8 = 0x00;
pub const CHECK_CONDITION: u8 = 0x02;

pub const NOT_READY: u8 = 0x2;
pub const UNIT_ATTENTION: u8 = 0x6;

pub const INQUIRY_BYTES: u8 = 36;
pub const SENSE_BYTES: u8 = 18;
pub const CAPACITY_BYTES: usize = 8;
/// A header and 32 logical units, all a UFS device can report.
pub const REPORT_LUNS_BYTES: u32 = 8 + 32 * 8;

pub type Cdb = [u8; 16];

pub fn test_unit_ready() -> Cdb {
    [0; 16]
}

pub fn request_sense() -> Cdb {
    let mut cdb = [0; 16];
    cdb[0] = REQUEST_SENSE;
    cdb[4] = SENSE_BYTES;
    cdb
}

pub fn inquiry() -> Cdb {
    let mut cdb = [0; 16];
    cdb[0] = INQUIRY;
    cdb[4] = INQUIRY_BYTES;
    cdb
}

pub fn read_capacity() -> Cdb {
    let mut cdb = [0; 16];
    cdb[0] = READ_CAPACITY_10;
    cdb
}

pub fn report_luns() -> Cdb {
    let mut cdb = [0; 16];
    cdb[0] = REPORT_LUNS;
    cdb[6..10].copy_from_slice(&REPORT_LUNS_BYTES.to_be_bytes());
    cdb
}

/// READ (10) or WRITE (10). None if the address or length doesn't fit, never truncated.
pub fn read_write_10(opcode: u8, lba: u64, count: u32) -> Option<Cdb> {
    let lba = u32::try_from(lba).ok()?;
    let count = u16::try_from(count).ok()?;
    let mut cdb = [0; 16];
    cdb[0] = opcode;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&count.to_be_bytes());
    Some(cdb)
}

/// The whole logical unit, IMMED clear: it answers when the data is stable.
pub fn synchronize_cache() -> Cdb {
    let mut cdb = [0; 16];
    cdb[0] = SYNCHRONIZE_CACHE_10;
    cdb
}

/// The block address and count a READ (10) or WRITE (10) really carries.
pub fn decode_read_write_10(cdb: &Cdb) -> (u64, u32) {
    (u32::from_be_bytes(cdb[2..6].try_into().unwrap()) as u64, u16::from_be_bytes(cdb[7..9].try_into().unwrap()) as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sense {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
}

impl Sense {
    /// Fixed (0x70, 0x71) or descriptor (0x72, 0x73) format.
    pub fn parse(bytes: &[u8]) -> Option<Sense> {
        match bytes.first()? & 0x7f {
            0x70 | 0x71 if bytes.len() >= 14 => Some(Sense { key: bytes[2] & 0xf, asc: bytes[12], ascq: bytes[13] }),
            0x72 | 0x73 if bytes.len() >= 4 => Some(Sense { key: bytes[1] & 0xf, asc: bytes[2], ascq: bytes[3] }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_write_10_never_truncates() {
        assert_eq!(read_write_10(READ_10, 1 << 32, 1), None);
        assert_eq!(read_write_10(WRITE_10, 0, 1 << 16), None);
        let cdb = read_write_10(WRITE_10, 0x1234_5678, 0x9abc).unwrap();
        assert_eq!(cdb[..10], [WRITE_10, 0, 0x12, 0x34, 0x56, 0x78, 0, 0x9a, 0xbc, 0]);
        assert_eq!(decode_read_write_10(&cdb), (0x1234_5678, 0x9abc));
    }

    #[test]
    fn sense_formats() {
        let mut fixed = [0; 18];
        fixed[0] = 0xf0;
        fixed[2] = 0x06;
        fixed[12] = 0x29;
        assert_eq!(Sense::parse(&fixed), Some(Sense { key: 6, asc: 0x29, ascq: 0 }));
        assert_eq!(Sense::parse(&[0x72, 0x05, 0x24, 0x01]), Some(Sense { key: 5, asc: 0x24, ascq: 1 }));
        assert_eq!(Sense::parse(&[0x70, 0, 0]), None);
        assert_eq!(Sense::parse(&[0, 0, 0, 0]), None);
        assert_eq!(Sense::parse(&[]), None);
    }
}
