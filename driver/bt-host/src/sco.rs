//! Synchronous connections (SCO and eSCO): the HCI commands that ask for one and the events that
//! say how it turned out. Section references: "E" Vol 4 Part E §7.1.26, §7.1.27, §7.7.32, §7.7.33.
//!
//! Where the audio itself goes is the controller's business. A controller can hand the payload to
//! the host as synchronous data packets, or drive its own PCM or SLIMbus port with it; both start
//! with the request below and are told of the result by the same two events. This module carries
//! no I/O and no audio: it encodes a request and parses the answer.
//!
//! Field layouts are those of Linux's `include/net/bluetooth/hci.h` (`setup_sync_conn_cp`,
//! `accept_sync_conn_req_cp`, `evt_sync_conn_complete`, `evt_sync_conn_changed`) and the Core
//! Specification tables named on each item.

use alloc::vec::Vec;

use crate::addr::Address;
use crate::hci::{self, opcode};
use crate::{Error, le16};

pub mod op {
    use super::opcode;
    /// E §7.1.26: ask the controller to set up a synchronous connection to the connected peer.
    pub const SETUP_SYNCHRONOUS_CONNECTION: u16 = opcode(0x01, 0x0028);
    /// E §7.1.27: accept a synchronous connection the peer asked for, by address.
    pub const ACCEPT_SYNCHRONOUS_CONNECTION: u16 = opcode(0x01, 0x0029);
    /// E §7.1.45: enhanced synchronous connection setup with explicit HCI (`0x00`) data paths.
    pub const ENHANCED_SETUP_SYNCHRONOUS_CONNECTION: u16 = opcode(0x01, 0x003D);
}

pub mod event_code {
    /// E §7.7.32.
    pub const SYNCHRONOUS_CONNECTION_COMPLETE: u8 = 0x2C;
    /// E §7.7.33.
    pub const SYNCHRONOUS_CONNECTION_CHANGED: u8 = 0x2D;
}

/// Synchronous connection packet type bits (E §7.1.26 Packet_Type; Assigned Numbers,
/// "Synchronous Connection Packet Type"). A SCO link takes the HV bits, an eSCO link the EV bits;
/// the two sets overlap, so they are named apart here.
pub mod packet {
    /// SCO, 1 slot, no CRC.
    pub const HV1: u16 = 0x0020;
    /// SCO, 2 slots, no CRC.
    pub const HV2: u16 = 0x0040;
    /// SCO, 3 slots, no CRC.
    pub const HV3: u16 = 0x0080;
    /// eSCO, 3 slots.
    pub const EV3: u16 = 0x0008;
    /// eSCO, 2 slots per packet.
    pub const TWO_EV3: u16 = 0x0040;
    /// eSCO, 3 slots per packet.
    pub const THREE_EV3: u16 = 0x0080;
    /// What a hands-free link asks for: the T2 eSCO settings of HFP 1.8 §4.31 (EV3 and 2-EV3).
    pub const ESCO_T2: u16 = EV3 | TWO_EV3;
}

/// Voice_Setting (E §7.3.26). Both values here agree on the input side (linear coding, two's
/// complement, 16-bit, bit position 0) and differ in the air coding format: CVSD is HFP's
/// mandatory narrowband codec at 8 kHz, transparent is what HFP wideband (mSBC) asks for at
/// 16 kHz. The values are BlueZ's `BT_VOICE_CVSD_16BIT` and `BT_VOICE_TRANSPARENT_16BIT`
/// (`lib/bluetooth/bluetooth.h`), which is what Linux sends on an HFP link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum Voice {
    /// CVSD, 16-bit two's complement.
    Cvsd = 0x0060,
    /// Transparent, 16-bit two's complement.
    Transparent = 0x0063,
}

/// Retransmission_Effort (E §7.1.26): 0x00 no retransmissions, 0x01 at least one, 0x02 at least
/// two, 0xFF no preference.
pub const RETRANSMISSION_NO_PREFERENCE: u8 = 0xFF;

