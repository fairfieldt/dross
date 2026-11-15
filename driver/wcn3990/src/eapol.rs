//! EAPOL-Key frames for the WPA2-PSK 4-way handshake on the supplicant side
//! (IEEE 802.11-2020 12.7.2, 12.7.6), built as wpa_supplicant's wpa.c builds
//! them for RSN with CCMP and PSK: message 2 and 4 construction, MIC
//! computation and checking (key descriptor version 2, HMAC-SHA1-128), and
//! the encrypted key data of message 3 (AES key wrap, RSN element and GTK
//! KDE).
use crate::wpa::{aes_key_unwrap, ct_eq, hmac_sha1, wipe};
use crate::{Error, Result};
use alloc::vec::Vec;

/// EtherType of 802.1X (EAPOL).
pub const ETHERTYPE: u16 = 0x888e;
/// RFC 1042 LLC/SNAP header carrying the EAPOL EtherType.
pub const LLC_SNAP: [u8; 8] = [0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e];
/// 802.1X packet type EAPOL-Key.
pub const PACKET_TYPE_KEY: u8 = 3;
/// Key descriptor type for RSN.
pub const DESCRIPTOR_RSN: u8 = 2;

/// Key information bits (12.7.2, Figure 12-33).
pub const KEY_INFO_VERSION_MASK: u16 = 0x0007;
/// Key descriptor version 2: HMAC-SHA1-128 MIC, AES key wrap.
pub const KEY_INFO_VERSION_HMAC_SHA1_AES: u16 = 2;
pub const KEY_INFO_PAIRWISE: u16 = 0x0008;
pub const KEY_INFO_INSTALL: u16 = 0x0040;
pub const KEY_INFO_ACK: u16 = 0x0080;
pub const KEY_INFO_MIC: u16 = 0x0100;
pub const KEY_INFO_SECURE: u16 = 0x0200;
pub const KEY_INFO_ERROR: u16 = 0x0400;
pub const KEY_INFO_REQUEST: u16 = 0x0800;
pub const KEY_INFO_ENCRYPTED_KEY_DATA: u16 = 0x1000;

/// Length of the 802.1X header: version, type, body length.
pub const HEADER_LEN: usize = 4;
/// Length of the key descriptor body before the key data.
pub const KEY_BODY_LEN: usize = 95;
/// Offset of the MIC from the start of the 802.1X header.
const MIC_OFFSET: usize = HEADER_LEN + 1 + 2 + 2 + 8 + 32 + 16 + 8 + 8;
const MIC_LEN: usize = 16;

/// An EAPOL-Key frame with an RSN key descriptor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyFrame {
    pub protocol_version: u8,
    pub key_info: u16,
    pub key_length: u16,
    pub replay: [u8; 8],
    pub nonce: [u8; 32],
    pub iv: [u8; 16],
    pub rsc: [u8; 8],
    pub mic: [u8; 16],
    pub key_data: Vec<u8>,
}

/// The 802.1X frame length (header and body) from the header, checked
/// against the buffer and the fixed key descriptor fields. Bytes past it
/// are padding.
fn frame_len(eapol: &[u8]) -> Result<usize> {
    if eapol.len() < HEADER_LEN {
        return Err(Error::Length);
    }
    if eapol[1] != PACKET_TYPE_KEY {
        return Err(Error::Unsupported);
    }
    let body = u16::from_be_bytes([eapol[2], eapol[3]]) as usize;
    if body < KEY_BODY_LEN || eapol.len() < HEADER_LEN + body {
        return Err(Error::Length);
    }
    Ok(HEADER_LEN + body)
}

