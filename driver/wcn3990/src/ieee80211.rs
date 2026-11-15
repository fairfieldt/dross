//! IEEE 802.11-2020 management frames a WPA2-PSK station sends and parses up
//! to association, laid out as mac80211 builds them (ieee80211_send_auth,
//! ieee80211_send_assoc, ieee80211_send_deauth_disassoc): open-system
//! authentication, an association request for a non-HT, non-QoS CCMP/PSK
//! station, deauthentication, and the replies.
use crate::{Error, Result, le16};
use alloc::vec::Vec;

pub const FC_ASSOC_REQ: u16 = 0x0000;
pub const FC_ASSOC_RESP: u16 = 0x0010;
pub const FC_REASSOC_RESP: u16 = 0x0030;
pub const FC_DISASSOC: u16 = 0x00a0;
pub const FC_AUTH: u16 = 0x00b0;
pub const FC_DEAUTH: u16 = 0x00c0;
/// WLAN_CAPABILITY_*.
pub const CAP_ESS: u16 = 1 << 0;
pub const CAP_PRIVACY: u16 = 1 << 4;
pub const CAP_SHORT_PREAMBLE: u16 = 1 << 5;
pub const CAP_SHORT_SLOT_TIME: u16 = 1 << 10;
/// WLAN_REASON_DEAUTH_LEAVING.
pub const REASON_DEAUTH_LEAVING: u16 = 3;
/// RSN suite selectors (00-0F-AC:n).
pub const SUITE_CCMP: [u8; 4] = [0x00, 0x0f, 0xac, 4];
pub const SUITE_PSK: [u8; 4] = [0x00, 0x0f, 0xac, 2];
/// Our RSN element: version 1, group CCMP, pairwise CCMP, AKM PSK, no
/// capabilities (wpa_supplicant's default with PMF off).
pub const RSN_PSK_CCMP: [u8; 22] = [
    0x30, 20, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 2, 0, 0,
];

fn header(fc: u16, da: [u8; 6], sa: [u8; 6], bssid: [u8; 6]) -> Vec<u8> {
    let mut f = Vec::with_capacity(64);
    f.extend_from_slice(&fc.to_le_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&da);
    f.extend_from_slice(&sa);
    f.extend_from_slice(&bssid);
    // Sequence control: the firmware assigns sequence numbers.
    f.extend_from_slice(&[0, 0]);
    f
}
/// ieee80211_send_auth for WLAN_AUTH_OPEN, transaction 1, status 0, no IEs.
pub fn auth_open(bssid: [u8; 6], sa: [u8; 6]) -> Vec<u8> {
    let mut f = header(FC_AUTH, bssid, sa, bssid);
    f.extend_from_slice(&[0, 0, 1, 0, 0, 0]);
    f
}
/// ieee80211_send_deauth_disassoc (deauthentication, unprotected).
pub fn deauth(bssid: [u8; 6], sa: [u8; 6], reason: u16) -> Vec<u8> {
    let mut f = header(FC_DEAUTH, bssid, sa, bssid);
    f.extend_from_slice(&reason.to_le_bytes());
    f
}
/// Association request: capability, listen interval, then elements.
pub fn assoc_request(bssid: [u8; 6], sa: [u8; 6], capability: u16, listen_interval: u16, elements: &[u8]) -> Vec<u8> {
    let mut f = header(FC_ASSOC_REQ, bssid, sa, bssid);
    f.extend_from_slice(&capability.to_le_bytes());
    f.extend_from_slice(&listen_interval.to_le_bytes());
    f.extend_from_slice(elements);
    f
}