/// What a synchronous connection is asked to carry (E §7.1.26): both bandwidths in bytes per
/// second, the latency bound in milliseconds, the voice setting, the retransmission effort and the
/// packet types. The controller may narrow any of it, and answers with what it gave in
/// [`Complete`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Params {
    pub transmit_bandwidth: u32,
    pub receive_bandwidth: u32,
    pub max_latency: u16,
    pub voice: Voice,
    pub retransmission_effort: u8,
    pub packet_type: u16,
}

impl Params {
    /// A hands-free audio link (HFP 1.8 §4.31, §5.3): eSCO, T2 packets, no latency preference. The
    /// bandwidth is the payload rate the air coding implies, in bytes per second: 8 kHz of 8-bit
    /// samples for CVSD, 16 kHz of 8-bit samples for the mSBC transport.
    pub const fn hands_free(voice: Voice) -> Self {
        let bandwidth = match voice {
            Voice::Cvsd => 8_000,
            Voice::Transparent => 16_000,
        };
        Params {
            transmit_bandwidth: bandwidth,
            receive_bandwidth: bandwidth,
            max_latency: 0xFFFF,
            voice,
            retransmission_effort: RETRANSMISSION_NO_PREFERENCE,
            packet_type: packet::ESCO_T2,
        }
    }

    /// Why this request can't be sent as it stands.
    pub fn validate(&self) -> Result<(), Error> {
        if self.packet_type == 0 || self.transmit_bandwidth == 0 || self.receive_bandwidth == 0 {
            return Err(Error::InvalidParameter);
        }
        // The largest voice setting the field carries is nine bits wide.
        if self.voice as u16 > 0x01FF {
            return Err(Error::InvalidParameter);
        }
        Ok(())
    }

    /// Setup_Synchronous_Connection parameters for `handle` (2 + 4 + 4 + 2 + 2 + 1 + 2 = 17
    /// bytes).
    pub fn encode(&self, handle: u16) -> Result<[u8; 17], Error> {
        self.validate()?;
        if handle > 0x0EFF {
            return Err(Error::InvalidParameter);
        }
        let mut b = [0u8; 17];
        b[0..2].copy_from_slice(&handle.to_le_bytes());
        b[2..6].copy_from_slice(&self.transmit_bandwidth.to_le_bytes());
        b[6..10].copy_from_slice(&self.receive_bandwidth.to_le_bytes());
        b[10..12].copy_from_slice(&self.max_latency.to_le_bytes());
        b[12..14].copy_from_slice(&(self.voice as u16).to_le_bytes());
        b[14] = self.retransmission_effort;
        b[15..17].copy_from_slice(&self.packet_type.to_le_bytes());
        Ok(b)
    }

    /// Accept_Synchronous_Connection_Request parameters for `peer`: the peer's address (6) and then
    /// the same fields as [`Params::encode`] without the handle (15), 21 bytes in all.
    pub fn accept_encode(&self, peer: Address) -> Result<[u8; 21], Error> {
        self.validate()?;
        let mut b = [0u8; 21];
        b[..6].copy_from_slice(&peer.0);
        b[6..10].copy_from_slice(&self.transmit_bandwidth.to_le_bytes());
        b[10..14].copy_from_slice(&self.receive_bandwidth.to_le_bytes());
        b[14..16].copy_from_slice(&self.max_latency.to_le_bytes());
        b[16..18].copy_from_slice(&(self.voice as u16).to_le_bytes());
        b[18] = self.retransmission_effort;
        b[19..21].copy_from_slice(&self.packet_type.to_le_bytes());
        Ok(b)
    }

    /// The HCI transport packet for [`op::SETUP_SYNCHRONOUS_CONNECTION`]: the packet type byte
    /// first, then the command header (Vol 4 Part A §2).
    pub fn setup_packet(&self, handle: u16) -> Result<Vec<u8>, Error> {
        Ok(command_packet(op::SETUP_SYNCHRONOUS_CONNECTION, &self.encode(handle)?))
    }

