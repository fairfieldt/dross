// SPDX-License-Identifier: GPL-2.0-or-later
//! Application-endpoint envelopes from m1n1 fw/agx/__init__.py at cf37927d.
use crate::{Error, uat::GpuVa};

pub const FIRMWARE_ENDPOINT: u8 = 0x20;
pub const DOORBELL_ENDPOINT: u8 = 0x21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    endpoint: u8,
    word: u64,
}
impl Message {
    pub const fn endpoint(self) -> u8 {
        self.endpoint
    }
    pub const fn word(self) -> u64 {
        self.word
    }
}

pub fn initdata(address: GpuVa) -> Message {
    // Firmware expects the low 44 bits of the canonical pointer, not just its raw 40-bit VA.
    Message {
        endpoint: FIRMWARE_ENDPOINT,
        word: (0x81 << 48) | (address.canonical() & 0xfff_ffffffff),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum QueueKind {
    Tiler = 0,
    Render = 1,
    Compute = 2,
}

pub fn queue_doorbell(priority: u8, kind: QueueKind) -> Result<Message, Error> {
    if priority >= 4 {
        return Err(Error::Priority);
    }
    Ok(doorbell(((priority as u16) << 2) | kind as u16))
}
const fn doorbell(channel: u16) -> Message {
    Message {
        endpoint: DOORBELL_ENDPOINT,
        word: (0x83 << 48) | channel as u64,
    }
}
pub const fn kick_firmware() -> Message {
    doorbell(0x10)
}
pub const fn device_control() -> Message {
    doorbell(0x11)
}
pub const fn firmware_control() -> Message {
    Message {
        endpoint: DOORBELL_ENDPOINT,
        word: 0x84 << 48,
    }
}

/// This recognizes only the empty channel-event notification; other messages require the owner's handling.
pub const fn is_channel_event(endpoint: u8, word: u64) -> bool {
    endpoint == FIRMWARE_ENDPOINT && word == 0x42 << 48
}
