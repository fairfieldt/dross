// SPDX-License-Identifier: GPL-2.0-or-later
//! Device packing for normalized, single-device J413 NVRAM templates.
//!
//! Wire behavior follows brcmfmac firmware.c at fc0a069587a6588426d9d9a87b6ad45389ef629d:
//! strip the template MAC, preserve entry order, supply boardrev if absent,
//! append the platform MAC, add a second NUL, align to four bytes and append
//! the complemented word-count token. This accepts a stricter normalized
//! input grammar; it does not select assets, merge calibration or admit RF.
use crate::{Error, Result};
use alloc::vec::Vec;

pub const MAX_TEMPLATE_BYTES: usize = 64_000;
const DEFAULT_BOARDREV: &[u8] = b"boardrev=0xff\0";
const MAC_ENTRY_BYTES: usize = 26; // macaddr= + six hex octets + separators + NUL.

/// The caller must separately bind this template to its admitted asset hash
/// and supply the actual six-byte loader MAC. No country/antenna/regulatory
/// field is changed. Repeated ordinary keys retain their original order.
///
/// Input consists of LF-terminated printable ASCII key=value lines. Empty
/// lines are allowed; comments, CR/NUL, malformed keys, multi-device forms and
/// ambiguous reserved-key prefixes are refused rather than silently skipped.
pub fn pack_normalized(template: &[u8], platform_mac: [u8; 6]) -> Result<Vec<u8>> {
    if template.len() > MAX_TEMPLATE_BYTES {
        return Err(Error::Limit);
    }
    if template.is_empty() || platform_mac == [0; 6] || platform_mac[0] & 1 != 0 {
        return Err(Error::Malformed);
    }
    if !template.ends_with(b"\n") {
        return Err(Error::Truncated);
    }
    let mut out = Vec::new();
    // Reserve the complete bounded result before copying any input.
    out.try_reserve_exact(template.len() + DEFAULT_BOARDREV.len() + MAC_ENTRY_BYTES + 8).map_err(|_| Error::Limit)?;
    let mut boardrev = false;
    for terminated in template.split_inclusive(|&b| b == b'\n') {
        let line = &terminated[..terminated.len() - 1];
        if line.is_empty() {
            continue;
        }
        if line.iter().any(|&b| !(0x20..0x7f).contains(&b) || b == b'#') {
            return Err(Error::Malformed);
        }
        let eq = line.iter().position(|&b| b == b'=').ok_or(Error::Malformed)?;
        let key = &line[..eq];
        if key.is_empty() || key.contains(&b' ') {
            return Err(Error::Malformed);
        }
        if key.starts_with(b"devpath") || key.starts_with(b"pcie/") || key.starts_with(b"RAW1") {
            return Err(Error::Unsupported);
        }
        if key.starts_with(b"macaddr") {
            if key != b"macaddr" {
                return Err(Error::Unsupported);
            }
            continue;
        }
        if key.starts_with(b"boardrev") {
            if key != b"boardrev" {
                return Err(Error::Unsupported);
            }
            boardrev = true;
        }
        // The reference parser refuses an entry reaching the 64,000-byte
        // payload limit. Refuse the whole template instead of truncating it.
        if out.len() + line.len() + 1 >= MAX_TEMPLATE_BYTES {
            return Err(Error::Limit);
        }
        out.extend_from_slice(line);
        out.push(0);
    }
    // A MAC-only template is not a board configuration.
    if out.is_empty() {
        return Err(Error::Malformed);
    }
    if !boardrev {
        out.extend_from_slice(DEFAULT_BOARDREV);
    }
    out.extend_from_slice(b"macaddr=");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (index, byte) in platform_mac.into_iter().enumerate() {
        if index != 0 {
            out.push(b':');
        }
        out.push(HEX[(byte >> 4) as usize]);
        out.push(HEX[(byte & 15) as usize]);
    }
    out.push(0);
    let padded = (out.len() + 1 + 3) & !3;
    out.resize(padded, 0);
    let words = (padded / 4) as u32;
    let token = ((!words) << 16) | (words & 0xffff);
    out.extend_from_slice(&token.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAC: [u8; 6] = [0x02, 0x12, 0x34, 0x56, 0x78, 0x9a];

    fn body(blob: &[u8]) -> &[u8] {
        assert_eq!(blob.len() % 4, 0);
        let n = blob.len() - 4;
        let token = u32::from_le_bytes(blob[n..].try_into().unwrap());
        assert_eq!(token & 0xffff, (n / 4) as u32);
        assert_eq!(token >> 16, (!(n as u32 / 4)) & 0xffff);
        assert_eq!(&blob[n - 2..n], b"\0\0");
        &blob[..n]
    }

    #[test]
    fn removes_all_template_mac_entries_and_preserves_order_and_duplicate_keys() {
        let blob = pack_normalized(b"boardrev=7\nx=first\nmacaddr=bad\nx=last\nmacaddr=other\n", MAC).unwrap();
        assert!(body(&blob).starts_with(b"boardrev=7\0x=first\0x=last\0macaddr=02:12:34:56:78:9a\0\0"));
        assert_eq!(body(&blob).windows(8).filter(|x| *x == b"macaddr=").count(), 1);
    }

    #[test]
    fn default_boardrev_precedes_platform_mac_and_all_padding_residues_match_token() {
        for len in 0..4 {
            let mut input = b"x=".to_vec();
            input.extend(core::iter::repeat_n(b'a', len));
            input.push(b'\n');
            let blob = pack_normalized(&input, MAC).unwrap();
            let mut expected = input[..input.len() - 1].to_vec();
            expected.extend_from_slice(b"\0boardrev=0xff\0macaddr=02:12:34:56:78:9a\0\0");
            assert!(body(&blob).starts_with(&expected));
            assert!(body(&blob)[expected.len()..].iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn rejects_invalid_mac_empty_and_incomplete_templates() {
        for mac in [[0; 6], [0xff; 6], [1, 2, 3, 4, 5, 6]] {
            assert_eq!(pack_normalized(b"x=1\n", mac), Err(Error::Malformed));
        }
        assert_eq!(pack_normalized(b"", MAC), Err(Error::Malformed));
        assert_eq!(pack_normalized(b"x=1", MAC), Err(Error::Truncated));
        assert_eq!(pack_normalized(b"macaddr=only\n", MAC), Err(Error::Malformed));
    }

    #[test]
    fn rejects_unnormalized_and_unsupported_inputs_without_skipping_board_data() {
        for input in [b"x=1\r\n".as_slice(), b"x=1\0\n", b"x=1#comment\n", b"x y=1\n", b"=1\n", b"x\n", b"x=\xff\n"] {
            assert_eq!(pack_normalized(input, MAC), Err(Error::Malformed));
        }
        for input in [
            b"devpath0=pcie/0/1/\n".as_slice(),
            b"pcie/0/1/x=1\n",
            b"RAW1=blob\n",
            b"macaddress=1\n",
            b"boardrevision=1\n",
        ] {
            assert_eq!(pack_normalized(input, MAC), Err(Error::Unsupported));
        }
    }

    #[test]
    fn rejects_input_and_payload_limits_before_partial_success() {
        let mut input = alloc::vec![b'a'; MAX_TEMPLATE_BYTES + 1];
        assert_eq!(pack_normalized(&input, MAC), Err(Error::Limit));
        input.truncate(MAX_TEMPLATE_BYTES);
        input[1] = b'=';
        *input.last_mut().unwrap() = b'\n';
        assert_eq!(pack_normalized(&input, MAC), Err(Error::Limit));
        input.pop();
        *input.last_mut().unwrap() = b'\n';
        assert!(pack_normalized(&input, MAC).is_ok());
    }
}
