//! ath10k WMI-TLV station bring-up up to association (Linux v6.12
//! adc218676eef wmi-tlv.c/mac.c): the vdev parameters ath10k_add_interface
//! sets, vdev start on the BSS channel (ath10k_vdev_start_restart for a STA
//! vdev), peer create for the AP (ath10k_sta_state NOTEXIST->NONE),
//! management TX by reference (ath10k_wmi_tlv_op_gen_mgmt_tx_send; the
//! firmware reads the frame by DMA), and the events that answer them.
//! `tools/sta_fixture.c` compiles the real generators.
use crate::{Error, Result, le16, le32, wmi};
use alloc::vec::Vec;

pub mod cmd {
    pub const VDEV_START_REQUEST: u32 = 0x5003;
    pub const VDEV_SET_PARAM: u32 = 0x5008;
    pub const PEER_CREATE: u32 = 0x6001;
    pub const MGMT_TX_SEND: u32 = 0x7008;
    pub const VDEV_UP: u32 = 0x5005;
    pub const VDEV_STOP: u32 = 0x5006;
    pub const VDEV_DOWN: u32 = 0x5007;
    pub const PEER_DELETE: u32 = 0x6002;
    pub const VDEV_INSTALL_KEY: u32 = 0x5009;
    pub const PEER_SET_PARAM: u32 = 0x6004;
    pub const PEER_ASSOC: u32 = 0x6005;
    pub const STA_POWERSAVE_MODE: u32 = 0x9001;
    pub const STA_POWERSAVE_PARAM: u32 = 0x9002;
}
pub mod event {
    pub const VDEV_START_RESP: u32 = 0x5001;
    pub const VDEV_STOPPED: u32 = 0x5002;
    pub const PEER_STA_KICKOUT: u32 = 0x6001;
    pub const MGMT_TX_COMPLETION: u32 = 0x7006;
    pub const VDEV_INSTALL_KEY_COMPLETE: u32 = 0x5003;
    pub const PEER_ASSOC_CONF: u32 = 0x6006;
}
mod tag {
    pub const ARRAY_BYTE: u16 = 0x11;
    pub const ARRAY_STRUCT: u16 = 0x12;
    pub const VDEV_START_RESPONSE_EVENT: u16 = 0x28;
    pub const CHANNEL: u16 = 0x50;
    pub const VDEV_START_REQUEST_CMD: u16 = 0x58;
    pub const VDEV_SET_PARAM_CMD: u16 = 0x5f;
    pub const PEER_CREATE_CMD: u16 = 0x61;
    pub const PEER_DELETE_CMD: u16 = 0x62;
    pub const VDEV_STOP_CMD: u16 = 0x5d;
    pub const VDEV_DOWN_CMD: u16 = 0x5e;
    pub const MGMT_TX_CMD: u16 = 0x1a6;
    pub const MGMT_TX_COMPL_EVENT: u16 = 0x1a7;
    pub const VDEV_UP_CMD: u16 = 0x5c;
    pub const VDEV_INSTALL_KEY_CMD: u16 = 0x60;
    pub const PEER_SET_PARAM_CMD: u16 = 0x64;
    pub const PEER_ASSOC_COMPLETE_CMD: u16 = 0x65;
    pub const VHT_RATE_SET: u16 = 0x66;
    pub const STA_POWERSAVE_MODE_CMD: u16 = 0x6c;
    pub const STA_POWERSAVE_PARAM_CMD: u16 = 0x6d;
}
/// enum wmi_sta_powersave_param and the values ath10k_add_interface uses
/// for a station without U-APSD; enum wmi_sta_ps_mode.
pub mod sta_ps {
    pub const PARAM_RX_WAKE_POLICY: u32 = 0;
    pub const PARAM_TX_WAKE_THRESHOLD: u32 = 1;
    pub const PARAM_PSPOLL_COUNT: u32 = 2;
    pub const RX_WAKE_POLICY_WAKE: u32 = 0;
    pub const TX_WAKE_THRESHOLD_ALWAYS: u32 = 1;
    pub const PSPOLL_COUNT_NO_MAX: u32 = 0;
    pub const MODE_DISABLED: u32 = 0;
    pub const MODE_ENABLED: u32 = 1;
}
/// WMI_TLV_PEER_DUMMY_VAR (ath10k_bss_assoc's powersave workaround poke).
pub const PEER_PARAM_DUMMY_VAR: u32 = 0xff;
/// wmi_tlv_peer_flags (ath10k's peer_flags map for TLV firmware).
pub mod peer_flag {
    pub const AUTH: u32 = 0x1;
    pub const QOS: u32 = 0x2;
    pub const NEED_PTK_4_WAY: u32 = 0x4;
}
/// WMI_TLV_PEER_AUTHORIZE (ath10k_station_authorize).
pub const PEER_PARAM_AUTHORIZE: u32 = 0x3;
/// wmi_tlv_key_cipher_suites[WMI_CIPHER_AES_CCM] and WMI_KEY_* flags.
pub const CIPHER_AES_CCM: u32 = 4;
pub const KEY_PAIRWISE: u32 = 0x0;
pub const KEY_GROUP: u32 = 0x1;
/// enum wmi_tlv_vdev_param.
pub mod vdev_param {
    pub const BEACON_INTERVAL: u32 = 0x3;
    pub const DEF_KEYID: u32 = 0x21;
    pub const TX_ENCAP_TYPE: u32 = 0x30;
}
/// enum ath10k_hw_txrx_mode: ath10k_add_interface sets NATIVE_WIFI.
pub const TXRX_NATIVE_WIFI: u32 = 1;
/// WMI_TLV_PEER_TYPE_DEFAULT, as ath10k_sta_state creates the AP peer.
pub const PEER_TYPE_DEFAULT: u32 = 0;
/// WMI_TLV_MGMT_TX_FRAME_MAX_LEN: bytes of the frame copied into the command.
pub const MGMT_TX_COPY_MAX: usize = 64;
/// HTT_TLV_T2H_MSG_TYPE_PEER_MAP.
pub const HTT_T2H_PEER_MAP: u8 = 0x3;