/// Parses an EAPOL-Key frame starting at the 802.1X header. Trailing bytes
/// after the 802.1X body are ignored.
pub fn parse(eapol: &[u8]) -> Result<KeyFrame> {
    let len = frame_len(eapol)?;
    let f = &eapol[..len];
    if f[4] != DESCRIPTOR_RSN {
        return Err(Error::Unsupported);
    }
    let key_data_len = u16::from_be_bytes([f[97], f[98]]) as usize;
    if key_data_len > len - HEADER_LEN - KEY_BODY_LEN {
        return Err(Error::Length);
    }
    let field = |at: usize, n: usize| &f[at..at + n];
    Ok(KeyFrame {
        protocol_version: f[0],
        key_info: u16::from_be_bytes([f[5], f[6]]),
        key_length: u16::from_be_bytes([f[7], f[8]]),
        replay: field(9, 8).try_into().unwrap(),
        nonce: field(17, 32).try_into().unwrap(),
        iv: field(49, 16).try_into().unwrap(),
        rsc: field(65, 8).try_into().unwrap(),
        mic: field(MIC_OFFSET, MIC_LEN).try_into().unwrap(),
        key_data: field(99, key_data_len).to_vec(),
    })
}

/// The MIC of an EAPOL-Key frame: HMAC-SHA1-128 over the 802.1X frame
/// (header through the end of the body) with the MIC field zeroed.
pub fn mic(kck: &[u8; 16], eapol: &[u8]) -> Result<[u8; 16]> {
    let len = frame_len(eapol)?;
    let mut full = hmac_sha1(
        kck,
        &[&eapol[..MIC_OFFSET], &[0; MIC_LEN], &eapol[MIC_OFFSET + MIC_LEN..len]],
    );
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    wipe(&mut full);
    Ok(out)
}

/// Whether the frame's MIC field matches its MIC under `kck`.
pub fn verify_mic(kck: &[u8; 16], eapol: &[u8]) -> bool {
    match mic(kck, eapol) {
        Ok(m) => ct_eq(&m, &eapol[MIC_OFFSET..MIC_OFFSET + MIC_LEN]),
        Err(_) => false,
    }
}

/// An RSN EAPOL-Key frame with a zero IV, RSC and MIC.
pub(crate) fn build(
    protocol_version: u8,
    key_info: u16,
    key_length: u16,
    replay: [u8; 8],
    nonce: &[u8; 32],
    key_data: &[u8],
) -> Vec<u8> {
    let body = KEY_BODY_LEN + key_data.len();
    assert!(body <= u16::MAX as usize, "EAPOL-Key key data too long");
    let mut f = Vec::with_capacity(HEADER_LEN + body);
    f.extend_from_slice(&[protocol_version, PACKET_TYPE_KEY]);
    f.extend_from_slice(&(body as u16).to_be_bytes());
    f.push(DESCRIPTOR_RSN);
    f.extend_from_slice(&key_info.to_be_bytes());
    f.extend_from_slice(&key_length.to_be_bytes());
    f.extend_from_slice(&replay);
    f.extend_from_slice(nonce);
    f.extend_from_slice(&[0; 16 + 8 + 8 + MIC_LEN]); // IV, RSC, reserved, MIC
    f.extend_from_slice(&(key_data.len() as u16).to_be_bytes());
    f.extend_from_slice(key_data);
    f
}

/// Fills in the MIC of a frame made by `build`.
pub(crate) fn sign(kck: &[u8; 16], mut f: Vec<u8>) -> Vec<u8> {
    let m = mic(kck, &f).expect("built frame is well formed");
    f[MIC_OFFSET..MIC_OFFSET + MIC_LEN].copy_from_slice(&m);
    f
}

/// Message 2 of the 4-way handshake (wpa_supplicant_send_2_of_4 for RSN):
/// key info version 2 | Pairwise | MIC, key length 0, the replay counter of
/// message 1, our SNonce and our RSN element (ID, length and body) as key
/// data. `protocol_version` is the 802.1X version to send. Panics if
/// `rsn_ie` is longer than an EAPOL-Key body can carry.
pub fn message_2(protocol_version: u8, replay: [u8; 8], snonce: &[u8; 32], rsn_ie: &[u8], kck: &[u8; 16]) -> Vec<u8> {
    let info = KEY_INFO_VERSION_HMAC_SHA1_AES | KEY_INFO_PAIRWISE | KEY_INFO_MIC;
    sign(kck, build(protocol_version, info, 0, replay, snonce, rsn_ie))
}