/// The elements of a beacon or probe response a station needs to join.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Elements {
    pub ssid: Option<Vec<u8>>,
    pub rates: Option<Vec<u8>>,
    pub ext_rates: Option<Vec<u8>>,
    pub ds_channel: Option<u8>,
    /// RSN element body (without ID and length).
    pub rsn: Option<Vec<u8>>,
}
pub fn elements(mut ies: &[u8]) -> Elements {
    let mut e = Elements::default();
    while ies.len() >= 2 {
        let (id, n) = (ies[0], ies[1] as usize);
        let Some(v) = ies.get(2..2 + n) else { break };
        match id {
            0 if e.ssid.is_none() && n <= 32 => e.ssid = Some(v.to_vec()),
            1 if e.rates.is_none() => e.rates = Some(v.to_vec()),
            3 if n == 1 => e.ds_channel = Some(v[0]),
            48 if e.rsn.is_none() => e.rsn = Some(v.to_vec()),
            50 if e.ext_rates.is_none() => e.ext_rates = Some(v.to_vec()),
            _ => {}
        }
        ies = &ies[2 + n..];
    }
    e
}
/// A beacon or probe response: fixed fields and elements.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Beacon {
    pub bssid: [u8; 6],
    pub beacon_interval: u16,
    pub capability: u16,
    pub elements: Elements,
}
pub fn parse_beacon(frame: &[u8]) -> Result<Option<Beacon>> {
    if frame.len() < 36 {
        return Err(Error::Length);
    }
    let fc = le16(&frame[..2])?;
    if (fc >> 2) & 3 != 0 || !matches!((fc >> 4) & 0xf, 5 | 8) {
        return Ok(None);
    }
    let mut bssid = [0; 6];
    bssid.copy_from_slice(&frame[16..22]);
    Ok(Some(Beacon {
        bssid,
        beacon_interval: le16(&frame[32..34])?,
        capability: le16(&frame[34..36])?,
        elements: elements(&frame[36..]),
    }))
}
/// An RSN element body (IEEE 802.11-2020 9.4.2.24).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rsn {
    pub group: [u8; 4],
    pub pairwise: Vec<[u8; 4]>,
    pub akm: Vec<[u8; 4]>,
    pub capabilities: u16,
}
pub fn parse_rsn(b: &[u8]) -> Result<Rsn> {
    if b.len() < 8 || le16(&b[..2])? != 1 {
        return Err(Error::Malformed);
    }
    let mut group = [0; 4];
    group.copy_from_slice(&b[2..6]);
    let mut at = 6;
    let suites = |at: &mut usize| -> Result<Vec<[u8; 4]>> {
        let n = le16(b.get(*at..*at + 2).ok_or(Error::Length)?)? as usize;
        *at += 2;
        let list = b.get(*at..*at + 4 * n).ok_or(Error::Length)?;
        *at += 4 * n;
        Ok(list.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect())
    };
    let pairwise = suites(&mut at)?;
    let akm = suites(&mut at)?;
    let capabilities = b.get(at..at + 2).map_or(Ok(0), le16)?;
    Ok(Rsn { group, pairwise, akm, capabilities })
}
impl Rsn {
    /// What this station can join: CCMP group and pairwise, PSK, and no
    /// required management frame protection (MFPR, bit 6).
    pub fn psk_ccmp(&self) -> bool {
        self.group == SUITE_CCMP
            && self.pairwise.contains(&SUITE_CCMP)
            && self.akm.contains(&SUITE_PSK)
            && self.capabilities & (1 << 6) == 0
    }
}
/// The association request mac80211 builds for a non-HT, non-QoS station
/// (ieee80211_send_assoc's element order): capability ESS plus Privacy when
/// the BSS sets it, short preamble/slot time on 2.4 GHz when it does; SSID,
/// Supported Rates and Extended Supported Rates as the BSS advertises them,
/// then our RSN element; an open BSS (no RSN element, no Privacy) gets none.
pub fn assoc_request_for(bssid: [u8; 6], sa: [u8; 6], beacon: &Beacon, band_2ghz: bool, listen_interval: u16) -> Result<Vec<u8>> {
    let e = &beacon.elements;
    let ssid = e.ssid.as_ref().ok_or(Error::Missing)?;
    let rates = e.rates.as_ref().ok_or(Error::Missing)?;
    let open = is_open(beacon);
    if !open && !(beacon.capability & CAP_PRIVACY != 0 && parse_rsn(e.rsn.as_ref().ok_or(Error::Missing)?)?.psk_ccmp()) {
        return Err(Error::Unsupported);
    }
    let mut capability = if open { CAP_ESS } else { CAP_ESS | CAP_PRIVACY };
    if band_2ghz {
        capability |= beacon.capability & (CAP_SHORT_PREAMBLE | CAP_SHORT_SLOT_TIME);
    }
    let mut ies = Vec::new();
    for (id, v) in [(0u8, Some(ssid)), (1, Some(rates)), (50, e.ext_rates.as_ref())] {
        if let Some(v) = v {
            ies.push(id);
            ies.push(v.len() as u8);
            ies.extend_from_slice(v);
        }
    }
    if !open {
        ies.extend_from_slice(&RSN_PSK_CCMP);
    }
    Ok(assoc_request(bssid, sa, capability, listen_interval, &ies))
}
/// A BSS with no RSN element and no Privacy bit: open, no encryption.
pub fn is_open(beacon: &Beacon) -> bool {
    beacon.elements.rsn.is_none() && beacon.capability & CAP_PRIVACY == 0
}
/// A BSS this station can join with a WPA2 passphrase: RSN with PSK and CCMP.
pub fn is_wpa2_psk(beacon: &Beacon) -> bool {
    beacon.capability & CAP_PRIVACY != 0 && beacon.elements.rsn.as_deref().map(parse_rsn).is_some_and(|r| r.is_ok_and(|r| r.psk_ccmp()))
}

