//! The bytes a controller and device read: UTP transfer request descriptors, physical region descriptors, and UPIUs.
//! UTRDs and PRDs are little-endian, UPIUs big-endian. Layouts: JEDEC UFS and UFSHCI; Linux include/ufs/ufshci.h, ufs.h.

pub const UPIU_BYTES: usize = 32;

pub const NOP_OUT: u8 = 0x00;
pub const COMMAND: u8 = 0x01;
pub const QUERY_REQUEST: u8 = 0x16;
pub const NOP_IN: u8 = 0x20;
pub const RESPONSE: u8 = 0x21;
pub const QUERY_RESPONSE: u8 = 0x36;

pub const FLAG_WRITE: u8 = 0x20;
pub const FLAG_READ: u8 = 0x40;
/// In a response: fewer bytes moved than expected, or more.
pub const FLAG_UNDERFLOW: u8 = 0x20;
pub const FLAG_OVERFLOW: u8 = 0x40;

pub const QUERY_READ: u8 = 0x01;
pub const QUERY_WRITE: u8 = 0x81;
pub const OP_READ_DESCRIPTOR: u8 = 0x01;
pub const OP_READ_FLAG: u8 = 0x05;
pub const OP_SET_FLAG: u8 = 0x06;

pub const FLAG_DEVICE_INIT: u8 = 0x01;
/// fPowerOnWPEn: a unit with bLUWriteProtect 1 is write-protected while this is set (until power cycle).
pub const FLAG_POWER_ON_WP: u8 = 0x03;
pub const DESCRIPTOR_DEVICE: u8 = 0x00;
pub const DESCRIPTOR_UNIT: u8 = 0x02;
pub const DESCRIPTOR_MAX_BYTES: u16 = 255;

/// Which way a command's data goes, from the host's side, with a UTRD's encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    None = 0,
    ToDevice = 1,
    FromDevice = 2,
}

pub fn nop_out(tag: u8) -> [u8; UPIU_BYTES] {
    let mut upiu = [0; UPIU_BYTES];
    upiu[0] = NOP_OUT;
    upiu[3] = tag;
    upiu
}

/// A SCSI command. `expected` is the data length the device should move, not the padded one in the PRDT.
pub fn command(tag: u8, lun: u8, direction: Direction, expected: u32, cdb: &[u8; 16]) -> [u8; UPIU_BYTES] {
    let mut upiu = [0; UPIU_BYTES];
    upiu[0] = COMMAND;
    upiu[1] = match direction {
        Direction::None => 0,
        Direction::ToDevice => FLAG_WRITE,
        Direction::FromDevice => FLAG_READ,
    };
    upiu[2] = lun;
    upiu[3] = tag;
    upiu[12..16].copy_from_slice(&expected.to_be_bytes());
    upiu[16..32].copy_from_slice(cdb);
    upiu
}

/// A query with no data segment: nothing this driver asks carries one.
pub fn query(tag: u8, function: u8, opcode: u8, idn: u8, index: u8, length: u16) -> [u8; UPIU_BYTES] {
    let mut upiu = [0; UPIU_BYTES];
    upiu[0] = QUERY_REQUEST;
    upiu[3] = tag;
    upiu[5] = function;
    upiu[12] = opcode;
    upiu[13] = idn;
    upiu[14] = index;
    upiu[18..20].copy_from_slice(&length.to_be_bytes());
    upiu
}

/// A transfer request descriptor for a command descriptor at `base`, in which the response and PRDT are at these byte
/// offsets. OCS starts as "invalid": the controller writes the real one when finished.
pub fn utrd(direction: Direction, base: u64, response_at: usize, response_bytes: usize, prdt_at: usize, entries: u16) -> [u8; 32] {
    const STORAGE: u32 = 1 << 28;
    let mut descriptor = [0; 32];
    descriptor[0..4].copy_from_slice(&(STORAGE | (direction as u32) << 25).to_le_bytes());
    descriptor[8..12].copy_from_slice(&(OCS_INVALID as u32).to_le_bytes());
    descriptor[16..24].copy_from_slice(&base.to_le_bytes());
    descriptor[24..26].copy_from_slice(&((response_bytes >> 2) as u16).to_le_bytes());
    descriptor[26..28].copy_from_slice(&((response_at >> 2) as u16).to_le_bytes());
    descriptor[28..30].copy_from_slice(&entries.to_le_bytes());
    descriptor[30..32].copy_from_slice(&((prdt_at >> 2) as u16).to_le_bytes());
    descriptor
}

pub const OCS_INVALID: u8 = 0x0f;
pub const OCS_FATAL: u8 = 0x07;
pub const OCS_DEVICE_FATAL: u8 = 0x08;

pub const PRD_BYTES: usize = 16;
/// The most one physical region descriptor can carry.
pub const PRD_MAX: usize = 256 << 10;

/// One physical region descriptor. The count is stored less one, and regions are whole 32-bit words.
pub fn prd(address: u64, bytes: u32) -> [u8; PRD_BYTES] {
    let mut entry = [0; PRD_BYTES];
    entry[0..8].copy_from_slice(&address.to_le_bytes());
    entry[12..16].copy_from_slice(&(bytes - 1).to_le_bytes());
    entry
}
