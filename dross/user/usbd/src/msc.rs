//! Mass storage commands as bytes, for the OHCI engine's disks: bulk-only transport's wrappers (USB Mass Storage
//! Class Bulk-Only Transport 1.0), control/bulk transport with UFI commands (CB, for the VAIO's Memory Stick reader),
//! and the SCSI commands both carry. Linux's drivers/usb/storage (transport.c, protocol.c, unusual_devs.h) is what
//! this follows where the specifications leave a choice.
use alloc::vec::Vec;

pub const CBW_SIGNATURE: u32 = 0x4342_5355;
pub const CSW_SIGNATURE: u32 = 0x5342_5355;
pub const CBW_LEN: usize = 31;
pub const CSW_LEN: usize = 13;

/// How a disk takes commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// Bulk-only: a command block wrapper out, data, a status wrapper in.
    BulkOnly,
    /// Control/bulk: the command as a class request on the control pipe (ADSC), data on bulk, no status phase.
    /// UFI commands, 12 bytes.
    ControlBulkUfi,
}

/// A mass storage interface this driver can use, from its class triple, or from the device's IDs where Linux's
/// unusual_devs.h overrides what the device says. Only LUN 0 is ever used, which is what `US_FL_SINGLE_LUN` asks.
pub fn transport(vendor: u16, product: u16, class: u8, subclass: u8, protocol: u8) -> Option<Transport> {
    // UNUSUAL_DEV(0x054c, 0x0069, 0x0000, 0x9999, "Sony", "Memorystick MSC-U03", USB_SC_UFI, USB_PR_CB, NULL,
    // US_FL_SINGLE_LUN): the C1MSX's built-in Memory Stick reader.
    if (vendor, product) == (0x054c, 0x0069) && class == 8 {
        return Some(Transport::ControlBulkUfi);
    }
    match (class, subclass, protocol) {
        // SCSI transparent over bulk-only.
        (8, 6, 0x50) => Some(Transport::BulkOnly),
        // UFI over CB (protocol 1, CBI, is driven as CB: its interrupt status is not needed, as Linux's CB shows).
        (8, 4, 0 | 1) => Some(Transport::ControlBulkUfi),
        _ => None,
    }
}

