// SPDX-License-Identifier: GPL-2.0-only
//! CS42L84 headphone codec, from Asahi Linux 6ba0637d sound/soc/codecs/cs42l84.{c,h}:
//! identification, its reset pin, and tip sense (plug detection). No ring sense,
//! headset or microphone detection, and the headset bias stays disconnected.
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

pub const MIC_DET_CTL4: u16 = 0x1477;
pub const HS_SWITCH_CTL: u16 = 0x1812;
/// HS_SWITCH_CTL with HSBIAS connected to neither HS3 nor HS4, as Linux starts.
pub const HS_SWITCH_NO_BIAS: u8 = 0xf3;
const DEBOUNCE_125MS: u8 = 0b001;
const DEBOUNCE_500MS: u8 = 0b011;
/// Tip sense as Linux sets it up (cs42l84_setup_plug_detect), without the ring:
/// (register, mask, value). Inverted tip sense, 500 ms rise and 125 ms fall
/// debounce, short-detect mode, the tip/ring sense block on.
pub const TIP_SENSE: [(u16, u8, u8); 4] = [
    (MIC_DET_CTL4, 1 << 1, 1 << 1),
    (TIP_SENSE_CTL2, 0b11 << 6, 0b11 << 6),
    (TIP_SENSE_CTL, 0xbf, 1 << 7 | DEBOUNCE_125MS << 3 | DEBOUNCE_500MS),
    (MSM_BLOCK_EN3, 1 << 3, 1 << 3),
];
/// Reset pin 12's register in the nub pin controller page.
pub const RESET_PIN_OFFSET: u64 = 4 * 12;
/// The pin register driving the reset high (released) as Linux's
/// apple_gpio_direction_output does: GPIO output mode, data 1, no peripheral
/// function or input enable; pull, drive and the rest unchanged.
pub const fn released(raw: u32) -> u32 {
    const MASK: u32 = 0x60 | 0xe | 1 | 1 << 9;
    (raw & !MASK) | 1 << 1 | 1
}
pub const fn reset_released(raw: u32) -> bool {
    raw & (0x60 | 0xe | 1) == 1 << 1 | 1
}
fn update<R: Registers>(bus: &mut Controller<R>, register: u16, mask: u8, value: u8) -> Result<u8, Error> {
    let old = bus.read_byte16(ADDRESS, register).map_err(Error::Transport)?;
    let new = (old & !mask) | (value & mask);
    if new != old {
        bus.write_byte16(ADDRESS, register, new).map_err(Error::Transport)?;
    }
    Ok(new)
}
/// Disconnect the headset bias, then turn tip sense on. Returns the plug-detect
/// registers afterwards, in `OBSERVED` order.
pub fn setup_tip_sense<R: Registers>(bus: &mut Controller<R>) -> Result<[u8; 4], Error> {
    bus.write_byte16(ADDRESS, HS_SWITCH_CTL, HS_SWITCH_NO_BIAS).map_err(Error::Transport)?;
    for (register, mask, value) in TIP_SENSE {
        update(bus, register, mask, value)?;
    }
    observe(bus)
}
