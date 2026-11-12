//! ath10k HTT data TX for a 64-bit target with continuous fragment
//! descriptors (Linux v6.12 htt_tx.c ath10k_htt_tx_64, WCN3990): the
//! TX_FRM message (htt_cmd_hdr, htt_data_tx_desc_64, prefetched frame
//! bytes) sent on the HTT endpoint, the htt_msdu_ext_desc_64 in the
//! fragment-descriptor bank pointing at the frame, and the TX completion.
//! `tools/sta_fixture.c` reports the Linux layouts these follow.
use crate::{Error, Result, le16};
use alloc::vec::Vec;

/// HTT_H2T_MSG_TYPE_TX_FRM and HTT_TLV_T2H_MSG_TYPE_TX_COMPL_IND.
pub const H2T_TX_FRM: u8 = 0x1;
pub const T2H_TX_COMPL_IND: u8 = 0x7;
/// htt->prefetch_len: 802.11 + QoS + HT (36), 802.1Q (4), LLC/SNAP (8), DSCP (2).
pub const PREFETCH_LEN: usize = 50;
/// ATH10K_HW_TXRX_NATIVE_WIFI.
pub const PKT_NATIVE_WIFI: u8 = 1;
const FLAGS0_MAC_HDR_PRESENT: u8 = 1 << 0;
const FLAGS0_NO_ENCRYPT: u8 = 1 << 2;
const FLAGS0_PKT_TYPE_LSB: u8 = 5;
const FLAGS1_EXT_TID_LSB: u16 = 6;
const FLAGS1_POSTPONED: u16 = 1 << 11;
/// HTT_DATA_TX_EXT_TID_NON_QOS_MCAST_BCAST: a frame without QoS.
pub const TID_NON_QOS: u16 = 16;
pub const INVALID_PEERID: u16 = 0xffff;
/// sizeof(struct htt_msdu_ext_desc_64).
pub const EXT_DESC_BYTES: usize = 72;
/// sizeof(htt_cmd_hdr) + sizeof(htt_data_tx_desc_64).
pub const TX_FRM_HEADER: usize = 20;
/// HTT_DATA_TX_STATUS_*.
pub const STATUS_OK: u8 = 0;
pub const STATUS_DISCARD: u8 = 1;
pub const STATUS_NO_ACK: u8 = 2;