/// A command block wrapper for LUN 0.
pub fn cbw(tag: u32, length: u32, input: bool, cdb: &[u8]) -> Option<[u8; CBW_LEN]> {
    if cdb.is_empty() || cdb.len() > 16 {
        return None;
    }
    let mut w = [0u8; CBW_LEN];
    w[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
    w[4..8].copy_from_slice(&tag.to_le_bytes());
    w[8..12].copy_from_slice(&length.to_le_bytes());
    w[12] = if length > 0 && input { 0x80 } else { 0 };
    w[14] = cdb.len() as u8;
    w[15..15 + cdb.len()].copy_from_slice(cdb);
    Some(w)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Passed, with this many bytes not moved.
    Passed(u32),
    /// The disk failed the command: REQUEST SENSE says why.
    Failed(u32),
    /// Phase error, or a wrapper that doesn't answer the command: reset recovery.
    Invalid,
}

/// A command status wrapper, as the answer to the command tagged `tag` that asked for `length` bytes.
pub fn csw(bytes: &[u8], tag: u32, length: u32) -> Status {
    if bytes.len() < CSW_LEN
        || u32::from_le_bytes(bytes[0..4].try_into().unwrap()) != CSW_SIGNATURE
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != tag
    {
        return Status::Invalid;
    }
    let residue = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if residue > length {
        return Status::Invalid;
    }
    match bytes[12] {
        0 => Status::Passed(residue),
        1 => Status::Failed(residue),
        _ => Status::Invalid,
    }
}

/// The setup packet of an ADSC request (CBI 1.0 2.4.3.1): the command, `length` bytes, to interface `interface`.
pub fn adsc(interface: u8, length: u16) -> [u8; 8] {
    let [lo, hi] = length.to_le_bytes();
    [0x21, 0, 0, 0, interface, 0, lo, hi]
}

/// A command as a UFI device takes it (Linux `usb_stor_ufi_command`): 12 bytes, and the fixed allocation lengths
/// UFI devices answer with for INQUIRY (36), MODE SENSE (10) (8) and REQUEST SENSE (18).
pub fn ufi(cdb: &[u8]) -> Option<[u8; 12]> {
    if cdb.is_empty() || cdb.len() > 12 {
        return None;
    }
    let mut c = [0u8; 12];
    c[..cdb.len()].copy_from_slice(cdb);
    match c[0] {
        0x12 => c[4] = 36,
        0x5a => {
            c[7] = 0;
            c[8] = 8;
        }
        0x03 => c[4] = 18,
        _ => {}
    }
    Some(c)
}

/// The bytes a UFI command moves, which may differ from what was asked (`ufi`'s fixed lengths).
pub fn ufi_length(command: &[u8; 12], asked: usize) -> usize {
    match command[0] {
        0x12 => asked.min(36),
        0x5a => asked.min(8),
        0x03 => asked.min(18),
        _ => asked,
    }
}

/// CB has no status phase (Linux `usb_stor_CB_transport`), so the command's outcome is asked with REQUEST SENSE after
/// any command that didn't read data, or that failed (`usb_stor_invoke_transport`'s auto-sense). A data-in command
/// signals failure by stalling.
pub fn cb_needs_sense(input: bool, length: usize, failed: bool) -> bool {
    failed || !(input && length > 0)
}

/// A command passed if its sense says nothing went wrong: no sense key, or a recovered error.
pub fn sense_passed(sense: &[u8]) -> bool {
    sense.len() >= 3 && matches!(sense[2] & 0xf, 0 | 1)
}

/// CB's reset (Linux `usb_stor_CB_reset`): SEND DIAGNOSTIC with the self-test bit, padded with 0xff, through ADSC.
pub fn cb_reset() -> [u8; 12] {
    let mut c = [0xff; 12];
    c[0] = 0x1d;
    c[1] = 4;
    c
}

/// READ or WRITE of `count` blocks at `lba`: the 10-byte forms where they reach, else the 16-byte ones. UFI has only
/// the 10- and 12-byte forms; its disks are small enough for 10.
pub fn read_write(input: bool, lba: u64, count: u32) -> Vec<u8> {
    if lba + count as u64 <= u32::MAX as u64 && count <= u16::MAX as u32 {
        let (l, c) = ((lba as u32).to_be_bytes(), (count as u16).to_be_bytes());
        alloc::vec![if input { 0x28 } else { 0x2a }, 0, l[0], l[1], l[2], l[3], 0, c[0], c[1], 0]
    } else {
        let mut v = alloc::vec![if input { 0x88 } else { 0x8a }, 0];
        v.extend_from_slice(&lba.to_be_bytes());
        v.extend_from_slice(&count.to_be_bytes());
        v.extend_from_slice(&[0, 0]);
        v
    }
}

/// What READ CAPACITY (10) returned: (blocks, block size), or None if the disk is at least 2 TiB and READ CAPACITY
/// (16) must be asked.
pub fn capacity10(data: &[u8]) -> Option<(u64, u32)> {
    let last = u32::from_be_bytes(data.get(0..4)?.try_into().ok()?);
    let size = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
    (last != u32::MAX).then_some((last as u64 + 1, size))
}

pub fn capacity16(data: &[u8]) -> Option<(u64, u32)> {
    let last = u64::from_be_bytes(data.get(0..8)?.try_into().ok()?);
    let size = u32::from_be_bytes(data.get(8..12)?.try_into().ok()?);
    Some((last.checked_add(1)?, size))
}

/// The write cache enable bit of a MODE SENSE (6) answer's caching page (8).
pub fn write_cache(data: &[u8]) -> Option<bool> {
    let len = data.len().min(*data.first()? as usize + 1);
    let mut at = 4 + *data.get(3)? as usize;
    while at + 2 < len {
        if data[at] & 0x3f == 8 {
            return Some(data[at + 2] & 4 != 0);
        }
        at += 2 + data[at + 1] as usize;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_round_trip() {
        let w = cbw(7, 512, true, &[0x28, 0, 0, 0, 0, 1, 0, 0, 1, 0]).unwrap();
        assert_eq!(&w[0..4], b"USBC");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(w[8..12].try_into().unwrap()), 512);
        assert_eq!((w[12], w[13], w[14], w[15]), (0x80, 0, 10, 0x28));
        // No data: no direction.
        assert_eq!(cbw(8, 0, true, &[0; 6]).unwrap()[12], 0);
        assert!(cbw(1, 0, false, &[]).is_none() && cbw(1, 0, false, &[0; 17]).is_none());
        let mut s = [0u8; 13];
        s[0..4].copy_from_slice(b"USBS");
        s[4..8].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(csw(&s, 7, 512), Status::Passed(0));
        s[8..12].copy_from_slice(&12u32.to_le_bytes());
        s[12] = 1;
        assert_eq!(csw(&s, 7, 512), Status::Failed(12));
        assert_eq!(csw(&s, 8, 512), Status::Invalid);
        assert_eq!(csw(&s, 7, 8), Status::Invalid);
        s[12] = 2;
        assert_eq!(csw(&s, 7, 512), Status::Invalid);
        assert_eq!(csw(&s[..12], 7, 512), Status::Invalid);
    }

    #[test]
    fn memory_stick_reader_is_ufi_over_cb_whatever_it_says() {
        assert_eq!(transport(0x054c, 0x0069, 8, 0xff, 0xff), Some(Transport::ControlBulkUfi));
        assert_eq!(transport(0x054c, 0x0069, 3, 0, 0), None);
        assert_eq!(transport(0x1234, 0x5678, 8, 6, 0x50), Some(Transport::BulkOnly));
        assert_eq!(transport(0x1234, 0x5678, 8, 4, 0), Some(Transport::ControlBulkUfi));
        assert_eq!(transport(0x1234, 0x5678, 8, 6, 0x62), None);
    }

    #[test]
    fn ufi_commands_are_twelve_bytes_with_fixed_lengths() {
        let inquiry = ufi(&[0x12, 0, 0, 0, 96, 0]).unwrap();
        assert_eq!(inquiry, [0x12, 0, 0, 0, 36, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(ufi_length(&inquiry, 96), 36);
        let sense = ufi(&[0x03, 0, 0, 0, 252, 0]).unwrap();
        assert_eq!(sense[4], 18);
        assert_eq!(ufi_length(&sense, 252), 18);
        let mode = ufi(&[0x5a, 0, 0x3f, 0, 0, 0, 0, 0, 192, 0]).unwrap();
        assert_eq!((mode[7], mode[8]), (0, 8));
        let read = ufi(&read_write(true, 100, 4)).unwrap();
        assert_eq!(read, [0x28, 0, 0, 0, 0, 100, 0, 0, 4, 0, 0, 0]);
        assert_eq!(ufi_length(&read, 2048), 2048);
        assert!(ufi(&[0; 13]).is_none());
        assert_eq!(adsc(2, 12), [0x21, 0, 0, 0, 2, 0, 12, 0]);
        assert_eq!(cb_reset(), [0x1d, 4, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn cb_asks_sense_unless_data_came_in() {
        assert!(!cb_needs_sense(true, 512, false));
        assert!(cb_needs_sense(true, 512, true));
        assert!(cb_needs_sense(false, 512, false));
        assert!(cb_needs_sense(true, 0, false));
        assert!(sense_passed(&[0x70, 0, 0, 0]));
        assert!(sense_passed(&[0x70, 0, 1, 0]));
        assert!(!sense_passed(&[0x70, 0, 2, 0]));
        assert!(!sense_passed(&[0x70, 0]));
    }

    #[test]
    fn read_write_and_capacity() {
        assert_eq!(read_write(false, 0x0102_0304, 0x0506), [0x2a, 0, 1, 2, 3, 4, 0, 5, 6, 0]);
        let long = read_write(true, 1 << 32, 8);
        assert_eq!(long.len(), 16);
        assert_eq!(long[0], 0x88);
        assert_eq!(&long[2..10], &(1u64 << 32).to_be_bytes());
        assert_eq!(read_write(true, 0, 0x1_0000).len(), 16);
        assert_eq!(capacity10(&[0, 0, 0xff, 0xff, 0, 0, 2, 0]), Some((0x1_0000, 512)));
        assert_eq!(capacity10(&[0xff; 8]), None);
        let mut sixteen = [0u8; 32];
        sixteen[0..8].copy_from_slice(&(5u64 << 32).to_be_bytes());
        sixteen[8..12].copy_from_slice(&4096u32.to_be_bytes());
        assert_eq!(capacity16(&sixteen), Some(((5 << 32) + 1, 4096)));
        assert_eq!(capacity16(&[0xff; 12]), None);
    }

    #[test]
    fn caching_page() {
        // Header (length 23, no block descriptors), page 8 of 18 bytes with WCE.
        let mut page = alloc::vec![23, 0, 0, 0, 8, 18, 4];
        page.resize(24, 0);
        assert_eq!(write_cache(&page), Some(true));
        page[6] = 0;
        assert_eq!(write_cache(&page), Some(false));
        assert_eq!(write_cache(&[3, 0, 0, 0]), None);
    }
}