fn tlv(out: &mut Vec<u8>, tag: u16, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(value);
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn mac_addr(mac: [u8; 6]) -> [u8; 8] {
    let mut b = [0; 8];
    b[..6].copy_from_slice(&mac);
    b
}

/// ath10k_wmi_tlv_op_gen_vdev_set_param.
pub fn vdev_set_param(vdev: u32, param: u32, value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_SET_PARAM_CMD, &words(&[vdev, param, value]));
    out
}
/// The BSS channel as ath10k_vdev_start_restart fills wmi_channel_arg for a
/// station: frequency, centre (20 MHz here), phy mode and the regulatory power
/// in 0.5 dBm units; no passive/HT/VHT/radar flags (those are scan-list only).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VdevChannel {
    pub freq: u16,
    pub mode: u8,
    pub max_power: u8,
    pub max_reg_power: u8,
    pub antenna_gain: u8,
}
/// ath10k_wmi_tlv_op_gen_vdev_start (not a restart) for a STA vdev: no SSID,
/// no NoA descriptors.
pub fn vdev_start(vdev: u32, bcn_intval: u32, dtim_period: u32, ch: &VdevChannel) -> Vec<u8> {
    // vdev_id, requestor_id, bcn_intval, dtim_period, flags, ssid (len + 32),
    // bcn_tx_rate, bcn_tx_power, num_noa_descr, disable_hw_ack.
    let mut cmd = words(&[vdev, 0, bcn_intval, dtim_period, 0, 0]);
    cmd.extend_from_slice(&[0; 32]);
    cmd.extend_from_slice(&words(&[0, 0, 0, 0]));
    let f = u32::from(ch.freq);
    let reginfo0 = u32::from(ch.max_power) << 8 | u32::from(ch.max_reg_power) << 16;
    let reginfo1 = u32::from(ch.antenna_gain) | u32::from(ch.max_power) << 8;
    let channel = words(&[f, f, 0, u32::from(ch.mode), reginfo0, reginfo1]);
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_START_REQUEST_CMD, &cmd);
    tlv(&mut out, tag::CHANNEL, &channel);
    tlv(&mut out, tag::ARRAY_STRUCT, &[]);
    out
}
/// ath10k_wmi_tlv_op_gen_peer_create.
pub fn peer_create(vdev: u32, peer: [u8; 6], peer_type: u32) -> Vec<u8> {
    let mut v = words(&[vdev]);
    v.extend_from_slice(&mac_addr(peer));
    v.extend_from_slice(&peer_type.to_le_bytes());
    let mut out = Vec::new();
    tlv(&mut out, tag::PEER_CREATE_CMD, &v);
    out
}
/// ath10k_wmi_tlv_op_gen_mgmt_tx_send: the firmware DMAs `frame` from
/// `paddr`; the first 64 bytes (rounded up to 4) also travel in the command.
/// Unprotected frames only (no CCMP MIC room is added).
pub fn mgmt_tx(vdev: u32, desc_id: u32, paddr: u64, frame: &[u8]) -> Result<Vec<u8>> {
    if frame.len() < 24 || frame[1] & 0x40 != 0 {
        return Err(Error::Unsupported);
    }
    let buf_len = frame.len().min(MGMT_TX_COPY_MAX).div_ceil(4) * 4;
    let mut cmd = words(&[vdev, desc_id, 0]);
    cmd.extend_from_slice(&paddr.to_le_bytes());
    cmd.extend_from_slice(&words(&[frame.len() as u32, buf_len as u32]));
    let mut copy = frame[..frame.len().min(buf_len)].to_vec();
    copy.resize(buf_len, 0);
    let mut out = Vec::new();
    tlv(&mut out, tag::MGMT_TX_CMD, &cmd);
    tlv(&mut out, tag::ARRAY_BYTE, &copy);
    out.resize(out.len().div_ceil(4) * 4, 0);
    Ok(out)
}

