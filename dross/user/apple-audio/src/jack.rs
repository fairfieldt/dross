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
/// Debounced plug state: bits 3:2 tip (3 plugged, 0 unplugged), bits 1:0 ring.
pub const TSRS_PLUG_STATUS: u16 = 0x1288;
pub const TIP_SENSE_CTL: u16 = 0x1283;
pub const TIP_SENSE_CTL2: u16 = 0x1473;
pub const MSM_BLOCK_EN3: u16 = 0x1802;
/// Read without side effects (not the read-to-clear interrupt status at 0x0400).
pub const OBSERVED: [u16; 4] = [TSRS_PLUG_STATUS, TIP_SENSE_CTL, TIP_SENSE_CTL2, MSM_BLOCK_EN3];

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

/// Tip state from TSRS_PLUG_STATUS, as Linux decodes it: Some(true) plugged, Some(false) unplugged,
/// None in transition.
pub const fn tip(status: u8) -> Option<bool> {
    match (status >> 2) & 3 {
        3 => Some(true),
        0 => Some(false),
        _ => None,
    }
}
/// The plug-detect registers as left by firmware, in `OBSERVED` order.
pub fn observe<R: Registers>(bus: &mut Controller<R>) -> Result<[u8; 4], Error> {
    let mut values = [0u8; 4];
    for (value, register) in values.iter_mut().zip(OBSERVED) {
        *value = bus.read_byte16(ADDRESS, register).map_err(Error::Transport)?;
    }
    Ok(values)
}
