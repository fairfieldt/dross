//! Saved networks on the device: the `networks` file in the Wi-Fi owner's
//! private directory. Text, one network per line, hex fields so any SSID or
//! passphrase byte survives:
//!
//! ```text
//! dross-wifi-networks 1
//! wpa2 <ssid hex> <passphrase hex>
//! open <ssid hex> -
//! ```
use crate::{Error, Result};
use alloc::{string::String, vec::Vec};

pub const FILE: &str = "networks";
pub const MAX_BYTES: usize = 16 * 1024;
pub const MAX_NETWORKS: usize = 16;
const HEADER: &str = "dross-wifi-networks 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Wpa2,
    Wpa3,
}

/// One saved network. The passphrase is erased on drop.
pub struct Network {
    pub kind: Kind,
    pub ssid: Vec<u8>,
    pub secret: Vec<u8>,
}
impl Drop for Network {
    fn drop(&mut self) {
        for b in self.secret.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) }
        }
    }
}

fn hex(bytes: &[u8], out: &mut String) {
    const D: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        out.push(D[(b >> 4) as usize] as char);
        out.push(D[(b & 15) as usize] as char);
    }
}
fn unhex(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(Error::Malformed);
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(Error::Malformed),
    };
    text.as_bytes().chunks(2).map(|p| Ok(digit(p[0])? << 4 | digit(p[1])?)).collect()
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Network>> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let text = core::str::from_utf8(bytes).map_err(|_| Error::Malformed)?;
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(Error::Malformed);
    }
    let mut out = Vec::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let mut f = line.split(' ');
        let (Some(kind), Some(ssid), Some(secret), None) = (f.next(), f.next(), f.next(), f.next()) else {
            return Err(Error::Malformed);
        };
        let kind = match kind {
            "open" => Kind::Open,
            "wpa2" => Kind::Wpa2,
            "wpa3" => Kind::Wpa3,
            _ => return Err(Error::Malformed),
        };
        let ssid = unhex(ssid)?;
        let secret = if secret == "-" { Vec::new() } else { unhex(secret)? };
        let valid_secret = match kind {
            Kind::Open => secret.is_empty(),
            Kind::Wpa2 => (8..=63).contains(&secret.len()),
            Kind::Wpa3 => (1..=128).contains(&secret.len()),
        };
        if ssid.is_empty() || ssid.len() > 32 || !valid_secret || out.len() == MAX_NETWORKS {
            return Err(Error::Malformed);
        }
        out.push(Network { kind, ssid, secret });
    }
    Ok(out)
}

pub fn encode(networks: &[Network]) -> Result<Vec<u8>> {
    if networks.len() > MAX_NETWORKS {
        return Err(Error::Limit);
    }
    let mut text = String::from(HEADER);
    text.push('\n');
    for n in networks {
        text.push_str(match n.kind {
            Kind::Open => "open ",
            Kind::Wpa2 => "wpa2 ",
            Kind::Wpa3 => "wpa3 ",
        });
        hex(&n.ssid, &mut text);
        text.push(' ');
        if n.secret.is_empty() {
            text.push('-');
        } else {
            hex(&n.secret, &mut text);
        }
        text.push('\n');
    }
    Ok(text.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_rejects() {
        let nets = alloc::vec![
            Network { kind: Kind::Wpa2, ssid: b"home net".to_vec(), secret: b"pass word!".to_vec() },
            Network { kind: Kind::Open, ssid: alloc::vec![0, 255, 7], secret: Vec::new() },
        ];
        let bytes = encode(&nets).unwrap();
        let back = decode(&bytes).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].ssid, b"home net");
        assert_eq!(back[0].secret, b"pass word!");
        assert_eq!(back[1].kind, Kind::Open);
        for bad in [
            &b"dross-wifi-networks 2\n"[..],
            b"dross-wifi-networks 1\nwpa2 6869 7061\n",
            b"dross-wifi-networks 1\nopen 6869 70\n",
            b"dross-wifi-networks 1\nwep 6869 -\n",
            b"dross-wifi-networks 1\nwpa2 xyz 7061737377307264\n",
        ] {
            assert!(decode(bad).is_err());
        }
    }
}
