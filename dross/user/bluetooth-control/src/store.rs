//! Paired devices on the machine: the `bonds` file in the Bluetooth owner's
//! private directory (fsd's `bluetooth` service, hidden from every Files
//! service). Binary, one fixed-size record per device:
//!
//! ```text
//! "DBTBOND1", version u8 (1), count u8, 6 zero bytes,
//! count x { Device (the 64-byte wire form, PROTOCOL.md), LTK[16], EDIV u16,
//!           Rand[8], key size u8, flags u8 (1 authenticated, 2 IRK, 4 identity),
//!           IRK[16], identity address type u8, identity address[6], 1 zero byte }
//! ```
//!
//! A device's connection state and signal are not kept: they belong to the
//! session that saw them.
use crate::{Device, Error, Result, flag, wire, MAX_PAIRED};
use alloc::{format, string::String, vec::Vec};
use bt_host::{Address, AddressKind, smp::Bond};
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{directory, filesystem::{self, Directory, open_flags}, schema::PROTOCOL_FILES},
};

/// The broker service: fsd's private Bluetooth directory on the machine's own disk.
pub const SERVICE: &str = "bluetooth";
pub const FILE: &str = "bonds";
const MAGIC: &[u8; 8] = b"DBTBOND1";
const VERSION: u8 = 1;
const HEADER: usize = 16;
const RECORD: usize = wire::DEVICE_BYTES + 16 + 2 + 8 + 1 + 1 + 16 + 1 + 6 + 1;
pub const MAX_BYTES: usize = HEADER + MAX_PAIRED * RECORD;

const AUTHENTICATED: u8 = 1;
const HAS_IRK: u8 = 2;
const HAS_IDENTITY: u8 = 4;

/// The file's bytes for these bonds. The caller zeroes them once written.
pub fn encode(bonds: &[(Device, Bond)]) -> Result<Vec<u8>> {
    if bonds.len() > MAX_PAIRED {
        return Err(Error::Limit);
    }
    let mut out = Vec::with_capacity(HEADER + bonds.len() * RECORD);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(bonds.len() as u8);
    out.extend_from_slice(&[0; 6]);
    for (device, bond) in bonds {
        let kept = Device { flags: (device.flags & !flag::CONNECTED) | flag::PAIRED, rssi: None, ..device.clone() };
        out.extend_from_slice(&wire::encode_device(&kept)?);
        out.extend_from_slice(&bond.ltk);
        out.extend_from_slice(&bond.ediv.to_le_bytes());
        out.extend_from_slice(&bond.rand);
        out.push(bond.key_size);
        out.push(
            if bond.authenticated { AUTHENTICATED } else { 0 }
                | if bond.irk.is_some() { HAS_IRK } else { 0 }
                | if bond.identity.is_some() { HAS_IDENTITY } else { 0 },
        );
        out.extend_from_slice(&bond.irk.unwrap_or([0; 16]));
        let (kind, address) = bond.identity.map_or((0, [0; 6]), |(k, a)| (k as u8, a.0));
        out.push(kind);
        out.extend_from_slice(&address);
        out.push(0);
    }
    Ok(out)
}