    /// Enhanced_Setup_Synchronous_Connection parameters (E §7.1.45, 59 bytes) explicitly routing
    /// both input and output audio over the HCI transport (`Input_Data_Path = 0x00`,
    /// `Output_Data_Path = 0x00`) instead of a controller's default PCM/SLIMbus port.
    pub fn encode_enhanced_hci(&self, handle: u16) -> Result<[u8; 59], Error> {
        self.validate()?;
        if handle > 0x0EFF {
            return Err(Error::InvalidParameter);
        }
        let (air_fmt, host_fmt, host_bw, coded_bits, pcm_fmt) = match self.voice {
            Voice::Cvsd => (0x02u8, 0x04u8, 16_000u32, 16u16, 0x02u8),
            Voice::Transparent => (0x03u8, 0x03u8, 8_000u32, 8u16, 0x00u8),
        };
        let mut b = [0u8; 59];
        b[0..2].copy_from_slice(&handle.to_le_bytes());
        b[2..6].copy_from_slice(&8_000u32.to_le_bytes());
        b[6..10].copy_from_slice(&8_000u32.to_le_bytes());
        b[10] = air_fmt; // Transmit_Coding_Format (5 bytes)
        b[15] = air_fmt; // Receive_Coding_Format (5 bytes)
        b[20..22].copy_from_slice(&60u16.to_le_bytes()); // Transmit_Codec_Frame_Size
        b[22..24].copy_from_slice(&60u16.to_le_bytes()); // Receive_Codec_Frame_Size
        b[24..28].copy_from_slice(&host_bw.to_le_bytes()); // Input_Bandwidth
        b[28..32].copy_from_slice(&host_bw.to_le_bytes()); // Output_Bandwidth
        b[32] = host_fmt; // Input_Coding_Format (5 bytes)
        b[37] = host_fmt; // Output_Coding_Format (5 bytes)
        b[42..44].copy_from_slice(&coded_bits.to_le_bytes()); // Input_Coded_Data_Size
        b[44..46].copy_from_slice(&coded_bits.to_le_bytes()); // Output_Coded_Data_Size
        b[46] = pcm_fmt; // Input_PCM_Data_Format (2's complement)
        b[47] = pcm_fmt; // Output_PCM_Data_Format (2's complement)
        b[48] = 0; // Input_PCM_Sample_Payload_MSB_Position
        b[49] = 0; // Output_PCM_Sample_Payload_MSB_Position
        b[50] = 0x00; // Input_Data_Path = HCI
        b[51] = 0x00; // Output_Data_Path = HCI
        b[52] = 0; // Input_Transport_Unit_Size
        b[53] = 0; // Output_Transport_Unit_Size
        b[54..56].copy_from_slice(&self.max_latency.to_le_bytes());
        b[56..58].copy_from_slice(&self.packet_type.to_le_bytes());
        b[58] = self.retransmission_effort;
        Ok(b)
    }

    /// The HCI transport packet for [`op::ENHANCED_SETUP_SYNCHRONOUS_CONNECTION`] with HCI paths.
    pub fn enhanced_setup_hci_packet(&self, handle: u16) -> Result<Vec<u8>, Error> {
        Ok(command_packet(
            op::ENHANCED_SETUP_SYNCHRONOUS_CONNECTION,
            &self.encode_enhanced_hci(handle)?,
        ))
    }

    /// The HCI transport packet for [`op::ACCEPT_SYNCHRONOUS_CONNECTION`].
    pub fn accept_packet(&self, peer: Address) -> Result<Vec<u8>, Error> {
        Ok(command_packet(op::ACCEPT_SYNCHRONOUS_CONNECTION, &self.accept_encode(peer)?))
    }
}

/// Type byte, opcode (little endian), parameter length, parameters (§5.4.1).
fn command_packet(op: u16, params: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(hci::COMMAND_HEADER + params.len());
    b.push(hci::PacketType::Command as u8);
    b.extend_from_slice(&op.to_le_bytes());
    b.push(params.len() as u8);
    b.extend_from_slice(params);
    b
}