/// The TX_FRM message for one native-wifi frame, as ath10k_htt_tx_64 builds
/// it with ath10k_mac_tx_frm_has_freq (HTT >= 3.4: peer ID invalid, no
/// off-channel frequency). `frags_paddr` is the frame's ext descriptor.
/// With `no_encrypt` false the firmware encrypts with the installed keys
/// (ath10k leaves CCMP to the hardware: no IV space, no MIC from the host).
pub fn tx_frm(vdev: u8, msdu_id: u16, no_encrypt: bool, frags_paddr: u64, frame: &[u8]) -> Result<Vec<u8>> {
    if frame.len() < 24 || frame.len() > u16::MAX as usize || vdev > 0x3f {
        return Err(Error::Length);
    }
    let mut flags0 = FLAGS0_MAC_HDR_PRESENT | PKT_NATIVE_WIFI << FLAGS0_PKT_TYPE_LSB;
    if no_encrypt {
        flags0 |= FLAGS0_NO_ENCRYPT;
    }
    let flags1 = u16::from(vdev) | TID_NON_QOS << FLAGS1_EXT_TID_LSB | FLAGS1_POSTPONED;
    let mut m = Vec::with_capacity(TX_FRM_HEADER + 52);
    m.push(H2T_TX_FRM);
    m.push(flags0);
    m.extend_from_slice(&flags1.to_le_bytes());
    m.extend_from_slice(&(frame.len() as u16).to_le_bytes());
    m.extend_from_slice(&msdu_id.to_le_bytes());
    m.extend_from_slice(&frags_paddr.to_le_bytes());
    m.extend_from_slice(&INVALID_PEERID.to_le_bytes());
    m.extend_from_slice(&0u16.to_le_bytes());
    let prefetch = frame.len().min(PREFETCH_LEN).div_ceil(4) * 4;
    let mut bytes = frame[..frame.len().min(prefetch)].to_vec();
    bytes.resize(prefetch, 0);
    m.extend_from_slice(&bytes);
    Ok(m)
}
/// htt_msdu_ext_desc_64 with frags[0] = the whole frame (no TSO/checksum).
pub fn ext_desc(frame_paddr: u64, len: u16) -> [u8; EXT_DESC_BYTES] {
    let mut d = [0; EXT_DESC_BYTES];
    d[24..28].copy_from_slice(&(frame_paddr as u32).to_le_bytes());
    d[28..30].copy_from_slice(&((frame_paddr >> 32) as u16).to_le_bytes());
    d[30..32].copy_from_slice(&len.to_le_bytes());
    d
}
/// ath10k_tx_h_use_hwcrypto: hardware crypto only for frames mac80211 marked
/// Protected; anything else goes out with NO_ENCRYPT (ATH10K_SKB_F_NO_HWCRYPT).
pub fn no_encrypt(frame: &[u8]) -> bool {
    frame.get(1).is_none_or(|b| b & 0x40 == 0)
}
/// HTT_TLV_T2H_MSG_TYPE_TX_COMPL_IND (htt_resp_hdr + htt_data_tx_completion).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TxCompl {
    pub status: u8,
    pub msdu_ids: Vec<u16>,
}
pub fn parse_tx_compl(payload: &[u8]) -> Result<Option<TxCompl>> {
    if payload.first() != Some(&T2H_TX_COMPL_IND) {
        return Ok(None);
    }
    let h = payload.get(..4).ok_or(Error::Length)?;
    let n = h[2] as usize;
    let ids = payload.get(4..4 + 2 * n).ok_or(Error::Length)?;
    Ok(Some(TxCompl { status: h[1] & 7, msdu_ids: ids.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() }))
}
/// The native-wifi frame a station sends EAPOL in (mac80211's control port
/// TX, non-QoS): data to the DS, addr1 BSSID, addr2 us, addr3 the AP, then
/// LLC/SNAP and EtherType 0x888E.
pub fn eapol_frame(bssid: [u8; 6], sa: [u8; 6], eapol: &[u8]) -> Vec<u8> {
    llc_frame(bssid, sa, bssid, 0x888e, eapol)
}
/// A non-QoS native-wifi data frame to the DS: addr1 BSSID, addr2 us,
/// addr3 the final destination, then LLC/SNAP with `ethertype`.
pub fn llc_frame(bssid: [u8; 6], sa: [u8; 6], da: [u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(32 + payload.len());
    f.extend_from_slice(&[0x08, 0x01, 0, 0]);
    f.extend_from_slice(&bssid);
    f.extend_from_slice(&sa);
    f.extend_from_slice(&da);
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0]);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    f
}
/// A received data frame's addresses, EtherType and payload: native-wifi or
/// 802.11 from the DS (addr1 DA, addr3 SA) with LLC/SNAP, or Ethernet II.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Llc<'a> {
    pub dst: [u8; 6],
    pub src: [u8; 6],
    pub ethertype: u16,
    pub payload: &'a [u8],
}
/// Why a received MSDU carried no LLC payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RxDrop {
    Short,
    NotData,
    NoLlc,
}
/// The LLC payload of one received MSDU by the rx descriptor's decap format
/// (ath10k_htt_rx_h_undecap): raw 802.11 (QoS and CCMP header skipped),
/// native wifi (802.11 header without QoS control; 4-address headers padded
/// to 4 bytes, ath10k_htt_rx_nwifi_hdrlen), Ethernet II, or 802.3 + LLC/SNAP.
pub fn rx_llc(frame: &[u8], decap: u8) -> core::result::Result<Llc<'_>, RxDrop> {
    let mac = |b: &[u8]| -> [u8; 6] { [b[0], b[1], b[2], b[3], b[4], b[5]] };
    match decap {
        2 => {
            let t = frame.get(12..14).ok_or(RxDrop::Short)?;
            Ok(Llc { dst: mac(&frame[0..6]), src: mac(&frame[6..12]), ethertype: u16::from_be_bytes([t[0], t[1]]), payload: &frame[14..] })
        }
        3 => {
            let llc = frame.get(14..22).ok_or(RxDrop::Short)?;
            if llc[..6] != [0xaa, 0xaa, 0x03, 0, 0, 0] {
                return Err(RxDrop::NoLlc);
            }
            Ok(Llc { dst: mac(&frame[0..6]), src: mac(&frame[6..12]), ethertype: u16::from_be_bytes([llc[6], llc[7]]), payload: &frame[22..] })
        }
        _ => {
            let fc = le16(frame.get(..2).ok_or(RxDrop::Short)?).map_err(|_| RxDrop::Short)?;
            if (fc >> 2) & 3 != 2 {
                return Err(RxDrop::NotData);
            }
            let four = fc & 0x0300 == 0x0300;
            let mut at: usize = if four { 30 } else { 24 };
            if decap == 0 {
                if fc & 0x0080 != 0 {
                    at += 2;
                }
                if fc & 0x4000 != 0 {
                    at += 8;
                }
            } else {
                at = at.div_ceil(4) * 4;
            }
            let llc = frame.get(at..at + 8).ok_or(RxDrop::Short)?;
            if llc[..6] != [0xaa, 0xaa, 0x03, 0, 0, 0] {
                return Err(RxDrop::NoLlc);
            }
            let (dst, src) = match fc & 0x0300 {
                0x0200 => (mac(&frame[4..10]), mac(&frame[16..22])),
                0x0100 => (mac(&frame[16..22]), mac(&frame[10..16])),
                _ => (mac(&frame[4..10]), mac(&frame[10..16])),
            };
            Ok(Llc { dst, src, ethertype: u16::from_be_bytes([llc[6], llc[7]]), payload: &frame[at + 8..] })
        }
    }
}
pub fn llc_payload(frame: &[u8]) -> Option<Llc<'_>> {
    let mac = |b: &[u8]| -> [u8; 6] { [b[0], b[1], b[2], b[3], b[4], b[5]] };
    let fc = le16(frame.get(..2)?).ok()?;
    if (fc >> 2) & 3 == 2 && frame.len() >= 24 {
        let mut at = 24;
        if fc & 0x0300 == 0x0300 {
            at += 6;
        }
        if fc & 0x0080 != 0 {
            at += 2;
        }
        if frame.get(at..at + 6) == Some(&[0xaa, 0xaa, 0x03, 0, 0, 0][..]) {
            let t = frame.get(at + 6..at + 8)?;
            // From the DS: addr1 DA, addr3 SA; to the DS: addr3 DA, addr2 SA.
            let (dst, src) = match fc & 0x0300 {
                0x0200 => (mac(&frame[4..10]), mac(&frame[16..22])),
                0x0100 => (mac(&frame[16..22]), mac(&frame[10..16])),
                _ => (mac(&frame[4..10]), mac(&frame[10..16])),
            };
            return Some(Llc { dst, src, ethertype: u16::from_be_bytes([t[0], t[1]]), payload: &frame[at + 8..] });
        }
    }
    // Ethernet II (destination, source, type), as offloaded frames may be.
    let t = frame.get(12..14)?;
    Some(Llc { dst: mac(&frame[0..6]), src: mac(&frame[6..12]), ethertype: u16::from_be_bytes([t[0], t[1]]), payload: &frame[14..] })
}
/// One received data frame's EAPOL payload: native-wifi or raw 802.11 with
/// LLC/SNAP and EtherType 0x888E (QoS control skipped), or an Ethernet II frame.
pub fn eapol_payload(frame: &[u8]) -> Option<&[u8]> {
    llc_payload(frame).filter(|l| l.ethertype == 0x888e).map(|l| l.payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    #[test]
    fn tx_frm_layout() {
        let frame: Vec<u8> = (0..120u8).collect();
        let m = tx_frm(0, 3, true, 0x1200_50d8, &frame).unwrap();
        assert_eq!(m.len(), TX_FRM_HEADER + 52);
        assert_eq!(m[0], 1);
        assert_eq!(m[1], 0x01 | 0x04 | 0x20);
        assert_eq!(u16::from_le_bytes([m[2], m[3]]), 16 << 6 | 1 << 11);
        assert_eq!(u16::from_le_bytes([m[4], m[5]]), 120);
        assert_eq!(u16::from_le_bytes([m[6], m[7]]), 3);
        assert_eq!(u64::from_le_bytes(m[8..16].try_into().unwrap()), 0x1200_50d8);
        assert_eq!(&m[16..20], &[0xff, 0xff, 0, 0]);
        assert_eq!(&m[20..], &frame[..52]);
        let d = ext_desc(0x1300_0400, 120);
        assert_eq!(&d[24..32], &[0x00, 0x04, 0x00, 0x13, 0, 0, 120, 0]);
        assert!(d[..24].iter().chain(&d[32..]).all(|b| *b == 0));
    }
    /// What ath10k_htt_tx_64 sends for a data frame mac80211 handed over
    /// for hardware CCMP (fast-xmit: Protected set, no IV space since ath10k
    /// keys lack GENERATE_IV/PUT_IV_SPACE; non-QoS: ath10k_tx_h_nwifi has
    /// nothing to strip) and for EAPOL before keys (not Protected).
    #[test]
    fn encrypted_data_matches_the_ath10k_native_wifi_layout() {
        let (bssid, us) = ([0x7a, 0xcf, 0x84, 3, 0xee, 0xe5], [0x02, 1, 2, 3, 4, 5]);
        let mut f = llc_frame(bssid, us, [0xff; 6], 0x0800, &[0x45; 40]);
        f[1] |= 0x40;
        // FC: data, To-DS, Protected; duration 0; addr1 BSSID, addr2 SA, addr3 DA; seq 0.
        assert_eq!(&f[..4], &[0x08, 0x41, 0, 0]);
        assert_eq!((&f[4..10], &f[10..16], &f[16..22], &f[22..24]), (&bssid[..], &us[..], &[0xff; 6][..], &[0, 0][..]));
        // No CCMP header placeholder: LLC/SNAP straight after the 24-byte header.
        assert_eq!(&f[24..32], &[0xaa, 0xaa, 0x03, 0, 0, 0, 0x08, 0x00]);
        assert!(!no_encrypt(&f));
        let m = tx_frm(0, 9, no_encrypt(&f), 0x1200_5000, &f).unwrap();
        // flags0: MAC_HDR_PRESENT | native wifi << 5, NO_ENCRYPT clear.
        assert_eq!(m[1], 0x21);
        // flags1: vdev 0, ext TID 16 (non-QoS), POSTPONED.
        assert_eq!(u16::from_le_bytes([m[2], m[3]]), 16 << 6 | 1 << 11);
        assert_eq!(u16::from_le_bytes([m[4], m[5]]), f.len() as u16);
        assert_eq!(&m[16..20], &[0xff, 0xff, 0, 0]);
        let e = eapol_frame(bssid, us, &[2, 3, 0, 0]);
        assert!(no_encrypt(&e));
        assert_eq!(tx_frm(0, 1, no_encrypt(&e), 0, &e).unwrap()[1], 0x25);
    }
    #[test]
    fn completion_and_eapol_extraction() {
        assert_eq!(parse_tx_compl(&[7, 2, 2, 0, 3, 0, 9, 0]).unwrap(), Some(TxCompl { status: STATUS_NO_ACK, msdu_ids: vec![3, 9] }));
        assert_eq!(parse_tx_compl(&[7, 0, 3, 0, 1, 0]), Err(Error::Length));
        let mut f = vec![0x08, 0x02, 0, 0];
        f.extend_from_slice(&[0; 20]);
        f.extend_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e, 2, 3, 0, 5]);
        assert_eq!(eapol_payload(&f), Some(&[2, 3, 0, 5][..]));
        let mut q = vec![0x88, 0x02, 0, 0];
        q.extend_from_slice(&[0; 22]);
        q.extend_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e, 1]);
        assert_eq!(eapol_payload(&q), Some(&[1][..]));
        let mut e = vec![0x02; 12];
        e.extend_from_slice(&[0x88, 0x8e, 2, 3]);
        assert_eq!(eapol_payload(&e), Some(&[2, 3][..]));
        let tx = eapol_frame([1; 6], [2; 6], &[2, 3, 0, 5]);
        assert_eq!((&tx[..2], &tx[4..10], &tx[10..16], &tx[16..22]), (&[0x08, 0x01][..], &[1; 6][..], &[2; 6][..], &[1; 6][..]));
        assert_eq!(eapol_payload(&tx), Some(&[2, 3, 0, 5][..]));
        let mut from_ds = vec![0x08, 0x02, 0, 0];
        from_ds.extend_from_slice(&[0xff; 6]);
        from_ds.extend_from_slice(&[1; 6]);
        from_ds.extend_from_slice(&[9; 6]);
        from_ds.extend_from_slice(&[0, 0, 0xaa, 0xaa, 3, 0, 0, 0, 0x08, 0x06, 7]);
        let l = llc_payload(&from_ds).unwrap();
        assert_eq!((l.dst, l.src, l.ethertype, l.payload), ([0xff; 6], [9; 6], 0x0806, &[7][..]));
        let out = llc_frame([1; 6], [2; 6], [0xff; 6], 0x0800, &[4, 5]);
        assert_eq!((&out[16..22], &out[30..32], &out[32..]), (&[0xff; 6][..], &[0x08, 0x00][..], &[4, 5][..]));
        // Native wifi with the QoS subtype but no QoS control; raw with QoS and CCMP header.
        let mut nw = vec![0x88, 0x42, 0, 0];
        nw.extend_from_slice(&[2; 6]);
        nw.extend_from_slice(&[1; 6]);
        nw.extend_from_slice(&[9; 6]);
        nw.extend_from_slice(&[0, 0, 0xaa, 0xaa, 3, 0, 0, 0, 0x08, 0x00, 0x45]);
        let l = rx_llc(&nw, 1).unwrap();
        assert_eq!((l.dst, l.src, l.ethertype, l.payload), ([2; 6], [9; 6], 0x0800, &[0x45][..]));
        let mut raw = nw[..24].to_vec();
        raw.extend_from_slice(&[0, 0]);
        raw.extend_from_slice(&[0; 8]);
        raw.extend_from_slice(&nw[24..]);
        assert_eq!(rx_llc(&raw, 0).unwrap().payload, &[0x45][..]);
        let mut eth = vec![0xff; 6];
        eth.extend_from_slice(&[9; 6]);
        eth.extend_from_slice(&[0x08, 0x06, 1]);
        assert_eq!(rx_llc(&eth, 2).unwrap().ethertype, 0x0806);
        let mut llc = vec![0xff; 6];
        llc.extend_from_slice(&[9; 6]);
        llc.extend_from_slice(&[0, 9, 0xaa, 0xaa, 3, 0, 0, 0, 0x08, 0x06, 1]);
        assert_eq!(rx_llc(&llc, 3).unwrap().payload, &[1][..]);
        assert_eq!(rx_llc(&[0x80, 0, 0, 0], 1), Err(RxDrop::NotData));
        let mut ip = f.clone();
        ip[31] = 0x00;
        assert_eq!(eapol_payload(&ip), None);
    }
}