/// Message 4 of the 4-way handshake (wpa_supplicant_send_4_of_4 for RSN):
/// key info version 2 | Pairwise | MIC | Secure, key length 0, the replay
/// counter of message 3, zero nonce and no key data.
pub fn message_4(protocol_version: u8, replay: [u8; 8], kck: &[u8; 16]) -> Vec<u8> {
    let info = KEY_INFO_VERSION_HMAC_SHA1_AES | KEY_INFO_PAIRWISE | KEY_INFO_MIC | KEY_INFO_SECURE;
    sign(kck, build(protocol_version, info, 0, replay, &[0; 32], &[]))
}

/// A group temporal key from a GTK KDE. The key is zeroed on drop.
pub struct Gtk {
    pub key_id: u8,
    pub tx: bool,
    pub key: Vec<u8>,
}

impl Drop for Gtk {
    fn drop(&mut self) {
        wipe(&mut self.key);
    }
}

/// Element ID of the RSN element.
const EID_RSN: u8 = 0x30;
/// Element ID of vendor-specific elements and KDEs.
pub(crate) const EID_VENDOR: u8 = 0xdd;
/// The IEEE 802.11 OUI used by KDEs.
const OUI_IEEE80211: [u8; 3] = [0x00, 0x0f, 0xac];
/// KDE data type of the GTK KDE (Table 12-9).
pub(crate) const KDE_GTK: u8 = 1;

/// Decrypts the key data of message 3 with the KEK and returns the RSN
/// element (whole, ID and length included) and the GTK. Other elements and
/// KDEs are skipped; the walk stops at key wrap padding (0xdd followed by a
/// zero length or the end of the data). The caller compares the RSN element
/// with the one in the AP's beacon or probe response.
pub fn message_3_key_data(kek: &[u8; 16], frame: &KeyFrame) -> Result<(Vec<u8>, Gtk)> {
    if frame.key_info & KEY_INFO_VERSION_MASK != KEY_INFO_VERSION_HMAC_SHA1_AES {
        return Err(Error::Unsupported);
    }
    if frame.key_info & KEY_INFO_ENCRYPTED_KEY_DATA == 0 {
        return Err(Error::Missing);
    }
    let mut data = aes_key_unwrap(kek, &frame.key_data)?;
    let found = walk_key_data(&data);
    wipe(&mut data);
    found
}