/// The bonds in a file's bytes. Anything not exactly as `encode` writes it is Malformed: a damaged file is set
/// aside whole, never read in part.
pub fn decode(bytes: &[u8]) -> Result<Vec<(Device, Bond)>> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    if bytes.len() < HEADER || &bytes[..8] != MAGIC || bytes[8] != VERSION || bytes[10..16] != [0; 6] {
        return Err(Error::Malformed);
    }
    let count = bytes[9] as usize;
    if count > MAX_PAIRED || bytes.len() != HEADER + count * RECORD {
        return Err(Error::Malformed);
    }
    let mut bonds: Vec<(Device, Bond)> = Vec::with_capacity(count);
    for r in bytes[HEADER..].chunks_exact(RECORD) {
        let device = wire::decode_device(&r[..wire::DEVICE_BYTES])?;
        let k = &r[wire::DEVICE_BYTES..];
        let (flags, key_size) = (k[27], k[26]);
        if flags & !(AUTHENTICATED | HAS_IRK | HAS_IDENTITY) != 0 || !(7..=16).contains(&key_size) || k[51] != 0 {
            return Err(Error::Malformed);
        }
        if device.flags & flag::PAIRED == 0 || device.flags & flag::CONNECTED != 0 || device.rssi.is_some() {
            return Err(Error::Malformed);
        }
        if bonds.iter().any(|(d, _)| d.id == device.id) {
            return Err(Error::Malformed);
        }
        let irk = (flags & HAS_IRK != 0).then(|| k[28..44].try_into().unwrap());
        let identity = match (flags & HAS_IDENTITY != 0, k[44]) {
            (false, _) => None,
            (true, 0) => Some((AddressKind::Public, Address(k[45..51].try_into().unwrap()))),
            (true, 1) => Some((AddressKind::Random, Address(k[45..51].try_into().unwrap()))),
            _ => return Err(Error::Malformed),
        };
        let bond = Bond {
            ltk: k[..16].try_into().unwrap(),
            ediv: u16::from_le_bytes([k[16], k[17]]),
            rand: k[18..26].try_into().unwrap(),
            key_size,
            authenticated: flags & AUTHENTICATED != 0,
            irk,
            identity,
        };
        bonds.push((device, bond));
    }
    Ok(bonds)
}

/// The bonds file through the broker's `bluetooth` service (a Files directory fsd keeps private), as the
/// Bluetooth owner reads and writes it. A save replaces the file whole: a new file, synced, then renamed over.
pub struct Files {
    broker: Option<directory::Client>,
}
impl Files {
    /// `view`: the owner's broker view holding the rule `bluetooth:files`. `resumed`: a later run of the
    /// service on the same view, whose request IDs continue.
    pub fn new(view: Option<OwnedHandle>, resumed: bool) -> Self {
        Self { broker: view.map(if resumed { directory::Client::resumed } else { directory::Client::new }) }
    }
    fn directory(&mut self) -> core::result::Result<Directory, String> {
        let broker = self.broker.as_mut().ok_or("no store")?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let c = broker
            .connect(SERVICE, PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline)
            .map_err(|e| format!("broker {e:?}"))?;
        Directory::new(c.endpoint).map_err(|e| format!("directory {e:?}"))
    }
    /// The stored bonds; an empty list if there is no file yet.
    pub fn load(&mut self) -> core::result::Result<Vec<(Device, Bond)>, String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut d = self.directory()?;
        let mut f = match d.open(FILE, open_flags::READ, deadline) {
            Ok(f) => f,
            Err(filesystem::FileError::NotFound) => return Ok(Vec::new()),
            Err(e) => return Err(format!("open {e:?}")),
        };
        let mut bytes = f.read_to_end(MAX_BYTES, deadline).map_err(|e| format!("read {e:?}"))?;
        let bonds = decode(&bytes).map_err(|e| format!("decode {e:?}"));
        bytes.fill(0);
        bonds
    }
    pub fn save(&mut self, bonds: &[(Device, Bond)]) -> core::result::Result<(), String> {
        let mut bytes = encode(bonds).map_err(|e| format!("encode {e:?}"))?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let result = self.directory().and_then(|mut d| {
            const PENDING: &str = "bonds.pending";
            let _ = d.remove(PENDING, deadline);
            let mut f = d
                .open(PENDING, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, deadline)
                .map_err(|e| format!("create {e:?}"))?;
            let _ = f.set_permissions(0o600, deadline);
            f.write_all(0, &bytes, deadline).map_err(|e| format!("write {e:?}"))?;
            f.sync(deadline).map_err(|e| format!("sync {e:?}"))?;
            drop(f);
            d.rename(PENDING, FILE, deadline).map_err(|e| format!("rename {e:?}"))?;
            d.sync(deadline).map_err(|e| format!("sync {e:?}"))
        });
        bytes.fill(0);
        result
    }
}

#[cfg(test)]
mod tests;