/// A management frame addressed to us from the BSS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reply {
    Auth { algorithm: u16, transaction: u16, status: u16 },
    Assoc { reassoc: bool, capability: u16, status: u16, aid: u16 },
    Deauth { reason: u16 },
    Disassoc { reason: u16 },
}
pub fn parse_reply(frame: &[u8], us: [u8; 6], bssid: [u8; 6]) -> Result<Option<Reply>> {
    if frame.len() < 24 {
        return Err(Error::Length);
    }
    let fc = le16(&frame[..2])? & 0x00fc;
    if frame[4..10] != us || frame[10..16] != bssid || frame[16..22] != bssid {
        return Ok(None);
    }
    let b = &frame[24..];
    let w = |i: usize| b.get(i..i + 2).ok_or(Error::Length).and_then(le16);
    Ok(Some(match fc {
        FC_AUTH => Reply::Auth { algorithm: w(0)?, transaction: w(2)?, status: w(4)? },
        FC_ASSOC_RESP | FC_REASSOC_RESP => {
            Reply::Assoc { reassoc: fc == FC_REASSOC_RESP, capability: w(0)?, status: w(2)?, aid: w(4)? & 0x3fff }
        }
        FC_DEAUTH => Reply::Deauth { reason: w(0)? },
        FC_DISASSOC => Reply::Disassoc { reason: w(0)? },
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    const AP: [u8; 6] = [0x7e, 0x11, 0x22, 0x33, 0x44, 0x55];
    const US: [u8; 6] = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
    fn beacon(ies: &[u8], capability: u16) -> Vec<u8> {
        let mut f = vec![0x80, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        f.extend_from_slice(&AP);
        f.extend_from_slice(&AP);
        f.extend_from_slice(&[0x10, 0x00]);
        f.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        f.extend_from_slice(&100u16.to_le_bytes());
        f.extend_from_slice(&capability.to_le_bytes());
        f.extend_from_slice(ies);
        f
    }
    #[test]
    fn auth_and_deauth_layouts() {
        let a = auth_open(AP, US);
        assert_eq!(a.len(), 30);
        assert_eq!(&a[..4], &[0xb0, 0, 0, 0]);
        assert_eq!((&a[4..10], &a[10..16], &a[16..22]), (&AP[..], &US[..], &AP[..]));
        assert_eq!(&a[24..], &[0, 0, 1, 0, 0, 0]);
        let d = deauth(AP, US, REASON_DEAUTH_LEAVING);
        assert_eq!((&d[..2], &d[24..]), (&[0xc0, 0][..], &[3, 0][..]));
    }
    #[test]
    fn assoc_request_copies_rates_and_adds_our_rsn() {
        // SSID "net", 11a rates with basic bits, DS 48, RSN CCMP/CCMP+TKIP/PSK+SAE, caps 0x000c.
        let mut ies = vec![0, 3, b'n', b'e', b't', 1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c, 3, 1, 48];
        ies.extend_from_slice(&[48, 28, 1, 0, 0, 0x0f, 0xac, 4, 2, 0, 0, 0x0f, 0xac, 4, 0, 0x0f, 0xac, 2]);
        ies.extend_from_slice(&[2, 0, 0, 0x0f, 0xac, 2, 0, 0x0f, 0xac, 8, 0x0c, 0]);
        let b = parse_beacon(&beacon(&ies, CAP_ESS | CAP_PRIVACY)).unwrap().unwrap();
        assert_eq!((b.bssid, b.beacon_interval, b.elements.ds_channel), (AP, 100, Some(48)));
        let rsn = parse_rsn(b.elements.rsn.as_ref().unwrap()).unwrap();
        assert!(rsn.psk_ccmp());
        assert_eq!(rsn.capabilities, 0x000c);
        let f = assoc_request_for(AP, US, &b, false, 5).unwrap();
        let mut want = vec![0x00, 0x00, 0, 0];
        want.extend_from_slice(&AP);
        want.extend_from_slice(&US);
        want.extend_from_slice(&AP);
        want.extend_from_slice(&[0, 0, 0x11, 0x00, 5, 0, 0, 3, b'n', b'e', b't', 1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
        want.extend_from_slice(&RSN_PSK_CCMP);
        assert_eq!(f, want);
        // Without privacy, with a TKIP group, or with MFP required: refused.
        assert_eq!(assoc_request_for(AP, US, &parse_beacon(&beacon(&ies, CAP_ESS)).unwrap().unwrap(), false, 5), Err(Error::Unsupported));
        let mut tkip = ies.clone();
        tkip[25] = 2;
        let tb = parse_beacon(&beacon(&tkip, 0x11)).unwrap().unwrap();
        assert_eq!(assoc_request_for(AP, US, &tb, false, 5), Err(Error::Unsupported));
        let mut mfpr = ies.clone();
        let last = mfpr.len() - 2;
        mfpr[last] = 0x40;
        let mb = parse_beacon(&beacon(&mfpr, 0x11)).unwrap().unwrap();
        assert_eq!(assoc_request_for(AP, US, &mb, false, 5), Err(Error::Unsupported));
    }
    #[test]
    fn replies_from_the_bss_to_us_only() {
        let mut auth = vec![0xb0, 0, 0, 0];
        auth.extend_from_slice(&US);
        auth.extend_from_slice(&AP);
        auth.extend_from_slice(&AP);
        auth.extend_from_slice(&[0x20, 0x01, 0, 0, 2, 0, 0, 0]);
        assert_eq!(parse_reply(&auth, US, AP).unwrap(), Some(Reply::Auth { algorithm: 0, transaction: 2, status: 0 }));
        assert_eq!(parse_reply(&auth, AP, AP).unwrap(), None);
        let mut resp = auth.clone();
        resp[0] = 0x10;
        resp.truncate(24);
        resp.extend_from_slice(&[0x11, 0x00, 0, 0, 0x05, 0xc0]);
        assert_eq!(parse_reply(&resp, US, AP).unwrap(), Some(Reply::Assoc { reassoc: false, capability: 0x11, status: 0, aid: 5 }));
        resp[26] = 17;
        assert!(matches!(parse_reply(&resp, US, AP).unwrap(), Some(Reply::Assoc { status: 17, .. })));
    }
}
