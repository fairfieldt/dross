// SPDX-License-Identifier: GPL-2.0-only
//! What one run of apple-usbd leaves the next when init restarts it (DRIVER-RESTART.md). The kernel's hardware
//! descriptions are one-message channels that the first run consumes, so each run passes its description on,
//! with the handles that came with it. A port owner adds its cable and its DMA domain.
use crate::cable::Cable;
use alloc::vec::Vec;

/// A port owner's handoff before it carried the disk window, still read so a restart from an older build works.
const PORT: &[u8; 4] = b"USB1";
const PORT_DISK: &[u8; 4] = b"USB2";
const WATCHER: &[u8; 4] = b"PD01";

/// The disk window a port owner hands on: its handle follows the domain's.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Disk { pub iova: u64, pub len: u64, pub generation: u64, pub shared: bool, pub identity: Option<Vec<u8>> }

/// A port owner's handoff. Handles: the domain when present, then the disk window when present, then the description's.
#[derive(Debug, PartialEq, Eq)]
pub struct Port<'a> { pub cable: Cable, pub domain: Option<u64>, pub disk: Option<Disk>, pub description: &'a [u8] }

pub fn port(cable: Cable, next: Option<u64>, disk: Option<&Disk>, description: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + description.len());
    out.extend_from_slice(PORT_DISK);
    out.extend_from_slice(&cable.encode());
    out.push(next.is_some() as u8);
    out.extend_from_slice(&next.unwrap_or(0).to_le_bytes());
    match disk {
        None => out.push(0),
        Some(d) => {
            out.push(1);
            out.extend_from_slice(&d.iova.to_le_bytes());
            out.extend_from_slice(&d.len.to_le_bytes());
            out.extend_from_slice(&d.generation.to_le_bytes());
            out.push(d.shared as u8);
            let identity = d.identity.as_deref().unwrap_or(&[]);
            out.extend_from_slice(&(identity.len() as u16).to_le_bytes());
            out.extend_from_slice(identity);
        }
    }
    out.extend_from_slice(description);
    out
}

pub fn parse_port(bytes: &[u8]) -> Option<Port<'_>> {
    let (rest, with_disk) = match bytes.strip_prefix(PORT_DISK) {
        Some(rest) => (rest, true),
        None => (bytes.strip_prefix(PORT)?, false),
    };
    let &[cable, has, ..] = rest else { return None; };
    let next = u64::from_le_bytes(rest.get(2..10)?.try_into().ok()?);
    let domain = match has { 0 => None, 1 => Some(next), _ => return None };
    let mut at = 10;
    let mut disk = None;
    if with_disk {
        let word = |at: usize| Some(u64::from_le_bytes(rest.get(at..at + 8)?.try_into().ok()?));
        match *rest.get(at)? {
            0 => at += 1,
            1 => {
                let (iova, len, generation) = (word(at + 1)?, word(at + 9)?, word(at + 17)?);
                let shared = match *rest.get(at + 25)? { 0 => false, 1 => true, _ => return None };
                let n = u16::from_le_bytes(rest.get(at + 26..at + 28)?.try_into().ok()?) as usize;
                let identity = rest.get(at + 28..at + 28 + n)?;
                disk = Some(Disk { iova, len, generation, shared, identity: (n != 0).then(|| identity.to_vec()) });
                at += 28 + n;
            }
            _ => return None,
        }
    }
    Some(Port { cable: Cable::parse(&[cable])?, domain, disk, description: &rest[at..] })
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
        let bytes = port(cable, Some(0x1234_0000), None, b"core-base 1\n@core\n");
        assert_eq!(parse_port(&bytes), Some(Port { cable, domain: Some(0x1234_0000), disk: None, description: b"core-base 1\n@core\n" }));
        let bytes = port(Cable::default(), None, None, b"");
        assert_eq!(parse_port(&bytes), Some(Port { cable: Cable::default(), domain: None, disk: None, description: b"" }));
        let disk = Disk { iova: 0x10_0000, len: 1 << 20, generation: 3, shared: true, identity: Some(b"\x01ident".to_vec()) };
        let bytes = port(cable, Some(0x2000_0000), Some(&disk), b"desc");
        assert_eq!(parse_port(&bytes), Some(Port { cable, domain: Some(0x2000_0000), disk: Some(disk.clone()), description: b"desc" }));
        let anonymous = Disk { identity: None, shared: false, ..disk };
        let bytes = port(cable, Some(0x2000_0000), Some(&anonymous), b"");
        assert_eq!(parse_port(&bytes).unwrap().disk, Some(anonymous));
        // An older build's handoff, without the disk.
        let old = [&b"USB1"[..], &[cable.encode()[0], 1], &0x3000_0000u64.to_le_bytes(), b"desc"].concat();
        assert_eq!(parse_port(&old), Some(Port { cable, domain: Some(0x3000_0000), disk: None, description: b"desc" }));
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
        assert_eq!(parse_watcher(&port(Cable::default(), None, None, b"x")), None);
        // A disk record cut short, or with a flag that is neither 0 nor 1.
        let full = port(Cable::default(), Some(0), Some(&Disk { iova: 1 << 14, len: 1 << 20, generation: 1, shared: false, identity: None }), b"");
        assert_eq!(parse_port(&full[..full.len() - 1]), None);
        let mut bad = full.clone();
        bad[14] = 2;
        assert_eq!(parse_port(&bad), None);
    }
}