fn walk_key_data(data: &[u8]) -> Result<(Vec<u8>, Gtk)> {
    let mut rsn: Option<Vec<u8>> = None;
    let mut gtk: Option<Gtk> = None;
    let mut pos = 0;
    while pos < data.len() {
        let rest = &data[pos..];
        if rest[0] == EID_VENDOR && (rest.len() == 1 || rest[1] == 0) {
            break; // padding
        }
        if rest.len() < 2 || rest.len() < 2 + rest[1] as usize {
            return Err(Error::Malformed);
        }
        let element = &rest[..2 + rest[1] as usize];
        let body = &element[2..];
        match element[0] {
            EID_RSN => {
                if rsn.is_some() {
                    return Err(Error::Duplicate);
                }
                rsn = Some(element.to_vec());
            }
            EID_VENDOR if body.len() >= 4 && body[..3] == OUI_IEEE80211 && body[3] == KDE_GTK => {
                if gtk.is_some() {
                    return Err(Error::Duplicate);
                }
                // Key ID and Tx bits, a reserved octet, then the GTK.
                let kde = &body[4..];
                if kde.len() < 2 {
                    return Err(Error::Malformed);
                }
                let key = &kde[2..];
                if key.len() != 16 && key.len() != 32 {
                    return Err(Error::Malformed);
                }
                gtk = Some(Gtk { key_id: kde[0] & 0x03, tx: kde[0] & 0x04 != 0, key: key.to_vec() });
            }
            _ => {}
        }
        pos += element.len();
    }
    match (rsn, gtk) {
        (Some(rsn), Some(gtk)) => Ok((rsn, gtk)),
        _ => Err(Error::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ieee80211::RSN_PSK_CCMP;
    use crate::wpa::{Ptk, aes_key_wrap, psk_pmk, ptk};
    use alloc::vec;

    const AA: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x0a, 0x01];
    const SPA: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x0b, 0x02];
    const ANONCE: [u8; 32] = [0x11; 32];
    const SNONCE: [u8; 32] = [0x22; 32];
    const GTK: [u8; 16] = [0x5a; 16];

    fn keys() -> (Ptk, Ptk) {
        // A public test passphrase and SSID (IEEE 802.11-2020 J.4).
        let pmk = psk_pmk(b"ThisIsAPassword", b"ThisIsASSID");
        (ptk(&pmk, SPA, AA, &SNONCE, &ANONCE), ptk(&pmk, AA, SPA, &ANONCE, &SNONCE))
    }

    /// Message 1 as an authenticator sends it: Pairwise | Ack, no MIC.
    fn message_1() -> Vec<u8> {
        build(2, 2 | KEY_INFO_PAIRWISE | KEY_INFO_ACK, 16, [0, 0, 0, 0, 0, 0, 0, 1], &ANONCE, &[])
    }

    fn gtk_kde(key_id: u8, tx: bool, key: &[u8]) -> Vec<u8> {
        let mut k = vec![EID_VENDOR, (6 + key.len()) as u8, 0x00, 0x0f, 0xac, KDE_GTK];
        k.push(key_id | if tx { 0x04 } else { 0 });
        k.push(0);
        k.extend_from_slice(key);
        k
    }

    /// Pads key data for AES key wrap (12.7.2 j): 0xdd then zeroes up to a
    /// multiple of 8 and at least 16 bytes.
    fn pad(mut plain: Vec<u8>) -> Vec<u8> {
        if plain.len() < 16 || !plain.len().is_multiple_of(8) {
            plain.push(EID_VENDOR);
            while plain.len() < 16 || !plain.len().is_multiple_of(8) {
                plain.push(0);
            }
        }
        plain
    }

    /// Message 3 as an authenticator sends it, with `plain` key data.
    fn message_3_with(auth: &Ptk, plain: Vec<u8>) -> Vec<u8> {
        let wrapped = aes_key_wrap(&auth.kek, &pad(plain)).unwrap();
        let info = 2
            | KEY_INFO_PAIRWISE
            | KEY_INFO_INSTALL
            | KEY_INFO_ACK
            | KEY_INFO_MIC
            | KEY_INFO_SECURE
            | KEY_INFO_ENCRYPTED_KEY_DATA;
        sign(&auth.kck, build(2, info, 16, [0, 0, 0, 0, 0, 0, 0, 2], &ANONCE, &wrapped))
    }

    fn message_3(auth: &Ptk) -> Vec<u8> {
        let mut plain = RSN_PSK_CCMP.to_vec();
        plain.extend_from_slice(&gtk_kde(1, false, &GTK));
        message_3_with(auth, plain)
    }

    #[test]
    fn constants() {
        assert_eq!(LLC_SNAP[6..], ETHERTYPE.to_be_bytes());
        assert_eq!(MIC_OFFSET, 81);
        assert_eq!(HEADER_LEN + KEY_BODY_LEN, 99);
    }

    #[test]
    fn both_sides_derive_the_same_ptk() {
        let (sta, auth) = keys();
        assert_eq!((sta.kck, sta.kek, sta.tk), (auth.kck, auth.kek, auth.tk));
        assert_ne!(sta.kck, sta.kek);
        assert_ne!(sta.kek, sta.tk);
    }

    #[test]
    fn parse_message_1() {
        let m1 = message_1();
        assert_eq!(m1.len(), 99);
        assert_eq!(&m1[..9], &[2, 3, 0, 95, 2, 0x00, 0x8a, 0, 16]);
        let f = parse(&m1).unwrap();
        assert_eq!(f.protocol_version, 2);
        assert_eq!(f.key_info, 0x008a);
        assert_eq!(f.key_length, 16);
        assert_eq!(f.replay, [0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(f.nonce, ANONCE);
        assert_eq!((f.iv, f.rsc, f.mic), ([0; 16], [0; 8], [0; 16]));
        assert!(f.key_data.is_empty());
        // Padding after the 802.1X body is ignored.
        let mut padded = m1.clone();
        padded.extend_from_slice(&[0xee; 20]);
        assert_eq!(parse(&padded).unwrap(), f);
    }

    #[test]
    fn message_2_layout_and_mic() {
        let (sta, _) = keys();
        let m1 = parse(&message_1()).unwrap();
        let m2 = message_2(1, m1.replay, &SNONCE, &RSN_PSK_CCMP, &sta.kck);
        assert_eq!(m2.len(), 99 + RSN_PSK_CCMP.len());
        assert_eq!(&m2[..9], &[1, 3, 0, 95 + 22, 2, 0x01, 0x0a, 0, 0]);
        assert_eq!(&m2[97..99], &[0, 22]);
        assert_eq!(&m2[99..], &RSN_PSK_CCMP);
        let f = parse(&m2).unwrap();
        assert_eq!(f.key_info, 0x010a);
        assert_eq!(f.replay, m1.replay);
        assert_eq!(f.nonce, SNONCE);
        assert_eq!((f.iv, f.rsc), ([0; 16], [0; 8]));
        assert_ne!(f.mic, [0; 16]);
        assert_eq!(f.mic, mic(&sta.kck, &m2).unwrap());
        assert!(verify_mic(&sta.kck, &m2));
        // Any flipped bit, MIC included, fails the check.
        for i in 0..m2.len() {
            let mut bad = m2.clone();
            bad[i] ^= 0x01;
            assert!(!verify_mic(&sta.kck, &bad), "byte {i}");
        }
        let mut other = sta.kck;
        other[15] ^= 0x80;
        assert!(!verify_mic(&other, &m2));
        // The MIC covers only the 802.1X frame, not trailing padding.
        let mut padded = m2.clone();
        padded.extend_from_slice(&[0; 8]);
        assert!(verify_mic(&sta.kck, &padded));
    }

    #[test]
    fn mic_is_hmac_over_zeroed_frame() {
        let (sta, _) = keys();
        let m4 = message_4(2, [0, 0, 0, 0, 0, 0, 0, 2], &sta.kck);
        let mut zeroed = m4.clone();
        zeroed[81..97].fill(0);
        let full = hmac_sha1(&sta.kck, &[&zeroed]);
        assert_eq!(m4[81..97], full[..16]);
    }

    #[test]
    fn message_4_layout_and_mic() {
        let (sta, _) = keys();
        let replay = [0, 0, 0, 0, 0, 0, 0, 2];
        let m4 = message_4(2, replay, &sta.kck);
        assert_eq!(m4.len(), 99);
        assert_eq!(&m4[..9], &[2, 3, 0, 95, 2, 0x03, 0x0a, 0, 0]);
        let f = parse(&m4).unwrap();
        assert_eq!(f.key_info, 0x030a);
        assert_eq!(f.replay, replay);
        assert_eq!(f.nonce, [0; 32]);
        assert!(f.key_data.is_empty());
        assert!(verify_mic(&sta.kck, &m4));
        let mut bad = m4.clone();
        bad[20] ^= 0x40;
        assert!(!verify_mic(&sta.kck, &bad));
    }

    #[test]
    fn message_3_key_data_gives_rsn_and_gtk() {
        let (sta, auth) = keys();
        let m3 = message_3(&auth);
        assert!(verify_mic(&sta.kck, &m3));
        let f = parse(&m3).unwrap();
        assert_eq!(f.key_info, 0x13ca);
        assert!(f.key_data.len().is_multiple_of(8));
        let (rsn, gtk) = message_3_key_data(&sta.kek, &f).unwrap();
        assert_eq!(rsn, RSN_PSK_CCMP);
        assert_eq!(gtk.key_id, 1);
        assert!(!gtk.tx);
        assert_eq!(gtk.key, GTK);
    }

    #[test]
    fn message_3_key_data_tx_bit_other_kdes_and_padding() {
        let (sta, auth) = keys();
        // A MAC address KDE (type 3) and an unknown element before the GTK
        // KDE; GTK KDE with key id 2 and Tx set; then explicit padding.
        let mut plain = vec![EID_VENDOR, 10, 0x00, 0x0f, 0xac, 3, 1, 2, 3, 4, 5, 6];
        plain.extend_from_slice(&[0x7f, 2, 0, 0]);
        plain.extend_from_slice(&gtk_kde(2, true, &GTK));
        plain.extend_from_slice(&RSN_PSK_CCMP);
        let f = parse(&message_3_with(&auth, plain)).unwrap();
        let (rsn, gtk) = message_3_key_data(&sta.kek, &f).unwrap();
        assert_eq!(rsn, RSN_PSK_CCMP);
        assert_eq!((gtk.key_id, gtk.tx), (2, true));
        assert_eq!(gtk.key, GTK);
    }

    #[test]
    fn message_3_key_data_errors() {
        let (sta, auth) = keys();
        let good = parse(&message_3(&auth)).unwrap();

        let mut f = good.clone();
        f.key_info &= !KEY_INFO_ENCRYPTED_KEY_DATA;
        assert_eq!(message_3_key_data(&sta.kek, &f).err(), Some(Error::Missing));

        let mut f = good.clone();
        f.key_info = (f.key_info & !KEY_INFO_VERSION_MASK) | 1;
        assert_eq!(message_3_key_data(&sta.kek, &f).err(), Some(Error::Unsupported));

        let mut f = good.clone();
        f.key_data[5] ^= 1;
        assert_eq!(message_3_key_data(&sta.kek, &f).err(), Some(Error::Malformed));

        let mut f = good.clone();
        f.key_data.truncate(f.key_data.len() - 3);
        assert_eq!(message_3_key_data(&sta.kek, &f).err(), Some(Error::Length));

        // Wrong KEK.
        let mut kek = sta.kek;
        kek[0] ^= 1;
        assert_eq!(message_3_key_data(&kek, &good).err(), Some(Error::Malformed));

        let decrypt = |plain: Vec<u8>| {
            let f = parse(&message_3_with(&auth, plain)).unwrap();
            message_3_key_data(&sta.kek, &f).err()
        };
        // No GTK KDE.
        assert_eq!(decrypt(RSN_PSK_CCMP.to_vec()), Some(Error::Missing));
        // No RSN element.
        assert_eq!(decrypt(gtk_kde(1, false, &GTK)), Some(Error::Missing));
        // Two RSN elements.
        let mut two = RSN_PSK_CCMP.to_vec();
        two.extend_from_slice(&RSN_PSK_CCMP);
        two.extend_from_slice(&gtk_kde(1, false, &GTK));
        assert_eq!(decrypt(two), Some(Error::Duplicate));
        // An element running past the end of the key data.
        let mut long = RSN_PSK_CCMP.to_vec();
        long.extend_from_slice(&gtk_kde(1, false, &GTK));
        long.extend_from_slice(&[0x30, 40, 1, 0, 0, 0, 0, 0]);
        assert_eq!(decrypt(long), Some(Error::Malformed));
        // A GTK of an impossible length.
        let mut short = RSN_PSK_CCMP.to_vec();
        short.extend_from_slice(&gtk_kde(1, false, &GTK[..5]));
        assert_eq!(decrypt(short), Some(Error::Malformed));
    }

    #[test]
    fn parse_rejects_malformed_lengths() {
        let m1 = message_1();
        assert_eq!(parse(&m1[..3]), Err(Error::Length));
        // Buffer shorter than the body length says.
        assert_eq!(parse(&m1[..98]), Err(Error::Length));
        // Body length shorter than the fixed fields.
        let mut f = m1.clone();
        f[3] = 94;
        assert_eq!(parse(&f), Err(Error::Length));
        // Key data length past the body.
        let mut f = m1.clone();
        f[98] = 1;
        assert_eq!(parse(&f), Err(Error::Length));
        let mut f = m1.clone();
        f.push(0);
        f[3] = 96;
        f[98] = 2;
        assert_eq!(parse(&f), Err(Error::Length));
        f[98] = 1;
        assert_eq!(parse(&f).unwrap().key_data, [0]);
        // Not an EAPOL-Key packet, or not an RSN descriptor.
        let mut f = m1.clone();
        f[1] = 0;
        assert_eq!(parse(&f), Err(Error::Unsupported));
        let mut f = m1.clone();
        f[4] = 254;
        assert_eq!(parse(&f), Err(Error::Unsupported));
        // MIC computation needs a complete frame too.
        let (sta, _) = keys();
        assert_eq!(mic(&sta.kck, &m1[..90]), Err(Error::Length));
        assert!(!verify_mic(&sta.kck, &m1[..90]));
    }
}
