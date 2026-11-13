//! The network key boot module (`firmware/wifikey`) that
//! `tools/wifi-key-image.py` adds to a boot image after its build record is
//! written: magic "DRWK", version 1, SSID length, SSID, then the 32-byte PSK
//! PMK (PBKDF2-SHA1(passphrase, SSID, 4096), derived on the host). No
//! passphrase reaches the phone; the PMK is zeroed when dropped.
use crate::{Error, Result};
use alloc::vec::Vec;

pub const MAGIC: [u8; 4] = *b"DRWK";
pub const VERSION: u8 = 1;

pub struct NetworkKey {
    pub ssid: Vec<u8>,
    pub pmk: [u8; 32],
}
impl Drop for NetworkKey {
    fn drop(&mut self) {
        for b in self.pmk.iter_mut() {
            // SAFETY: a valid, aligned byte of our own array.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
    }
}
impl core::fmt::Debug for NetworkKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "NetworkKey {{ ssid: {} bytes, pmk: <hidden> }}", self.ssid.len())
    }
}
/// Parse the module (trailing bytes, e.g. page padding, must be zero).
pub fn parse(module: &[u8]) -> Result<NetworkKey> {
    if module.get(..4) != Some(&MAGIC[..]) || module.get(4) != Some(&VERSION) {
        return Err(Error::Malformed);
    }
    let n = *module.get(5).ok_or(Error::Length)? as usize;
    if n == 0 || n > 32 {
        return Err(Error::Range);
    }
    let ssid = module.get(6..6 + n).ok_or(Error::Length)?.to_vec();
    let pmk_bytes = module.get(6 + n..6 + n + 32).ok_or(Error::Length)?;
    if module[6 + n + 32..].iter().any(|b| *b != 0) {
        return Err(Error::Malformed);
    }
    let mut pmk = [0; 32];
    pmk.copy_from_slice(pmk_bytes);
    Ok(NetworkKey { ssid, pmk })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    #[test]
    fn module_round_trip_and_rejections() {
        let mut m = vec![b'D', b'R', b'W', b'K', 1, 3, b'n', b'e', b't'];
        m.extend_from_slice(&[0x5a; 32]);
        m.extend_from_slice(&[0; 100]);
        let k = parse(&m).unwrap();
        assert_eq!((k.ssid.as_slice(), k.pmk), (&b"net"[..], [0x5a; 32]));
        assert!(!alloc::format!("{k:?}").contains("5a"));
        let mut bad = m.clone();
        bad[4] = 2;
        assert!(parse(&bad).is_err());
        let mut junk = m.clone();
        junk[m.len() - 1] = 1;
        assert!(parse(&junk).is_err());
        assert!(parse(&m[..40]).is_err());
    }
}
