//! Trusted profile provisioning. Public Join packets contain only ProfileId.
use crate::{Error, Result, Security, Ssid, valid_bssid};
use alloc::boxed::Box;
use core::sync::atomic::{Ordering, compiler_fence};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileId(u64);
impl ProfileId {
    pub fn new(value: u64) -> Result<Self> {
        if value == 0 {
            Err(Error::Malformed)
        } else {
            Ok(Self(value))
        }
    }
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Borrowed only by the trusted hardware/authentication backend. No Debug/Clone.
pub enum Secret<'a> {
    Passphrase(&'a [u8]),
    Pmk(&'a [u8; 32]),
}
struct OwnedSecret {
    bytes: Box<[u8; 63]>,
    len: u8,
    pmk: bool,
}
impl OwnedSecret {
    fn erase(&mut self) {
        for byte in self.bytes.iter_mut() {
            // The secret allocation stays at one address across owner moves.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        compiler_fence(Ordering::SeqCst);
    }
}
impl Drop for OwnedSecret {
    fn drop(&mut self) {
        self.erase();
    }
}

/// No Debug/Clone; status and scan never serialize this owner.
pub struct Profile {
    ssid: Ssid,
    bssid: Option<[u8; 6]>,
    secret: Option<OwnedSecret>,
}
impl Profile {
    pub fn open(ssid: &[u8], bssid: Option<[u8; 6]>) -> Result<Self> {
        Self::create(ssid, bssid, None)
    }
    pub fn wpa2_personal(ssid: &[u8], bssid: Option<[u8; 6]>, secret: Secret<'_>) -> Result<Self> {
        let (source, pmk) = match secret {
            Secret::Passphrase(bytes) if (8..=63).contains(&bytes.len()) && !bytes.contains(&0) => {
                (bytes, false)
            }
            Secret::Pmk(bytes) => (bytes.as_slice(), true),
            _ => return Err(Error::Malformed),
        };
        // Validate public fields before allocating or copying a secret.
        let mut profile = Self::create(ssid, bssid, None)?;
        let mut bytes = Box::new([0; 63]);
        bytes[..source.len()].copy_from_slice(source);
        profile.secret = Some(OwnedSecret {
            bytes,
            len: source.len() as u8,
            pmk,
        });
        Ok(profile)
    }
    fn create(ssid: &[u8], bssid: Option<[u8; 6]>, secret: Option<OwnedSecret>) -> Result<Self> {
        if ssid.is_empty() || bssid.is_some_and(|v| !valid_bssid(v)) {
            return Err(Error::Malformed);
        }
        Ok(Self {
            ssid: Ssid::new(ssid)?,
            bssid,
            secret,
        })
    }
    pub fn ssid(&self) -> Ssid {
        self.ssid
    }
    pub fn bssid(&self) -> Option<[u8; 6]> {
        self.bssid
    }
    pub fn security(&self) -> Security {
        if self.secret.is_some() {
            Security::Wpa2PersonalCcmp
        } else {
            Security::Open
        }
    }
    pub fn secret(&self) -> Option<Secret<'_>> {
        self.secret.as_ref().map(|secret| {
            if secret.pmk {
                Secret::Pmk(secret.bytes[..32].try_into().unwrap())
            } else {
                Secret::Passphrase(&secret.bytes[..secret.len as usize])
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provisioning_validates_before_secret_copy_and_owner_move_preserves_allocation() {
        assert!(Profile::open(b"", None).is_err());
        assert!(Profile::open(&[1; 33], None).is_err());
        assert!(Profile::open(b"ssid", Some([1; 6])).is_err());
        assert!(Profile::wpa2_personal(b"ssid", None, Secret::Passphrase(b"short")).is_err());
        assert!(Profile::wpa2_personal(b"ssid", None, Secret::Passphrase(b"nul\0pass")).is_err());
        let profile =
            Profile::wpa2_personal(b"ssid", None, Secret::Passphrase(b"password")).unwrap();
        let pointer = profile.secret.as_ref().unwrap().bytes.as_ptr();
        let moved = Some(profile);
        let profile = moved.unwrap();
        assert_eq!(pointer, profile.secret.as_ref().unwrap().bytes.as_ptr());
        assert!(matches!(
            profile.secret(),
            Some(Secret::Passphrase(b"password"))
        ));
        assert_eq!(profile.security(), Security::Wpa2PersonalCcmp);
    }
    #[test]
    fn erasure_uses_the_entire_fixed_secret_allocation() {
        // Keep ownership of the allocation after manually running the same
        // erasure routine, so checking zeros never reads freed memory.
        let mut secret = OwnedSecret {
            bytes: Box::new([0x7b; 63]),
            len: 8,
            pmk: false,
        };
        secret.erase();
        assert_eq!(&*secret.bytes, &[0; 63]);
    }
}