/// What ath10k_peer_assoc_prepare fills for an AP peer of a non-HT, non-VHT
/// station (h_basic, h_crypto, h_rates, h_qos, h_phymode).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerAssoc {
    pub vdev: u32,
    pub mac: [u8; 6],
    pub aid: u32,
    pub flags: u32,
    pub caps: u32,
    pub listen_interval: u32,
    pub nss: u32,
    pub phymode: u32,
    /// ath10k_mac_bitrate_to_rate values: 500 kb/s units, bit 7 for CCK.
    pub legacy_rates: Vec<u8>,
}
/// ath10k_wmi_tlv_op_gen_peer_assoc (a new association, no HT/VHT rates).
pub fn peer_assoc(a: &PeerAssoc) -> Result<Vec<u8>> {
    if a.legacy_rates.len() > 128 {
        return Err(Error::Length);
    }
    let mut cmd = mac_addr(a.mac).to_vec();
    cmd.extend_from_slice(&words(&[
        a.vdev,
        1,
        a.aid,
        a.flags,
        a.caps,
        a.listen_interval,
        0,
        0,
        0,
        0,
        a.nss,
        0,
        a.phymode,
        0,
        0,
        a.legacy_rates.len() as u32,
        0,
    ]));
    let mut rates = a.legacy_rates.clone();
    rates.resize(rates.len().div_ceil(4) * 4, 0);
    let mut out = Vec::new();
    tlv(&mut out, tag::PEER_ASSOC_COMPLETE_CMD, &cmd);
    tlv(&mut out, tag::ARRAY_BYTE, &rates);
    tlv(&mut out, tag::ARRAY_BYTE, &[]);
    tlv(&mut out, tag::VHT_RATE_SET, &[0; 16]);
    Ok(out)
}
/// The legacy rates ath10k_peer_assoc_h_rates reports: the band's bitrates
/// (ath10k_g_rates / ath10k_a_rates order) that the AP's Supported Rates or
/// Extended Supported Rates list, as ath10k_mac_bitrate_to_rate values.
pub fn legacy_rates(band_2ghz: bool, ap_rates: &[u8]) -> Vec<u8> {
    const G: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
    let band: &[u8] = if band_2ghz { &G } else { &G[4..] };
    band.iter()
        .filter(|r| ap_rates.iter().any(|a| a & 0x7f == **r))
        .map(|&r| if matches!(r, 2 | 4 | 11 | 22) { r | 0x80 } else { r })
        .collect()
}
/// ath10k_wmi_tlv_op_gen_vdev_up.
pub fn vdev_up(vdev: u32, aid: u32, bssid: [u8; 6]) -> Vec<u8> {
    let mut v = words(&[vdev, aid]);
    v.extend_from_slice(&mac_addr(bssid));
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_UP_CMD, &v);
    out
}
/// ath10k_wmi_tlv_op_gen_vdev_down: the station leaves its BSS (ath10k_bss_disassoc).
pub fn vdev_down(vdev: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_DOWN_CMD, &words(&[vdev]));
    out
}
/// ath10k_wmi_tlv_op_gen_vdev_stop: the vdev leaves its channel; VDEV_STOPPED follows.
pub fn vdev_stop(vdev: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_STOP_CMD, &words(&[vdev]));
    out
}
/// ath10k_wmi_tlv_op_gen_peer_delete; an HTT peer unmap follows.
pub fn peer_delete(vdev: u32, peer: [u8; 6]) -> Vec<u8> {
    let mut v = words(&[vdev]);
    v.extend_from_slice(&mac_addr(peer));
    let mut out = Vec::new();
    tlv(&mut out, tag::PEER_DELETE_CMD, &v);
    out
}
/// ath10k_wmi_tlv_op_gen_set_sta_ps.
pub fn sta_ps_param(vdev: u32, param: u32, value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, tag::STA_POWERSAVE_PARAM_CMD, &words(&[vdev, param, value]));
    out
}
/// ath10k_wmi_tlv_op_gen_set_psmode.
pub fn sta_ps_mode(vdev: u32, mode: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, tag::STA_POWERSAVE_MODE_CMD, &words(&[vdev, mode]));
    out
}
/// ath10k_wmi_tlv_op_gen_peer_set_param.
pub fn peer_set_param(vdev: u32, peer: [u8; 6], param: u32, value: u32) -> Vec<u8> {
    let mut v = words(&[vdev]);
    v.extend_from_slice(&mac_addr(peer));
    v.extend_from_slice(&words(&[param, value]));
    let mut out = Vec::new();
    tlv(&mut out, tag::PEER_SET_PARAM_CMD, &v);
    out
}
/// ath10k_wmi_tlv_op_gen_vdev_install_key as ath10k_send_key fills it for a
/// CCMP key (no MIC keys, no sequence counters).
pub fn install_key(vdev: u32, peer: [u8; 6], index: u32, flags: u32, key: &[u8]) -> Result<Vec<u8>> {
    if key.len() != 16 {
        return Err(Error::Length);
    }
    let mut cmd = words(&[vdev]);
    cmd.extend_from_slice(&mac_addr(peer));
    cmd.extend_from_slice(&words(&[index, flags, CIPHER_AES_CCM]));
    cmd.extend_from_slice(&[0; 24 + 32]);
    cmd.extend_from_slice(&words(&[key.len() as u32, 0, 0]));
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_INSTALL_KEY_CMD, &cmd);
    tlv(&mut out, tag::ARRAY_BYTE, key);
    Ok(out)
}
/// wmi_vdev_start_response_event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VdevStartResp {
    pub vdev: u32,
    pub req_id: u32,
    pub resp_type: u32,
    pub status: u32,
}
/// ath10k_wmi_tlv_op_pull_vdev_start_ev.
pub fn parse_vdev_start_resp(body: &[u8]) -> Result<VdevStartResp> {
    let v = wmi::tlvs(body)?
        .into_iter()
        .find(|(t, _)| *t == tag::VDEV_START_RESPONSE_EVENT)
        .map(|(_, v)| v)
        .ok_or(Error::Missing)?;
    let w = |i: usize| v.get(i * 4..i * 4 + 4).ok_or(Error::Length).and_then(le32);
    Ok(VdevStartResp { vdev: w(0)?, req_id: w(1)?, resp_type: w(2)?, status: w(3)? })
}
/// wmi_tlv_mgmt_tx_compl_ev: status 0 is acknowledged (wmi_process_mgmt_tx_comp).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MgmtTxCompl {
    pub desc_id: u32,
    pub status: u32,
}
/// ath10k_wmi_tlv_op_pull_mgmt_tx_compl_ev.
pub fn parse_mgmt_tx_compl(body: &[u8]) -> Result<MgmtTxCompl> {
    let v = wmi::tlvs(body)?
        .into_iter()
        .find(|(t, _)| *t == tag::MGMT_TX_COMPL_EVENT)
        .map(|(_, v)| v)
        .ok_or(Error::Missing)?;
    let w = |i: usize| v.get(i * 4..i * 4 + 4).ok_or(Error::Length).and_then(le32);
    Ok(MgmtTxCompl { desc_id: w(0)?, status: w(1)? })
}
/// HTT_TLV_T2H_MSG_TYPE_PEER_MAP (htt_resp_hdr + htt_rx_peer_map).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeerMap {
    pub vdev: u8,
    pub peer_id: u16,
    pub mac: [u8; 6],
}
pub fn parse_peer_map(payload: &[u8]) -> Result<Option<PeerMap>> {
    if payload.first() != Some(&HTT_T2H_PEER_MAP) {
        return Ok(None);
    }
    let p = payload.get(..10).ok_or(Error::Length)?;
    let mut mac = [0; 6];
    mac.copy_from_slice(&p[4..10]);
    Ok(Some(PeerMap { vdev: p[1], peer_id: le16(&p[2..4])?, mac }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    #[test]
    fn mgmt_tx_copies_at_most_64_bytes_rounded() {
        let frame: Vec<u8> = (0..30u8).map(|i| if i == 0 { 0xb0 } else { i }).collect();
        let c = mgmt_tx(0, 7, 0x1300_0000, &frame).unwrap();
        // tlv(4)+cmd(28) + tlv(4)+32 bytes.
        assert_eq!(c.len(), 4 + 28 + 4 + 32);
        assert_eq!(&c[0..4], &[28, 0, 0xa6, 0x01]);
        assert_eq!(u64::from_le_bytes(c[16..24].try_into().unwrap()), 0x1300_0000);
        assert_eq!(le32(&c[24..28]).unwrap(), 30);
        assert_eq!(le32(&c[28..32]).unwrap(), 32);
        assert_eq!(&c[36..66], &frame[..]);
        assert_eq!(&c[66..68], &[0, 0]);
        let long = vec![0u8; 200];
        assert_eq!(mgmt_tx(0, 1, 0, &long).unwrap().len(), 4 + 28 + 4 + 64);
        let mut protected = frame.clone();
        protected[1] = 0x40;
        assert_eq!(mgmt_tx(0, 1, 0, &protected), Err(Error::Unsupported));
    }
    #[test]
    fn events_parse() {
        let mut b = Vec::new();
        tlv(&mut b, tag::VDEV_START_RESPONSE_EVENT, &words(&[0, 0, 0, 0]));
        assert_eq!(parse_vdev_start_resp(&b).unwrap(), VdevStartResp { vdev: 0, req_id: 0, resp_type: 0, status: 0 });
        let mut b = Vec::new();
        tlv(&mut b, tag::MGMT_TX_COMPL_EVENT, &words(&[3, 0, 0, 0, 0]));
        assert_eq!(parse_mgmt_tx_compl(&b).unwrap(), MgmtTxCompl { desc_id: 3, status: 0 });
        let p = [3, 0, 5, 0, 1, 2, 3, 4, 5, 6, 0, 0];
        assert_eq!(parse_peer_map(&p).unwrap(), Some(PeerMap { vdev: 0, peer_id: 5, mac: [1, 2, 3, 4, 5, 6] }));
        assert_eq!(parse_peer_map(&[1, 0]).unwrap(), None);
    }
}
