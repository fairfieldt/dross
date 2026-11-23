//! The phone compositor alone holds the other end of this channel. A missing
//! record means no PIN. An unreadable or invalid record always means locked.
use super::{STORE_MS, soon, store};
use alloc::vec::Vec;
use argon2::{Algorithm, Argon2, Params, Version};
use dross_rt::{
    Handle,
    protocol::{
        directory,
        filesystem::{Directory, FileError, open_flags},
    },
    sys,
};
use subtle::ConstantTimeEq;

const RECORD: &str = "phone-passcode";
const PENDING: &str = "phone-passcode.pending";
const LENGTH: usize = 53;

struct Verifier {
    salt: [u8; 16],
    hash: [u8; 32],
    failures: u8,
}
impl Verifier {
    fn read(fs: &mut Directory) -> Result<Option<Self>, FileError> {
        let mut file = match fs.open(RECORD, open_flags::READ, soon(STORE_MS)) {
            Ok(f) => f,
            Err(FileError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let b = file.read_to_end(LENGTH, soon(STORE_MS))?;
        if b.len() != LENGTH || &b[..4] != b"PIN1" {
            return Err(FileError::Invalid);
        }
        Ok(Some(Self {
            salt: b[4..20].try_into().unwrap(),
            hash: b[20..52].try_into().unwrap(),
            failures: b[52],
        }))
    }
    fn write(&self, fs: &mut Directory, new: bool) -> Result<(), FileError> {
        match fs.unlink(PENDING, false, soon(STORE_MS)) {
            Ok(()) | Err(FileError::NotFound) => (),
            Err(e) => return Err(e),
        }
        let mut b = Vec::from(&b"PIN1"[..]);
        b.extend(self.salt);
        b.extend(self.hash);
        b.push(self.failures);
        let mut f = fs.open(
            PENDING,
            open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE,
            soon(STORE_MS),
        )?;
        f.set_permissions(0o600, soon(STORE_MS))?;
        f.write_all(0, &b, soon(STORE_MS))?;
        f.sync(soon(STORE_MS))?;
        drop(f);
        if new {
            fs.rename_new(PENDING, RECORD, soon(STORE_MS))?
        } else {
            fs.rename(PENDING, RECORD, soon(STORE_MS))?
        }
        fs.sync(soon(STORE_MS))
    }
    fn derive(&self, pin: &[u8]) -> Option<[u8; 32]> {
        let params = Params::new(19 * 1024, 2, 1, Some(32)).ok()?;
        let mut hash = [0; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(pin, &self.salt, &mut hash)
            .ok()?;
        Some(hash)
    }
}

#[derive(Default)]
pub(super) struct Gate {
    retry: Option<u64>,
}
impl Gate {
    fn handle(&mut self, fs: &mut Directory, op: u8, pin: &[u8]) -> Option<u8> {
        let current = Verifier::read(fs).ok()?;
        if op == b'?' {
            return Some(if current.is_some() { b'L' } else { b'N' });
        }
        if pin.len() != 6 || !pin.iter().all(u8::is_ascii_digit) {
            return None;
        }
        if op == b'E' && current.is_none() {
            let mut v = Verifier {
                salt: [0; 16],
                hash: [0; 32],
                failures: 0,
            };
            sys::random(&mut v.salt).ok()?;
            v.hash = v.derive(pin)?;
            v.write(fs, true).ok()?;
            return Some(b'Y');
        }
        if op != b'V' {
            return None;
        }
        let mut v = current?;
        let delay = |failures: u8| {
            if failures < 5 {
                0
            } else {
                (30_000u64 << (failures - 5).min(7)).min(3_600_000)
            }
        };
        // A restart reapplies the full outstanding delay. Charge an attempt before
        // hashing so killing the service can't reset the on-disk attempt count.
        let retry = *self.retry.get_or_insert_with(|| {
            if delay(v.failures) == 0 {
                0
            } else {
                sys::after_ms(delay(v.failures))
            }
        });
        if sys::clock() < retry {
            return Some(b'D');
        }
        v.failures = v.failures.saturating_add(1);
        v.write(fs, false).ok()?;
        self.retry = Some(sys::after_ms(delay(v.failures)));
        if bool::from(v.hash.ct_eq(&v.derive(pin)?)) {
            v.failures = 0;
            v.write(fs, false).ok()?;
            self.retry = Some(0);
            Some(b'Y')
        } else {
            Some(b'D')
        }
    }
    pub(super) fn poll(&mut self, channel: Handle, view: &mut Option<directory::Client>) {
        let mut b = [0u8; 32];
        let Ok((n, 0)) = sys::channel_read(channel, &mut b, &mut [], 0) else {
            return;
        };
        if !(n == 13 || n == 19) || &b[..4] != b"PINQ" {
            return;
        }
        let result = store(view)
            .and_then(|mut fs| self.handle(&mut fs, b[12], &b[13..n]))
            .unwrap_or(b'?');
        b[13..].fill(0);
        b[..4].copy_from_slice(b"PINR");
        b[12] = result;
        let _ = sys::channel_write(channel, &b[..13], &[]);
    }
}
