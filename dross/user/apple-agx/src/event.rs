// SPDX-License-Identifier: GPL-2.0-or-later
//! Checked G14/13.5 event messages and stamp arithmetic.
//!
//! Derived from Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d
//! asahi/{event.rs,fw/event.rs,fw/channels.rs}. These types never read live RAM.
use crate::{
    Error,
    bootstrap::Region,
    mailbox::QueueKind,
    uat::{ContextId, GpuVa},
};

pub const SLOT_COUNT: u8 = 128;
pub const MESSAGE_BYTES: usize = 0x38;
pub const STAMP_BYTES: usize = 4;
pub const STAMP_ARRAY_BYTES: usize = SLOT_COUNT as usize * STAMP_BYTES;

pub fn initial_shared_stamps() -> [u8; STAMP_ARRAY_BYTES] {
    let mut out = [0; STAMP_ARRAY_BYTES];
    for slot in 0..SLOT_COUNT {
        let offset = slot as usize * STAMP_BYTES;
        out[offset..offset + STAMP_BYTES].copy_from_slice(&((slot as u32) << 24).to_le_bytes());
    }
    out
}
pub fn stamp_region(array: Region, slot: Slot) -> Result<Region, Error> {
    array.require(STAMP_ARRAY_BYTES, 4)?;
    Region::new(
        GpuVa::new(array.address().raw() + slot.stamp_offset() as u64)?,
        STAMP_BYTES as u64,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot(u8);
impl Slot {
    pub fn new(slot: u32) -> Result<Self, Error> {
        if slot < u32::from(SLOT_COUNT) {
            Ok(Self(slot as u8))
        } else {
            Err(Error::Index)
        }
    }
    pub const fn number(self) -> u32 {
        self.0 as u32
    }
    pub const fn stamp_offset(self) -> usize {
        self.0 as usize * STAMP_BYTES
    }
    /// Aurora's shared initial stamp. The separate firmware-private stamp is zero.
    pub const fn initial_stamp(self) -> StampValue {
        StampValue((self.0 as u32) << 24)
    }
}

/// A wrapping firmware counter, not a globally ordered integer.
/// Comparison is meaningful within a window of fewer than 2^23 command steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StampValue(u32);
impl StampValue {
    pub const fn from_raw(value: u32) -> Self {
        Self(value)
    }
    pub const fn raw(self) -> u32 {
        self.0
    }
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(0x100))
    }
    pub const fn delta(self, earlier: Self) -> i32 {
        (self.0.wrapping_sub(earlier.0) as i32) >> 8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags([u32; 4]);
impl Flags {
    pub const fn from_words(words: [u32; 4]) -> Self {
        Self(words)
    }
    pub const fn words(self) -> [u32; 4] {
        self.0
    }
    pub const fn contains(self, slot: Slot) -> bool {
        self.0[slot.0 as usize / 32] & (1 << (slot.0 % 32)) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelError {
    Memory,
    DmKill,
    Aborted,
    Unk3,
    Unknown(u32),
}

/// Every message is decoded from bytes rather than transmuted into a Rust enum.
/// A Flag is a notification to inspect the shared stamp; it does not prove completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Fault {
        payload: [u8; 0x34],
    },
    Flag {
        firing: Flags,
        auxiliary: u16,
    },
    Timeout {
        counter: u32,
        opaque: u32,
        slot: Option<Slot>,
    },
    GrowTvb {
        context: ContextId,
        buffer_slot: u32,
        counter: u32,
    },
    ChannelError {
        error: ChannelError,
        pipe: QueueKind,
        slot: Slot,
        value: StampValue,
    },
    Unknown {
        tag: u32,
        payload: [u8; 0x34],
    },
}
impl Event {
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != MESSAGE_BYTES {
            return Err(Error::Length);
        }
        let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let payload = || bytes[4..].try_into().unwrap();
        Ok(match word(0) {
            0 => Self::Fault { payload: payload() },
            1 => Self::Flag {
                firing: Flags([word(4), word(8), word(12), word(16)]),
                auxiliary: u16::from_le_bytes(bytes[0x14..0x16].try_into().unwrap()),
            },
            4 => Self::Timeout {
                counter: word(4),
                opaque: word(8),
                slot: match word(12) as i32 {
                    -1 => None,
                    number if number >= 0 => Some(Slot::new(number as u32)?),
                    _ => return Err(Error::Index),
                },
            },
            7 => Self::GrowTvb {
                context: ContextId::new(u8::try_from(word(4)).map_err(|_| Error::Context)?)?,
                buffer_slot: word(8),
                counter: word(12),
            },
            8 => Self::ChannelError {
                error: match word(4) {
                    0 => ChannelError::Memory,
                    1 => ChannelError::DmKill,
                    2 => ChannelError::Aborted,
                    3 => ChannelError::Unk3,
                    other => ChannelError::Unknown(other),
                },
                pipe: match word(8) {
                    0 => QueueKind::Tiler,
                    1 => QueueKind::Render,
                    2 => QueueKind::Compute,
                    _ => return Err(Error::Channel),
                },
                slot: Slot::new(word(12))?,
                value: StampValue(word(16)),
            },
            tag => Self::Unknown {
                tag,
                payload: payload(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_wrap_and_flags_cover_exactly_128_slots() {
        assert_eq!(Slot::new(128), Err(Error::Index));
        assert_eq!(Slot::new(127).unwrap().initial_stamp().raw(), 0x7f000000);
        let before = StampValue::from_raw(0xffffff00);
        let after = before.next();
        assert_eq!(after.raw(), 0);
        assert_eq!(after.delta(before), 1);
        assert_eq!(before.delta(after), -1);
        let flags = Flags::from_words([0x80000001, 1, 0, 0x80000000]);
        for number in 0..128 {
            assert_eq!(
                flags.contains(Slot::new(number).unwrap()),
                [0, 31, 32, 127].contains(&number)
            );
        }
        // The low status byte is excluded from the signed command-step delta.
        assert_eq!(
            StampValue::from_raw(0x100ff).delta(StampValue::from_raw(0x10000)),
            0
        );
    }

    #[test]
    fn decoding_checks_extent_indices_and_preserves_unknown_tags() {
        assert_eq!(Event::decode(&[0; 55]), Err(Error::Length));
        let mut bytes = [0; MESSAGE_BYTES];
        bytes[0] = 4;
        bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            Event::decode(&bytes),
            Ok(Event::Timeout { slot: None, .. })
        ));
        bytes[12..16].copy_from_slice(&128u32.to_le_bytes());
        assert_eq!(Event::decode(&bytes), Err(Error::Index));
        bytes[0] = 8;
        bytes[8] = 3;
        assert_eq!(Event::decode(&bytes), Err(Error::Channel));
        bytes.fill(0xa5);
        assert!(
            matches!(Event::decode(&bytes), Ok(Event::Unknown {tag:0xa5a5a5a5, payload}) if payload == [0xa5;0x34])
        );
    }
}
