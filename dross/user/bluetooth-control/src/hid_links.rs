//! Classic *input* bonds in fsd's private `bluetooth` directory. Distinct from `links`:
//! audio/link keys, LE keys and a discovery's class must never authorize a keyboard on the seat.
//! Only the paired role is restored; discovery cannot widen it.

use crate::{Device, Error, Result, Transport, flag, wire};
use alloc::vec::Vec;
use bt_host::hidp::Device as Role;

pub const FILE: &str = "hid-links";
const MAGIC: &[u8; 8] = b"DBTHID01";
const HEADER: usize = 16;
const RECORD: usize = wire::DEVICE_BYTES + 16;
pub const MAX: usize = 4;
pub const MAX_BYTES: usize = HEADER + MAX * RECORD;

#[derive(Clone)]
pub struct Bond {
    pub device: Device,
    pub key: [u8; 16],
}

impl Bond {
    pub fn new(mut device: Device, key: [u8; 16]) -> Result<Self> {
        if device.id.transport != Transport::Classic
            || device.id.address == [0; 6]
            || device.id.address_type != 0
            || Role::from_class(device.class).is_none()
            || key == [0; 16]
        {
            return Err(Error::Malformed);
        }
        device.rssi = None;
        device.flags = flag::INPUT | flag::PAIRED | flag::CONNECTABLE;
        Ok(Self { device, key })
    }
}

pub fn encode(list: &[Bond]) -> Result<Vec<u8>> {
    if list.len() > MAX {
        return Err(Error::Limit);
    }
    let mut out = Vec::with_capacity(HEADER + list.len() * RECORD);
    out.extend(MAGIC);
    out.push(list.len() as u8);
    out.extend([0; 7]);
    for (i, b) in list.iter().enumerate() {
        if list[..i].iter().any(|v| v.device.id == b.device.id) {
            return Err(Error::Malformed);
        }
        let bond = Bond::new(b.device, b.key)?;
        out.extend(wire::encode_device(&bond.device)?);
        out.extend(bond.key);
    }
    Ok(out)
}

pub fn decode(data: &[u8]) -> Result<Vec<Bond>> {
    if data.len() < HEADER
        || data.len() > MAX_BYTES
        || &data[..8] != MAGIC
        || data[9..16] != [0; 7]
        || data.len() != HEADER + usize::from(data[8]) * RECORD
    {
        return Err(Error::Malformed);
    }
    let mut list = Vec::<Bond>::new();
    for r in data[HEADER..].chunks_exact(RECORD) {
        let d = wire::decode_device(&r[..wire::DEVICE_BYTES])?;
        let bond = Bond::new(d, r[wire::DEVICE_BYTES..].try_into().map_err(|_| Error::Malformed)?)?;
        if bond.device != d || list.iter().any(|v| v.device.id == d.id) {
            return Err(Error::Malformed);
        }
        list.push(bond);
    }
    Ok(list)
}

pub trait Store {
    fn load(&mut self) -> Result<Vec<Bond>>;
    fn save(&mut self, bonds: &[Bond]) -> Result<()>;
}

impl Store for crate::links::Files {
    fn load(&mut self) -> Result<Vec<Bond>> {
        let Some(mut bytes) = self.read_private(FILE, MAX_BYTES).map_err(|_| Error::Unavailable)? else {
            return Ok(Vec::new());
        };
        let list = decode(&bytes);
        bytes.fill(0);
        list
    }
    fn save(&mut self, bonds: &[Bond]) -> Result<()> {
        let mut bytes = encode(bonds)?;
        let saved = self
            .replace_private(FILE, "hid-links.pending", &mut bytes)
            .map_err(|_| Error::Unavailable);
        bytes.fill(0);
        saved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceId, Name};
    fn bond() -> Bond {
        let d = Device {
            id: DeviceId {
                transport: Transport::Classic,
                address_type: 0,
                address: [1, 2, 3, 4, 5, 6],
            },
            flags: flag::CONNECTED,
            rssi: Some(-20),
            appearance: 0,
            class: 0x0540,
            name: Name::new("Input"),
        };
        Bond::new(d, core::array::from_fn(|i| i as u8)).unwrap()
    }
    #[test]
    fn private_hid_bonds_restore_only_the_authorized_input_role() {
        let b = bond();
        let bytes = encode(core::slice::from_ref(&b)).unwrap();
        let r = decode(&bytes).unwrap();
        assert!(r[0].device == b.device && r[0].key == b.key);
        assert_eq!(r[0].device.flags, flag::INPUT | flag::PAIRED | flag::CONNECTABLE);
        assert!(encode(&[b.clone(), b.clone()]).is_err());
        for end in 0..bytes.len() {
            assert!(decode(&bytes[..end]).is_err());
        }
        let mut b = b;
        b.device.class = 0x0404;
        assert!(encode(&[b]).is_err());
    }
}
