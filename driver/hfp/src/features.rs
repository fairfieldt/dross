//! HFP's feature bit maps and codec identifiers (HFP 1.8 §4.36.1, §4.36.2, §4.11).
//!
//! The two bit maps are not the same: a hands-free unit's bit 7 is codec negotiation while an audio
//! gateway's is enhanced call control, and the gateway's codec negotiation is bit 9. Reading one
//! with the other's constants is the classic way to negotiate the wrong codec, so they are separate
//! modules here and never cast into each other.

use bt_host::sco::Voice;

pub mod ag {
    /// Three-way calling.
    pub const THREE_WAY: u16 = 0x0001;
    /// Echo cancellation or noise reduction.
    pub const EC_NR: u16 = 0x0002;
    /// Voice recognition activation (HFP 1.8 §4.24, `AT+BVRA`).
    pub const VOICE_RECOGNITION: u16 = 0x0004;
    /// In-band ring tone.
    pub const IN_BAND_RING: u16 = 0x0008;
    /// Attach a number to a voice tag.
    pub const VOICE_TAG: u16 = 0x0010;
    /// Reject a call.
    pub const REJECT_CALL: u16 = 0x0020;
    /// Enhanced call status.
    pub const ENHANCED_CALL_STATUS: u16 = 0x0040;
    /// Enhanced call control.
    pub const ENHANCED_CALL_CONTROL: u16 = 0x0080;
    /// Extended error result codes (`+CME ERROR`).
    pub const EXTENDED_ERRORS: u16 = 0x0100;
    /// Codec negotiation (`AT+BAC`, `AT+BCS`, HFP 1.8 §4.11).
    pub const CODEC_NEGOTIATION: u16 = 0x0200;
    /// HF indicators.
    pub const HF_INDICATORS: u16 = 0x0400;
    /// eSCO S4 (and T2) settings.
    pub const ESCO_S4: u16 = 0x0800;
}

pub mod hf {
    /// Echo cancellation or noise reduction.
    pub const EC_NR: u16 = 0x0001;
    /// Call waiting or three-way calling.
    pub const THREE_WAY: u16 = 0x0002;
    /// Calling line identification.
    pub const CLI: u16 = 0x0004;
    /// Voice recognition activation.
    pub const VOICE_RECOGNITION: u16 = 0x0008;
    /// Remote volume control.
    pub const REMOTE_VOLUME: u16 = 0x0010;
    /// Enhanced call status.
    pub const ENHANCED_CALL_STATUS: u16 = 0x0020;
    /// Enhanced call control.
    pub const ENHANCED_CALL_CONTROL: u16 = 0x0040;
    /// Codec negotiation.
    pub const CODEC_NEGOTIATION: u16 = 0x0080;
    /// HF indicators.
    pub const HF_INDICATORS: u16 = 0x0100;
    /// eSCO S4 (and T2) settings.
    pub const ESCO_S4: u16 = 0x0200;
}

/// What this gateway claims in `+BRSF`. It serves one thing: a headset microphone for voice
/// recognition. It has no telephony, so it claims no call handling, no in-band ringing, no voice
/// tags and no call-status indicators beyond the mandatory set. It does claim codec negotiation,
/// because choosing mSBC over CVSD is the whole point of the audio path, and extended error codes,
/// because it answers unknown commands with `+CME ERROR` where one applies.
pub const GATEWAY: u16 = ag::VOICE_RECOGNITION | ag::EXTENDED_ERRORS | ag::CODEC_NEGOTIATION;

/// HFP's codec identifiers ([`Codec::id`]).
pub const CODEC_CVSD: u8 = 1;
pub const CODEC_MSBC: u8 = 2;

/// A codec an HFP audio link can carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Codec {
    /// Mandatory narrowband, 8 kHz, coded by the controller as CVSD.
    Cvsd,
    /// Optional wideband, 16 kHz, coded by the controller as transparent mSBC.
    Msbc,
}

impl Codec {
    /// The identifier `AT+BAC` and `AT+BCS` carry.
    pub const fn id(self) -> u8 {
        match self {
            Codec::Cvsd => CODEC_CVSD,
            Codec::Msbc => CODEC_MSBC,
        }
    }

    /// From an identifier, if it is one this gateway has.
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            CODEC_CVSD => Some(Codec::Cvsd),
            CODEC_MSBC => Some(Codec::Msbc),
            _ => None,
        }
    }

    /// The HCI voice setting that asks for this codec's air coding (E §7.3.26).
    pub const fn voice(self) -> Voice {
        match self {
            Codec::Cvsd => Voice::Cvsd,
            Codec::Msbc => Voice::Transparent,
        }
    }

    /// The sample rate the codec carries, in Hz.
    pub const fn rate(self) -> u32 {
        match self {
            Codec::Cvsd => 8_000,
            Codec::Msbc => 16_000,
        }
    }

    /// The band's name, as the plans and the console write it.
    pub const fn band(self) -> &'static str {
        match self {
            Codec::Cvsd => "narrowband",
            Codec::Msbc => "wideband",
        }
    }
}

/// The codecs a hands-free unit listed in `AT+BAC`, as a set of identifiers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Codecs(u16);

impl Codecs {
    /// Records one identifier; identifiers this gateway does not have are kept, so that a report can
    /// say what the headset offered, but they never become a [`Codec`].
    pub fn insert(&mut self, id: u8) {
        if id < 16 {
            self.0 |= 1 << id;
        }
    }
    pub fn has(self, id: u8) -> bool {
        id < 16 && self.0 & (1 << id) != 0
    }
    /// Whether the set names this codec.
    pub fn contains(self, codec: Codec) -> bool {
        self.has(codec.id())
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    /// The identifiers in the set, ascending.
    pub fn ids(self) -> impl Iterator<Item = u8> {
        (0u8..16).filter(move |id| self.has(*id))
    }
}