/// Link_Type (E §7.7.32): 0 SCO, 2 eSCO. 1 is reserved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkType {
    Sco,
    Esco,
}

impl LinkType {
    fn parse(v: u8) -> Result<Self, Error> {
        match v {
            0x00 => Ok(LinkType::Sco),
            0x02 => Ok(LinkType::Esco),
            _ => Err(Error::Malformed),
        }
    }
}

/// Air_Mode (E §7.7.32): 0 u-law, 1 A-law, 2 CVSD, 3 transparent. It says which coding the
/// controller put on the air, which is how a host learns whether the codec it asked for is the one
/// it got.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AirMode {
    MuLaw,
    ALaw,
    Cvsd,
    Transparent,
}

impl AirMode {
    fn parse(v: u8) -> Result<Self, Error> {
        match v {
            0x00 => Ok(AirMode::MuLaw),
            0x01 => Ok(AirMode::ALaw),
            0x02 => Ok(AirMode::Cvsd),
            0x03 => Ok(AirMode::Transparent),
            _ => Err(Error::Malformed),
        }
    }
}

/// Synchronous_Connection_Complete (E §7.7.32): status, handle, peer, link type, transmission
/// interval, retransmission window, the codec frame sizes the controller accepted and the air mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Complete {
    pub status: u8,
    pub handle: u16,
    pub peer: Address,
    pub link_type: LinkType,
    /// Transmission_Interval, slots.
    pub transmission_interval: u8,
    /// Retransmission_Window, slots.
    pub retransmission_window: u8,
    /// Receive_Codec_Frame_Size, bytes.
    pub receive_codec_frame_size: u16,
    /// Transmit_Codec_Frame_Size, bytes.
    pub transmit_codec_frame_size: u16,
    pub air_mode: AirMode,
}

impl Complete {
    /// The event's parameters (17 bytes: 1 + 2 + 6 + 1 + 1 + 1 + 2 + 2 + 1).
    pub fn parse(p: &[u8]) -> Result<Self, Error> {
        if p.len() < 17 {
            return Err(Error::Malformed);
        }
        // The handle field's top four bits are flags (the packet status), not part of the
        // handle: they are the high nibble of its second byte.
        if p[2] & 0xF0 != 0 {
            return Err(Error::Malformed);
        }
        Ok(Complete {
            status: p[0],
            handle: le16(p, 1),
            peer: Address([p[3], p[4], p[5], p[6], p[7], p[8]]),
            link_type: LinkType::parse(p[9])?,
            transmission_interval: p[10],
            retransmission_window: p[11],
            receive_codec_frame_size: le16(p, 12),
            transmit_codec_frame_size: le16(p, 14),
            air_mode: AirMode::parse(p[16])?,
        })
    }

    /// Whether the controller set up the link with the coding that was asked for. A transparent
    /// request answered with CVSD is a different codec: narrowband audio that must not be handed on
    /// as though it were the wideband link that was asked for.
    pub fn agrees_with(&self, voice: Voice) -> bool {
        self.status == 0
            && matches!(
                (voice, self.air_mode),
                (Voice::Cvsd, AirMode::Cvsd) | (Voice::Transparent, AirMode::Transparent)
            )
    }
}

/// Synchronous_Connection_Changed (E §7.7.33): the controller changed the link's timing. Params are
/// 9 bytes: 1 + 2 + 1 + 1 + 2 + 2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Changed {
    pub status: u8,
    pub handle: u16,
    pub transmission_interval: u8,
    pub retransmission_window: u8,
    pub receive_codec_frame_size: u16,
    pub transmit_codec_frame_size: u16,
}

impl Changed {
    pub fn parse(p: &[u8]) -> Result<Self, Error> {
        if p.len() < 9 || p[2] & 0xF0 != 0 {
            return Err(Error::Malformed);
        }
        Ok(Changed {
            status: p[0],
            handle: le16(p, 1),
            transmission_interval: p[3],
            retransmission_window: p[4],
            receive_codec_frame_size: le16(p, 5),
            transmit_codec_frame_size: le16(p, 7),
        })
    }
}
