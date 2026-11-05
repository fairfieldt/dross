// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Bounded legacy station management-frame codec; no cryptography or I/O.
use crate::{Error, Result};
use alloc::vec::Vec;
pub const RSN_IE: &[u8] = &[48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
#[derive(Clone, Copy)]
pub struct Peer {
    pub own: [u8; 6],
    pub bssid: [u8; 6],
}
/// An owned beacon snapshot. SSID/BSSID selection and cipher checks happen
/// before any authentication frame or credential-dependent material is sent.
pub struct Candidate {
    pub bssid: [u8; 6],
    pub interval: u16,
    pub signal: i8,
    pub rates: Vec<u8>,
    pub rsn_ie: Vec<u8>,
    pub rsnxe_ie: Vec<u8>,
}
impl Candidate {
    pub fn from_beacon(
        beacon: &crate::rx::Beacon<'_>,
        received_channel: Option<u8>,
        signal: Option<i8>,
        ssid: &[u8],
        channel: u8,
        bssid: Option<[u8; 6]>,
    ) -> Result<Option<Self>> {
        if beacon.ssid != ssid
            || beacon.channel.or(received_channel) != Some(channel)
            || bssid.is_some_and(|address| address != beacon.bssid)
        {
            return Ok(None);
        }
        if beacon.bssid[0] & 1 != 0
            || beacon.bssid == [0; 6]
            || beacon.capability & 0x13 != 0x11
            || beacon.interval == 0
        {
            return Err(Error::InvalidFrame);
        }
        let rsn = beacon.rsn.ok_or(Error::InvalidConfiguration)?;
        if !supports_wpa2_ccmp(rsn)? || rsn.len() > 255 {
            return Err(Error::InvalidConfiguration);
        }
        let mut rates = beacon.rates.to_vec();
        rates.extend_from_slice(beacon.extended_rates);
        // The encoder also rejects an unsupported mandatory rate.
        let peer = Peer { own: [2, 0, 0, 0, 0, 1], bssid: beacon.bssid };
        peer.association(&mut [0; 256], 0, ssid, &rates)?;
        let mut rsn_ie = alloc::vec![48, rsn.len() as u8];
        rsn_ie.extend_from_slice(rsn);
        let rsnxe_ie = if let Some(payload) = beacon.rsnxe {
            if payload.is_empty() || payload.len() > 255 {
                return Err(Error::InvalidFrame);
            }
            let mut ie = alloc::vec![244, payload.len() as u8];
            ie.extend_from_slice(payload);
            ie
        } else {
            Vec::new()
        };
        Ok(Some(Self {
            bssid: beacon.bssid,
            interval: beacon.interval,
            signal: signal.unwrap_or(-120),
            rates,
            rsn_ie,
            rsnxe_ie,
        }))
    }
}
impl Peer {
    fn valid(&self) -> bool {
        [self.own, self.bssid].iter().all(|address| address[0] & 1 == 0 && address.iter().any(|&b| b != 0))
    }
    fn header(&self, out: &mut [u8], subtype: u8, sequence: u16, length: usize) -> Result<()> {
        if !self.valid() || sequence > 4095 {
            return Err(Error::InvalidConfiguration);
        }
        let bytes = out.get_mut(..length).ok_or(Error::Truncated)?;
        bytes.fill(0);
        bytes[0] = subtype;
        bytes[4..10].copy_from_slice(&self.bssid);
        bytes[10..16].copy_from_slice(&self.own);
        bytes[16..22].copy_from_slice(&self.bssid);
        bytes[22..24].copy_from_slice(&(sequence << 4).to_le_bytes());
        Ok(())
    }
    /// Open System Authentication, transaction1. WPA2 performs RSN authentication
    /// after association; SAE/FT algorithms must use a separate implementation.
    pub fn authentication(&self, out: &mut [u8], sequence: u16) -> Result<usize> {
        self.header(out, 0xb0, sequence, 30)?;
        out[26] = 1;
        Ok(30)
    }
    /// Legacy non-PMF station leaving the ESS, IEEE802.11 reason3. This path
    /// only admits WPA2 peers without mandatory protected management frames.
    pub fn deauthentication(&self,out:&mut [u8],sequence:u16)->Result<usize> {
        self.header(out,0xc0,sequence,26)?;
        out[24..26].copy_from_slice(&3u16.to_le_bytes());
        Ok(26)
    }
    /// A legacy 5GHz association request with OFDM6..54 rates, no WMM/HT or PMF.
    /// The AP must first pass `supports_wpa2_ccmp`; no protected-only AP fallback.
    pub fn association(&self, out: &mut [u8], sequence: u16, ssid: &[u8], ap_rates: &[u8]) -> Result<usize> {
        if ssid.len() > 32 || ap_rates.is_empty() || ap_rates.len() > 263 {
            return Err(Error::InvalidConfiguration);
        }
        let mut rates = [1, 8, 12, 18, 24, 36, 48, 72, 96, 108];
        for &rate in ap_rates {
            if let Some(ours) = rates[2..].iter_mut().find(|ours| **ours & 0x7f == rate & 0x7f) {
                *ours |= rate & 0x80;
            } else if rate & 0x80 != 0 {
                return Err(Error::InvalidConfiguration);
            }
        }
        let length = 28 + 2 + ssid.len() + rates.len() + RSN_IE.len();
        self.header(out, 0x00, sequence, length)?;
        out[24..26].copy_from_slice(&0x0411u16.to_le_bytes()); // ESS/privacy/shortslot
        out[26..28].copy_from_slice(&10u16.to_le_bytes());
        out[28] = 0;
        out[29] = ssid.len() as u8;
        let mut end = 30 + ssid.len();
        out[30..end].copy_from_slice(ssid);
        out[end..end + rates.len()].copy_from_slice(&rates);
        end += rates.len();
        out[end..end + RSN_IE.len()].copy_from_slice(RSN_IE);
        Ok(length)
    }
    pub fn response<'a>(&self, bytes: &'a [u8]) -> Result<Option<Response<'a>>> {
        if bytes.len() < 24 {
            return Err(Error::Truncated);
        }
        let control = u16::from_le_bytes(bytes[..2].try_into().unwrap());
        if control & 0x00fc != 0x00b0 && control & 0x00fc != 0x0010 {
            return Ok(None);
        }
        if control & 0xc703 != 0
            || bytes[22] & 15 != 0
            || bytes[4..10] != self.own
            || bytes[10..16] != self.bssid
            || bytes[16..22] != self.bssid
        {
            return Err(Error::InvalidFrame);
        }
        let body = bytes.get(24..30).ok_or(Error::Truncated)?;
        if control & 0x00fc == 0x00b0 {
            if body[..4] != [0, 0, 2, 0] {
                return Err(Error::InvalidFrame);
            }
            return Ok(Some(Response::Authentication { status: u16::from_le_bytes(body[4..6].try_into().unwrap()) }));
        }
        let status = u16::from_le_bytes(body[2..4].try_into().unwrap());
        let raw_aid = u16::from_le_bytes(body[4..6].try_into().unwrap());
        let aid = raw_aid & 0x3fff;
        if status == 0 && (raw_aid & 0xc000 != 0xc000 || !(1..=2007).contains(&aid)) {
            return Err(Error::InvalidFrame);
        }
        let ies = &bytes[30..];
        let mut cursor = ies;
        while !cursor.is_empty() {
            let length = *cursor.get(1).ok_or(Error::Truncated)? as usize;
            cursor = cursor.get(2 + length..).ok_or(Error::Truncated)?;
        }
        Ok(Some(Response::Association {
            status,
            aid,
            capability: u16::from_le_bytes(body[..2].try_into().unwrap()),
            ies,
        }))
    }
    /// Disassociation/deauthentication from the selected peer closes the RSN
    /// controlled port. Broadcast management frames from that peer also apply.
    pub fn disconnect(&self, bytes: &[u8]) -> Option<u16> {
        if bytes.len() < 26 {
            return None;
        }
        let fc = u16::from_le_bytes(bytes[..2].try_into().ok()?);
        if !matches!(fc & 0x00fc, 0x00a0 | 0x00c0)
            || fc & 0xc703 != 0
            || bytes[22] & 15 != 0
            || (bytes[4..10] != self.own && bytes[4..10] != [255; 6])
            || bytes[10..16] != self.bssid
            || bytes[16..22] != self.bssid
        {
            return None;
        }
        Some(u16::from_le_bytes(bytes[24..26].try_into().ok()?))
    }
}
/// Linux port0 register layout and receive policy, with hardware encryption
/// explicitly disabled because the unchanged hostap CCMP code owns each key/PN.
/// No TX queue is enabled here. Call only after pre-TX RF calibration.
pub fn configure_port(io: &mut impl crate::Io, peer: Peer, aid: Option<u16>, interval: u16) -> Result<()> {
    if !peer.valid() || aid.is_some_and(|aid| !(1..=2007).contains(&aid)) || interval == 0 {
        return Err(Error::InvalidConfiguration);
    }
    for (start, address) in [(0x0610u16, peer.own), (0x0618, peer.bssid)] {
        for (index, byte) in address.into_iter().enumerate() {
            io.write8(start + index as u16, byte);
        }
    }
    io.update32(0x0100, 3 << 16, if aid.is_some() { 2 << 16 } else { 0 });
    io.update32(0x06a8, 0x7ff, aid.unwrap_or(0) as u32);
    io.update8(0x0550, 0x18, 0x18); // receive beacon, keep TSF update disabled
    io.update8(0x0680, 0x0c, 0); // SEC_CONFIG TX/RX encryption enable
    io.write32(0x0620, u32::MAX);
    io.write32(0x0624, u32::MAX);
    // APP_FCS/MIC/ICV/PHY, PKTCTL_DLEN, HTC_LOC_CTRL, broadcast/multicast/own.
    // BSSID validation is done on complete MPDUs before handing them to RSN.
    io.write32(0x0608, 0xf010400e);
    io.write16(0x06a0, 0xffff); // all management subtypes
    io.write16(0x06a2, 0); // no control packets delivered to host
    io.write16(0x06a4, 0xffff); // legacy data/EAPOL; software rejects other types
    io.update32(0x0440, 0xfffff, 0x150); // Linux RRSR_INIT_5G: 6/12/24Mbps ACK
    Ok(())
}
#[derive(Debug, PartialEq, Eq)]
pub enum Response<'a> {
    Authentication { status: u16 },
    Association { status: u16, aid: u16, capability: u16, ies: &'a [u8] },
}
struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let value = self.0.get(..length).ok_or(Error::Truncated)?;
        self.0 = &self.0[length..];
        Ok(value)
    }
    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn selectors(&mut self, desired: &[u8; 4]) -> Result<bool> {
        let count = self.word()? as usize;
        if count == 0 || count > 63 {
            return Err(Error::InvalidFrame);
        }
        Ok(self.take(count * 4)?.chunks_exact(4).any(|value| value == desired))
    }
}
/// RSN IE payload (without EID/length), requiring CCMP group/pairwise and PSK.
/// Reject MFPR so that the initial unprotected management implementation cannot
/// silently weaken a network that requires protected management frames.
pub fn supports_wpa2_ccmp(payload: &[u8]) -> Result<bool> {
    let mut cursor = Cursor(payload);
    if cursor.word()? != 1 {
        return Err(Error::InvalidFrame);
    }
    let group = cursor.take(4)? == [0, 15, 172, 4];
    let pairwise = cursor.selectors(&[0, 15, 172, 4])?;
    let psk = cursor.selectors(&[0, 15, 172, 2])?;
    let capabilities = if cursor.0.is_empty() { 0 } else { cursor.word()? };
    if !cursor.0.is_empty() {
        let count = cursor.word()? as usize;
        cursor.take(count.checked_mul(16).ok_or(Error::InvalidFrame)?)?;
        if !cursor.0.is_empty() {
            cursor.take(4)?;
        }
    }
    if !cursor.0.is_empty() {
        return Err(Error::InvalidFrame);
    }
    Ok(group && pairwise && psk && capabilities & (1 << 6) == 0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leaving_notification_has_exact_peer_sequence_and_reason_without_keys() {
        let p=Peer{own:[2,1,2,3,4,5],bssid:[2,6,7,8,9,10]};let mut b=[0u8;26];
        assert_eq!(p.deauthentication(&mut b,0x123),Ok(26));
        assert_eq!(&b[..4],&[0xc0,0,0,0]);assert_eq!(&b[4..10],&p.bssid);
        assert_eq!(&b[10..16],&p.own);assert_eq!(&b[16..22],&p.bssid);
        assert_eq!(&b[22..26],&[0x30,0x12,3,0]);
        assert!(p.deauthentication(&mut b[..25],1).is_err());
        assert!(p.deauthentication(&mut b,4096).is_err());
    }
    fn peer() -> Peer {
        Peer { own: [2, 0, 0, 0, 0, 1], bssid: [2, 0, 0, 0, 0, 2] }
    }
    #[test]
    fn management_codec_checks_peer_sequence_aid_and_every_ie_boundary() {
        let peer = peer();
        let mut frame = [0u8; 256];
        assert_eq!(peer.authentication(&mut frame, 4095).unwrap(), 30);
        assert_eq!(&frame[22..30], &[0xf0, 0xff, 0, 0, 1, 0, 0, 0]);
        assert!(peer.authentication(&mut frame, 4096).is_err());
        let rates = [0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c];
        let length = peer.association(&mut frame, 1, b"IEEE", &rates).unwrap();
        assert_eq!(&frame[28..34], &[0, 4, b'I', b'E', b'E', b'E']);
        assert!(peer.association(&mut frame[..length - 1], 1, b"IEEE", &rates).is_err());
        assert!(peer.association(&mut frame, 1, b"IEEE", &[0x82]).is_err());
        let own = peer.own;
        let bssid = peer.bssid;
        frame.fill(0);
        frame[0] = 0x10;
        frame[4..10].copy_from_slice(&own);
        frame[10..16].copy_from_slice(&bssid);
        frame[16..22].copy_from_slice(&bssid);
        frame[28..30].copy_from_slice(&0xc001u16.to_le_bytes());
        assert!(matches!(peer.response(&frame[..30]), Ok(Some(Response::Association { aid: 1, status: 0, .. }))));
        assert!(peer.response(&frame[..29]).is_err());
        frame[30] = 1;
        frame[31] = 2;
        assert!(peer.response(&frame[..33]).is_err());
        frame[28..30].copy_from_slice(&1u16.to_le_bytes());
        assert!(peer.response(&frame[..30]).is_err());
        frame[28..30].copy_from_slice(&0xc001u16.to_le_bytes());
        frame[4] ^= 1;
        assert!(peer.response(&frame[..30]).is_err());
    }
    #[test]
    fn rsn_rejects_truncation_wrong_cipher_and_required_pmf() {
        let mut ie = [1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
        assert_eq!(supports_wpa2_ccmp(&ie), Ok(true));
        for length in 0..18 {
            assert!(supports_wpa2_ccmp(&ie[..length]).is_err());
        }
        assert_eq!(supports_wpa2_ccmp(&ie[..18]), Ok(true));
        ie[18] = 0x40;
        assert_eq!(supports_wpa2_ccmp(&ie), Ok(false));
        ie[18] = 0;
        ie[17] = 8;
        assert_eq!(supports_wpa2_ccmp(&ie), Ok(false));
        ie[17] = 2;
        ie[6] = 255;
        assert!(supports_wpa2_ccmp(&ie).is_err());
    }
    #[test]
    fn candidate_binding_and_disconnect_cannot_cross_peer_channel_or_cipher() {
        let bssid = peer().bssid;
        let mut beacon = crate::rx::Beacon {
            bssid,
            ssid: b"IEEE",
            channel: Some(48),
            interval: 100,
            capability: 0x411,
            rsn: Some(&RSN_IE[2..]),
            rsnxe: None,
            rates: &[0x8c, 0x98, 0xb0],
            extended_rates: &[],
        };
        let candidate = Candidate::from_beacon(&beacon, None, Some(-50), b"IEEE", 48, Some(bssid)).unwrap().unwrap();
        assert_eq!(candidate.rsn_ie, RSN_IE);
        assert!(Candidate::from_beacon(&beacon, None, None, b"other", 48, None).unwrap().is_none());
        assert!(Candidate::from_beacon(&beacon, None, None, b"IEEE", 36, None).unwrap().is_none());
        assert!(Candidate::from_beacon(&beacon, None, None, b"IEEE", 48, Some([2, 0, 0, 0, 0, 3])).unwrap().is_none());
        beacon.rates = &[0x82];
        assert!(Candidate::from_beacon(&beacon, None, None, b"IEEE", 48, None).is_err());
        beacon.rates = &[0x8c];
        beacon.capability = 1;
        assert!(Candidate::from_beacon(&beacon, None, None, b"IEEE", 48, None).is_err());
        beacon.capability = 0x11;
        beacon.rsn = None;
        assert!(Candidate::from_beacon(&beacon, None, None, b"IEEE", 48, None).is_err());
        let peer = peer();
        let mut frame = [0; 26];
        frame[0] = 0xc0;
        frame[4..10].copy_from_slice(&peer.own);
        frame[10..16].copy_from_slice(&bssid);
        frame[16..22].copy_from_slice(&bssid);
        frame[24] = 3;
        assert_eq!(peer.disconnect(&frame), Some(3));
        frame[10] ^= 2;
        assert_eq!(peer.disconnect(&frame), None);
        frame[10] ^= 2;
        frame[4..10].fill(255);
        assert_eq!(peer.disconnect(&frame), Some(3));
        frame[1] = 0x40;
        assert_eq!(peer.disconnect(&frame), None);
    }
    #[test]
    fn station_port_never_unpauses_tx_or_enables_hardware_crypto() {
        use crate::{test_io::Mock, Io};
        let mut io = Mock::default();
        io.write8(0x522, 0xff);
        io.write8(0x680, 0xff);
        io.write32(0x100, 0xaaff);
        io.write32(0x6a8, 0xfffff800);
        configure_port(&mut io, peer(), None, 100).unwrap();
        assert_eq!(io.read32(0x100), 0xaaff);
        assert_eq!(io.read32(0x6a8), 0xfffff800);
        assert_eq!(io.read8(0x680), 0xf3);
        assert_eq!(io.read8(0x522), 0xff);
        configure_port(&mut io, peer(), Some(2007), 100).unwrap();
        assert_eq!(io.read32(0x100), 0x2aaff);
        assert_eq!(io.read32(0x6a8), 0xfffff800 | 2007);
        assert_eq!(io.read8(0x522), 0xff);
        assert!(configure_port(&mut io, peer(), Some(2008), 100).is_err());
    }
}
