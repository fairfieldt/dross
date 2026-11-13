// SPDX-License-Identifier: GPL-2.0-only
//! CS42L84 headphone codec identification, from Asahi Linux 6ba0637d
//! sound/soc/codecs/cs42l84.{c,h}. Read-only: no reset, register write, mic
//! bias or headset detection.
use crate::Bus;
use crate::i2c::{Controller, Fault, Registers};

pub const ADDRESS: u8 = Bus::JACK_CODEC;
/// Three ID bytes from here; Cirrus packs them as b0<<12 | b1<<4 | b2>>4.
pub const DEVID: u16 = 0x0000;
pub const REVID: u16 = 0x73fe;
pub const CHIP_ID: u32 = 0x42a84;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Transport(Fault),
    WrongChip(u32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub devid: u32,
    pub revision: u8,
}

pub const fn device_id(bytes: [u8; 3]) -> u32 {
    (bytes[0] as u32) << 12 | (bytes[1] as u32) << 4 | (bytes[2] as u32) >> 4
}

pub fn identify<R: Registers>(bus: &mut Controller<R>) -> Result<Identity, Error> {
    let mut bytes = [0u8; 3];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = bus.read_byte16(ADDRESS, DEVID + i as u16).map_err(Error::Transport)?;
    }
    let devid = device_id(bytes);
    if devid != CHIP_ID {
        return Err(Error::WrongChip(devid));
    }
    let revision = bus.read_byte16(ADDRESS, REVID).map_err(Error::Transport)?;
    Ok(Identity { devid, revision })
}
