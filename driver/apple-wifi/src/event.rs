//! Exact big-endian brcmf_event_msg_be decoding. Firmware events have no join
//! generation: a future executor must fence/drain an earlier attempt rather
//! than relabel stale events with a new local request ID.
use crate::{Error, Result, be16, be32};
pub const MESSAGE_BYTES: usize = 48;
pub const SET_SSID: u32 = 0;
pub const DEAUTH: u32 = 5;
pub const DEAUTH_IND: u32 = 6;
pub const DISASSOC_IND: u32 = 12;
pub const LINK: u32 = 16;
pub const PSK_SUP: u32 = 46;
pub const ESCAN_RESULT: u32 = 69;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub version: u16,
    pub flags: u16,
    pub kind: u32,
    pub status: u32,
    pub reason: u32,
    pub auth_type: u32,
    pub peer: [u8; 6],
    pub interface: u8,
    pub bss_config: u8,
    pub data: &'a [u8],
}
impl<'a> Event<'a> {
    /// Input begins at event_msg_be, after the transport validates the Broadcom
    /// Ethernet envelope and copies the exact completed event buffer once.
    pub fn decode(b: &'a [u8]) -> Result<Self> {
        if b.len() < MESSAGE_BYTES {
            return Err(Error::Truncated);
        }
        let len = be32(b, 20) as usize;
        if len > 8192 || b.len() != MESSAGE_BYTES + len {
            return Err(Error::Malformed);
        }
        let version = be16(b, 0);
        if !matches!(version, 1 | 2) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            version,
            flags: be16(b, 2),
            kind: be32(b, 4),
            status: be32(b, 8),
            reason: be32(b, 12),
            auth_type: be32(b, 16),
            peer: b[24..30].try_into().unwrap(),
            interface: b[46],
            bss_config: b[47],
            data: &b[48..],
        })
    }
    /// These are evidence inputs, deliberately not an OETH/link-up decision.
    /// PSK offload requires BOTH association success and supplicant completion
    /// for the fenced current attempt (cfg80211.c:brcmf_is_linkup).
    pub fn station_fact(&self) -> StationFact {
        match self.kind {
            SET_SSID if self.status == 0 => StationFact::Associated,
            SET_SSID => StationFact::AssociationFailed,
            PSK_SUP if self.status == 6 => StationFact::SupplicantCompleted,
            PSK_SUP => StationFact::SupplicantNotCompleted,
            DEAUTH | DEAUTH_IND | DISASSOC_IND => StationFact::Disconnected,
            LINK if self.flags & 1 == 0 => StationFact::Disconnected,
            _ => StationFact::Other,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StationFact {
    Associated,
    AssociationFailed,
    SupplicantCompleted,
    SupplicantNotCompleted,
    Disconnected,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_network_byte_order_lengths_and_partial_auth_facts() {
        let mut b = [0; 48];
        b[..2].copy_from_slice(&2u16.to_be_bytes());
        b[4..8].copy_from_slice(&PSK_SUP.to_be_bytes());
        b[8..12].copy_from_slice(&6u32.to_be_bytes());
        assert_eq!(Event::decode(&b).unwrap().station_fact(), StationFact::SupplicantCompleted);
        b[8..12].copy_from_slice(&4u32.to_be_bytes());
        assert_eq!(Event::decode(&b).unwrap().station_fact(), StationFact::SupplicantNotCompleted);
        b[4..8].copy_from_slice(&LINK.to_be_bytes());
        b[2..4].copy_from_slice(&1u16.to_be_bytes());
        assert_eq!(Event::decode(&b).unwrap().station_fact(), StationFact::Other);
        for end in 0..48 {
            assert!(Event::decode(&b[..end]).is_err());
        }
        b[20..24].copy_from_slice(&1u32.to_be_bytes());
        assert_eq!(Event::decode(&b), Err(Error::Malformed));
    }
}
