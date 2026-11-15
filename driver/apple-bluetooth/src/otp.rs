// SPDX-License-Identifier: GPL-2.0-or-later
//! The Bluetooth function's OTP: chip stepping and module vendor, which pick
//! the firmware file (`bcm4377_parse_otp`).
use alloc::string::String;

pub const SIZE: usize = 0xe0;
const SYS_VENDOR: u8 = 0x15;
const VENDOR_HDR: u32 = 8;
const MAX_PARAM: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// Lower case, e.g. `c2`.
    pub stepping: String,
    /// Module vendor letter, e.g. `u` (USI) or `m` (Murata).
    pub vendor: String,
}

/// `tag=value` words separated by spaces; returns the value for `tag`.
fn param(text: &[u8], tag: u8) -> Option<Option<&[u8]>> {
    let mut found = None;
    for word in text.split(|&b| b == b' ').filter(|w| !w.is_empty()) {
        if word.len() < 2 || word[1] != b'=' || word.len() - 2 >= MAX_PARAM {
            return None;
        }
        if word[0] == tag {
            found = Some(&word[2..]);
        }
    }
    Some(found)
}

fn sys_vendor(record: &[u8]) -> Option<Identity> {
    if record.len() < 6 || u32::from_le_bytes(record[..4].try_into().unwrap()) != VENDOR_HDR {
        return None;
    }
    let rest = &record[4..];
    let chip_end = rest.iter().position(|&b| b == 0)?;
    let board = &rest[chip_end + 1..];
    let board_end = board.iter().position(|&b| b == 0)?;
    let stepping = param(&rest[..chip_end], b's')??;
    let vendor = param(&board[..board_end], b'V')??;
    if stepping.is_empty() || vendor.is_empty() {
        return None;
    }
    Some(Identity {
        stepping: String::from_utf8(stepping.to_ascii_lowercase()).ok()?,
        vendor: String::from_utf8(vendor.to_vec()).ok()?,
    })
}

pub fn parse(otp: &[u8; SIZE]) -> Option<Identity> {
    let mut at = 0;
    let mut found = None;
    while at < SIZE - 1 {
        let (kind, length) = (otp[at], otp[at + 1] as usize);
        if kind == 0 || at + 2 + length > SIZE {
            break;
        }
        if kind == SYS_VENDOR {
            found = sys_vendor(&otp[at + 2..at + 2 + length]);
        }
        at += 2 + length;
    }
    found
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    pub fn image(chip: &[u8], board: &[u8]) -> [u8; SIZE] {
        let mut otp = [0u8; SIZE];
        // A CIS record first, as on real parts.
        otp[..4].copy_from_slice(&[0x80, 2, 0xaa, 0xbb]);
        let mut record = std::vec![8, 0, 0, 0];
        record.extend_from_slice(chip);
        record.push(0);
        record.extend_from_slice(board);
        record.push(0);
        otp[4] = SYS_VENDOR;
        otp[5] = record.len() as u8;
        otp[6..6 + record.len()].copy_from_slice(&record);
        otp
    }

    #[test]
    fn stepping_and_vendor_come_from_the_sys_vendor_record() {
        let id = parse(&image(b"s=C2 C=4387", b"M=TPHN V=u  m=4.7")).unwrap();
        assert_eq!((id.stepping.as_str(), id.vendor.as_str()), ("c2", "u"));
    }
    #[test]
    fn missing_or_malformed_records_are_refused() {
        assert_eq!(parse(&[0; SIZE]), None);
        assert_eq!(parse(&image(b"C=4387", b"V=u")), None);
        assert_eq!(parse(&image(b"s=C2", b"M=TPHN")), None);
        assert_eq!(parse(&image(b"s", b"V=u")), None);
        assert_eq!(parse(&image(b"s=0123456789abcdef", b"V=u")), None);
        let mut wrong = image(b"s=C2", b"V=u");
        wrong[6] = 9;
        assert_eq!(parse(&wrong), None);
        let mut long = image(b"s=C2", b"V=u");
        long[5] = 0xff;
        assert_eq!(parse(&long), None);
    }
}
