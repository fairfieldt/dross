// SPDX-License-Identifier: GPL-2.0-only
//! What one run of apple-usbd leaves the next when init restarts it (DRIVER-RESTART.md). The kernel's hardware
//! descriptions are one-message channels that the first run consumes, so each run passes its description on,
//! with the handles that came with it. A port owner adds its cable and its DMA domain.
use crate::cable::Cable;
use alloc::vec::Vec;

const PORT: &[u8; 4] = b"USB1";
const WATCHER: &[u8; 4] = b"PD01";

/// A port owner's handoff. `domain` is the first handle when present; the description's handles follow.
#[derive(Debug, PartialEq, Eq)]
pub struct Port<'a> { pub cable: Cable, pub domain: Option<u64>, pub description: &'a [u8] }

pub fn port(cable: Cable, next: Option<u64>, description: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + description.len());
    out.extend_from_slice(PORT);
    out.extend_from_slice(&cable.encode());
    out.push(next.is_some() as u8);
    out.extend_from_slice(&next.unwrap_or(0).to_le_bytes());
    out.extend_from_slice(description);
    out
}

pub fn parse_port(bytes: &[u8]) -> Option<Port<'_>> {
    let rest = bytes.strip_prefix(PORT)?;
    let &[cable, has, ..] = rest else { return None; };
    let next = u64::from_le_bytes(rest.get(2..10)?.try_into().ok()?);
    let domain = match has { 0 => None, 1 => Some(next), _ => return None };
    Some(Port { cable: Cable::parse(&[cable])?, domain, description: &rest[10..] })
}

pub fn watcher(description: &[u8]) -> Vec<u8> {
    [&WATCHER[..], description].concat()
}

pub fn parse_watcher(bytes: &[u8]) -> Option<&[u8]> {
    bytes.strip_prefix(WATCHER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let cable = Cable { present: true, flipped: true, host: true, superspeed: true };
        let bytes = port(cable, Some(0x1234_0000), b"core-base 1\n@core\n");
        assert_eq!(parse_port(&bytes), Some(Port { cable, domain: Some(0x1234_0000), description: b"core-base 1\n@core\n" }));
        let bytes = port(Cable::default(), None, b"");
        assert_eq!(parse_port(&bytes), Some(Port { cable: Cable::default(), domain: None, description: b"" }));
        assert_eq!(parse_watcher(&watcher(b"base 5\n@mmio\n")), Some(&b"base 5\n@mmio\n"[..]));
    }

    #[test]
    fn refuses_what_it_did_not_write() {
        assert_eq!(parse_port(b""), None);
        assert_eq!(parse_port(b"USB1"), None);
        assert_eq!(parse_port(b"USB1\x01\x01short"), None);
        assert_eq!(parse_port(&[b"USB1\x01\x02".as_slice(), &[0; 8]].concat()), None);
        assert_eq!(parse_port(&[b"USB1\x10\x00".as_slice(), &[0; 8]].concat()), None);
        assert_eq!(parse_port(&watcher(b"x")), None);
        assert_eq!(parse_watcher(&port(Cable::default(), None, b"x")), None);
    }
}
