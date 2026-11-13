//! ath10k WMI-TLV scan bring-up (Linux v6.12 wmi-tlv.c/wmi.c/mac.c,
//! adc218676eef): pdev regdomain, scan channel list, STA vdev create and a
//! passive start scan as ath10k_hw_scan builds one for a request without SSIDs,
//! then the scan and management-rx events and the beacon/probe-response fields
//! a scan reports. `tools/check-source.py` compiles the real generators;
//! `examples/source-vectors.rs` compares them with these.
use crate::{Error, Result, ath_regd::RegPair, le16, le32, wmi};
use alloc::vec::Vec;

pub mod cmd {
    pub const PDEV_SET_REGDOMAIN: u32 = 0x4001;
    pub const SCAN_CHAN_LIST: u32 = 0x3003;
    pub const VDEV_CREATE: u32 = 0x5001;
    pub const START_SCAN: u32 = 0x3001;
}
pub mod event {
    pub const SCAN: u32 = 0x3001;
    pub const MGMT_RX: u32 = 0x7001;
}
mod tag {
    pub const ARRAY_UINT32: u16 = 0x10;
    pub const ARRAY_BYTE: u16 = 0x11;
    pub const ARRAY_STRUCT: u16 = 0x12;
    pub const ARRAY_FIXED_STRUCT: u16 = 0x13;
    pub const SCAN_EVENT: u16 = 0x24;
    pub const MGMT_RX_HDR: u16 = 0x2c;
    pub const START_SCAN_CMD: u16 = 0x4d;
    pub const SCAN_CHAN_LIST_CMD: u16 = 0x4f;
    pub const CHANNEL: u16 = 0x50;
    pub const PDEV_SET_REGDOMAIN_CMD: u16 = 0x51;
    pub const VDEV_CREATE_CMD: u16 = 0x56;
}
/// enum wmi_scan_event_type.
pub mod scan_event {
    pub const STARTED: u32 = 1 << 0;
    pub const COMPLETED: u32 = 1 << 1;
    pub const BSS_CHANNEL: u32 = 1 << 2;
    pub const FOREIGN_CHANNEL: u32 = 1 << 3;
    pub const DEQUEUED: u32 = 1 << 4;
    pub const PREEMPTED: u32 = 1 << 5;
    pub const START_FAILED: u32 = 1 << 6;
    pub const FOREIGN_CHANNEL_EXIT: u32 = 1 << 8;
}
pub const SCAN_EVENT_BYTES: usize = 24;
pub const MGMT_RX_HDR_BYTES: usize = 40;
pub const NOISE_FLOOR: i32 = -95;
pub const VDEV_TYPE_STA: u32 = 2;
pub const MODE_11A: u8 = 0;
pub const MODE_11G: u8 = 1;
/// core.h ATH10K_SCAN_ID; ath10k_wmi_start_scan_init scan_req_id.
const SCAN_ID: u32 = 0;
const SCAN_REQ_ID: u32 = 1;
const HOST_PREFIX: u32 = 0xa000;
const PRIORITY_LOW: u32 = 1;
const FLAG_PASSIVE: u32 = 0x1;
const CHAN_STAT_EVENT: u32 = 0x10;
const FILTER_PROBE_REQ: u32 = 0x20;
/// wmi.h WMI_CHAN_FLAG_*.
const CHAN_HT40_PLUS: u32 = 1 << 6;
const CHAN_PASSIVE: u32 = 1 << 7;
const CHAN_ADHOC_ALLOWED: u32 = 1 << 8;
const CHAN_DFS: u32 = 1 << 10;
const CHAN_ALLOW_HT: u32 = 1 << 11;
const CHAN_ALLOW_VHT: u32 = 1 << 12;
/// wmi.h WMI_RX_STATUS_ERR_CRC/DECRYPT/KEY_CACHE_MISS: ath10k drops these.
const RX_DROP: u32 = 0x01 | 0x08 | 0x20;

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
fn pad4(mut b: Vec<u8>) -> Vec<u8> {
    b.resize(b.len().div_ceil(4) * 4, 0);
    b
}

/// ath10k_wmi_tlv_op_gen_pdev_set_rd with ath10k_regd_update's arguments.
pub fn set_regdomain(p: &RegPair) -> Vec<u8> {
    let rd = u32::from(p.reg_domain);
    let mut out = Vec::new();
    tlv(&mut out, tag::PDEV_SET_REGDOMAIN_CMD, &words(&[0, rd, rd, rd, u32::from(p.ctl_2ghz), u32::from(p.ctl_5ghz)]));
    out
}

/// One wmi_channel_arg as ath10k_update_channel_list fills it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel {
    pub freq: u16,
    pub passive: bool,
    pub allow_ibss: bool,
    pub ht40plus: bool,
    pub radar: bool,
    /// 0.5 dBm units, as ath10k doubles cfg80211's dBm.
    pub max_power: u8,
    pub max_reg_power: u8,
    pub antenna_gain: u8,
    pub mode: u8,
}
impl Channel {
    pub fn number(&self) -> u16 {
        frequency_channel(self.freq)
    }
}
/// ath10k_wmi_put_wmi_channel (no 80+80/160 here).
fn put_channel(c: &Channel) -> Vec<u8> {
    let mut flags = CHAN_ALLOW_HT | CHAN_ALLOW_VHT;
    if c.passive {
        flags |= CHAN_PASSIVE;
    }
    if c.allow_ibss {
        flags |= CHAN_ADHOC_ALLOWED;
    }
    if c.ht40plus {
        flags |= CHAN_HT40_PLUS;
    }
    if c.radar {
        flags |= CHAN_DFS;
    }
    let f = u32::from(c.freq);
    let reginfo0 = u32::from(c.max_power) << 8 | u32::from(c.max_reg_power) << 16;
    let reginfo1 = u32::from(c.antenna_gain) | u32::from(c.max_power) << 8;
    words(&[f, f, 0, flags | u32::from(c.mode), reginfo0, reginfo1])
}
/// ath10k_wmi_tlv_op_gen_scan_chan_list.
pub fn channel_list(channels: &[Channel]) -> Result<Vec<u8>> {
    if channels.is_empty() || channels.len() > 64 {
        return Err(Error::Length);
    }
    let mut out = Vec::new();
    tlv(&mut out, tag::SCAN_CHAN_LIST_CMD, &words(&[channels.len() as u32]));
    let mut array = Vec::new();
    for c in channels {
        tlv(&mut array, tag::CHANNEL, &put_channel(c));
    }
    tlv(&mut out, tag::ARRAY_STRUCT, &array);
    Ok(out)
}
/// The channels ath10k advertises (ath10k_2ghz_channels/ath10k_5ghz_channels,
/// 1-13 and 36-165), flagged as every ath world regdomain allows them
/// (regd.c ath_world_regdom_*): 2.4 GHz 1-11 active, 12-13 passive; all
/// 5 GHz passive, 52-144 DFS. 5 GHz is clipped to the firmware's reported
/// low/high frequencies, as ath10k_mac_update_channel_list does. 20 dBm.
pub fn world_channels(low_5ghz: u32, high_5ghz: u32) -> Vec<Channel> {
    let mut out = Vec::new();
    for ch in 1..=13u16 {
        let freq = 2407 + 5 * ch;
        let active = ch <= 11;
        out.push(Channel {
            freq,
            passive: !active,
            allow_ibss: active,
            ht40plus: ch <= 9,
            radar: false,
            max_power: 40,
            max_reg_power: 40,
            antenna_gain: 0,
            mode: MODE_11G,
        });
    }
    let five: [u16; 25] = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165];
    for ch in five {
        let freq = 5000 + 5 * ch;
        if low_5ghz != 0 && high_5ghz != 0 && (u32::from(freq) < low_5ghz || u32::from(freq) > high_5ghz) {
            continue;
        }
        // HT40+ pairs: 36/40, 44/48, ..., 149/153, 157/161; 165 has no partner.
        let index = if ch >= 149 { (ch - 149) / 4 } else { (ch - 36) / 4 };
        out.push(Channel {
            freq,
            passive: true,
            allow_ibss: false,
            ht40plus: ch != 165 && index % 2 == 0,
            radar: (52..=144).contains(&ch),
            max_power: 40,
            max_reg_power: 40,
            antenna_gain: 0,
            mode: MODE_11A,
        });
    }
    out
}
/// ath10k_wmi_tlv_op_gen_vdev_create.
pub fn vdev_create(vdev: u32, kind: u32, subtype: u32, mac: [u8; 6]) -> Vec<u8> {
    let mut v = words(&[vdev, kind, subtype]);
    v.extend_from_slice(&mac_addr(mac));
    let mut out = Vec::new();
    tlv(&mut out, tag::VDEV_CREATE_CMD, &v);
    out
}
/// ath10k_wmi_tlv_op_gen_start_scan for ath10k_hw_scan's passive request:
/// ath10k_wmi_start_scan_init defaults, broadcast BSSID, no SSID or IE.
pub fn start_passive_scan(vdev: u32, freqs: &[u16]) -> Result<Vec<u8>> {
    if freqs.is_empty() || freqs.len() > 64 {
        return Err(Error::Length);
    }
    let notify = scan_event::STARTED
        | scan_event::COMPLETED
        | scan_event::BSS_CHANNEL
        | scan_event::FOREIGN_CHANNEL
        | scan_event::FOREIGN_CHANNEL_EXIT
        | scan_event::DEQUEUED;
    let flags = (CHAN_STAT_EVENT | FLAG_PASSIVE) ^ FILTER_PROBE_REQ;
    let mut c = words(&[
        HOST_PREFIX | SCAN_ID,
        HOST_PREFIX | SCAN_REQ_ID,
        vdev,
        PRIORITY_LOW,
        notify,
        50,
        150,
        50,
        500,
        0,
        0,
        0,
        20000,
        5,
        flags,
        0,
        freqs.len() as u32,
        1,
        0,
        0,
        3,
    ]);
    c.extend_from_slice(&[0; 16]);
    let mut out = Vec::new();
    tlv(&mut out, tag::START_SCAN_CMD, &c);
    tlv(&mut out, tag::ARRAY_UINT32, &words(&freqs.iter().map(|f| u32::from(*f)).collect::<Vec<_>>()));
    tlv(&mut out, tag::ARRAY_FIXED_STRUCT, &[]);
    tlv(&mut out, tag::ARRAY_FIXED_STRUCT, &mac_addr([0xff; 6]));
    tlv(&mut out, tag::ARRAY_BYTE, &[]);
    Ok(pad4(out))
}

/// wmi-tlv.h enum wmi_tlv_pdev_param values ath10k_start sets.
pub mod pdev_param {
    pub const TX_CHAIN_MASK: u32 = 0x1;
    pub const RX_CHAIN_MASK: u32 = 0x2;
    pub const DYNAMIC_BW: u32 = 0xa;
    pub const PMF_QOS: u32 = 0x22;
    pub const ARP_AC_OVERRIDE: u32 = 0x23;
    pub const ANI_ENABLE: u32 = 0x25;
    pub const IDLE_PS_CONFIG: u32 = 0x2c;
    pub const BURST_ENABLE: u32 = 0x30;
}
pub const PDEV_SET_PARAM_CMDID: u32 = 0x4003;
pub const CHAN_INFO_EVENTID: u32 = 0x4002;
const TAG_PDEV_SET_PARAM_CMD: u16 = 0x52;
const TAG_CHAN_INFO_EVENT: u16 = 0x26;
pub const CHAN_INFO_BYTES: usize = 52;
/// enum wmi_tlv_service WMI_TLV_SERVICE_BURST; wmi.h WMI_MAX_SPATIAL_STREAM.
pub const SERVICE_BURST: u32 = 37;
const MAX_SPATIAL_STREAM: u32 = 3;
/// ath10k_wmi_tlv_op_gen_pdev_set_param.
pub fn pdev_set_param(param: u32, value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    tlv(&mut out, TAG_PDEV_SET_PARAM_CMD, &words(&[0, param, value]));
    out
}
/// The pdev parameters ath10k_start sets on TLV firmware, in its order, with
/// the service-dependent ones this firmware advertises: PMF QoS, dynamic
/// bandwidth, burst off (WMI_SERVICE_BURST), idle power-save config, the
/// tx/rx chain masks from num_rf_chains (__ath10k_set_antenna), ARP AC
/// override 0 and ANI on. Spoofed-MAC OUI and adaptive OCS/CCA are not here.
pub fn start_params(svc: &wmi::ServiceReady) -> Vec<(&'static str, u32, u32)> {
    let chains = (1u32 << svc.num_rf_chains.min(MAX_SPATIAL_STREAM)) - 1;
    let mut out = alloc::vec![("pmf qos", pdev_param::PMF_QOS, 1), ("dynamic bw", pdev_param::DYNAMIC_BW, 1)];
    if svc.enabled(SERVICE_BURST, (svc.services.len() * 4) as u32) {
        out.push(("burst", pdev_param::BURST_ENABLE, 0));
    }
    out.extend([
        ("idle ps", pdev_param::IDLE_PS_CONFIG, 1),
        ("tx chains", pdev_param::TX_CHAIN_MASK, chains),
        ("rx chains", pdev_param::RX_CHAIN_MASK, chains),
        ("arp ac", pdev_param::ARP_AC_OVERRIDE, 0),
        ("ani", pdev_param::ANI_ENABLE, 1),
    ]);
    out
}
/// One WMI_TLV_CHAN_INFO_EVENTID (ath10k_wmi_tlv_op_pull_ch_info_ev).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChanInfo {
    pub err: u32,
    pub freq: u32,
    pub flags: u32,
    pub noise_floor: i32,
    pub rx_clear: u32,
    pub cycles: u32,
    pub rx_frames: u32,
}
pub fn parse_chan_info(body: &[u8]) -> Result<ChanInfo> {
    let ev = find(body, TAG_CHAN_INFO_EVENT)?.ok_or(Error::Missing)?;
    if ev.len() < CHAN_INFO_BYTES {
        return Err(Error::Length);
    }
    let w = |i: usize| le32(&ev[i * 4..i * 4 + 4]);
    Ok(ChanInfo { err: w(0)?, freq: w(1)?, flags: w(2)?, noise_floor: w(3)? as i32, rx_clear: w(4)?, cycles: w(5)?, rx_frames: w(8)? })
}
/// htt.h HTT_H2T_MSG_TYPE_VERSION_REQ: ath10k_htt_h2t_ver_req_msg's 4 bytes.
pub const HTT_VERSION_REQUEST: [u8; 4] = [0; 4];
/// HTT_TLV_T2H_MSG_TYPE_VERSION_CONF: (major, minor).
pub fn htt_version(payload: &[u8]) -> Option<(u8, u8)> {
    (payload.len() >= 4 && payload[0] == 0).then(|| (payload[2], payload[1]))
}

fn find(body: &[u8], wanted: u16) -> Result<Option<&[u8]>> {
    Ok(wmi::tlvs(body)?.into_iter().find(|(t, _)| *t == wanted).map(|(_, v)| v))
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScanEvent {
    pub kind: u32,
    pub reason: u32,
    pub freq: u32,
    pub req_id: u32,
    pub scan_id: u32,
    pub vdev: u32,
}
/// ath10k_wmi_tlv_op_pull_scan_ev.
pub fn parse_scan_event(body: &[u8]) -> Result<ScanEvent> {
    let ev = find(body, tag::SCAN_EVENT)?.ok_or(Error::Missing)?;
    if ev.len() < SCAN_EVENT_BYTES {
        return Err(Error::Length);
    }
    let w = |i: usize| le32(&ev[i * 4..i * 4 + 4]);
    Ok(ScanEvent { kind: w(0)?, reason: w(1)?, freq: w(2)?, req_id: w(3)?, scan_id: w(4)?, vdev: w(5)? })
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MgmtRx<'a> {
    pub channel: u32,
    pub snr: u32,
    pub status: u32,
    pub frame: &'a [u8],
}
impl MgmtRx<'_> {
    /// ath10k_wmi_event_mgmt_rx: status->signal = snr + noise floor.
    pub fn rssi(&self) -> i32 {
        self.snr as i32 + NOISE_FLOOR
    }
    /// Frames ath10k drops before mac80211: CRC, decrypt and key-cache errors.
    pub fn dropped(&self) -> bool {
        self.status & RX_DROP != 0
    }
}
/// ath10k_wmi_tlv_op_pull_mgmt_rx_ev: header and buf_len bytes of the frame.
pub fn parse_mgmt_rx(body: &[u8]) -> Result<MgmtRx<'_>> {
    let (mut hdr, mut frame) = (None, None);
    for (t, v) in wmi::tlvs(body)? {
        match t {
            tag::MGMT_RX_HDR => hdr = Some(v),
            tag::ARRAY_BYTE => frame = Some(v),
            _ => {}
        }
    }
    let (Some(hdr), Some(frame)) = (hdr, frame) else {
        return Err(Error::Missing);
    };
    if hdr.len() < MGMT_RX_HDR_BYTES {
        return Err(Error::Length);
    }
    let w = |i: usize| le32(&hdr[i * 4..i * 4 + 4]);
    let len = w(4)? as usize;
    Ok(MgmtRx { channel: w(0)?, snr: w(1)?, status: w(5)?, frame: frame.get(..len).ok_or(Error::Length)? })
}
/// One beacon or probe response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bss {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    /// DS Parameter Set channel, when the frame carries one.
    pub ds_channel: Option<u8>,
    pub probe_response: bool,
}
/// IEEE 802.11 beacon (subtype 8) or probe response (5): BSSID (addr3) and
/// the SSID and DS Parameter Set elements after the 12 fixed bytes.
pub fn parse_bss(frame: &[u8]) -> Result<Option<Bss>> {
    if frame.len() < 24 + 12 {
        return Err(Error::Length);
    }
    let fc = le16(&frame[..2])?;
    let subtype = (fc >> 4) & 0xf;
    if (fc >> 2) & 3 != 0 || !matches!(subtype, 5 | 8) {
        return Ok(None);
    }
    let mut bssid = [0; 6];
    bssid.copy_from_slice(&frame[16..22]);
    let (mut ssid, mut ds) = (None, None);
    let mut ies = &frame[36..];
    while ies.len() >= 2 {
        let (id, n) = (ies[0], ies[1] as usize);
        // A frame from the HTT ring keeps its 4-byte FCS (raw decap); a
        // truncated last element ends the element list.
        let Some(value) = ies.get(2..2 + n) else { break };
        match id {
            0 if ssid.is_none() => {
                if n > 32 {
                    return Err(Error::Length);
                }
                ssid = Some(value.to_vec());
            }
            3 if n == 1 => ds = Some(value[0]),
            _ => {}
        }
        ies = &ies[2 + n..];
    }
    Ok(Some(Bss { bssid, ssid: ssid.ok_or(Error::Missing)?, ds_channel: ds, probe_response: subtype == 5 }))
}
/// ieee80211_frequency_to_channel for 2.4 and 5 GHz.
pub fn frequency_channel(freq: u16) -> u16 {
    match freq {
        2484 => 14,
        2407..=2483 => (freq - 2407) / 5,
        5000..=5924 => (freq - 5000) / 5,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn world_channel_plan_clips_5ghz_and_flags_dfs() {
        let all = world_channels(0, 0);
        assert_eq!(all.len(), 13 + 25);
        let ch = |n: u16| *all.iter().find(|c| c.number() == n).unwrap();
        assert!(!ch(11).passive && ch(11).allow_ibss && ch(12).passive && !ch(12).allow_ibss);
        assert!(ch(36).passive && !ch(36).radar && ch(52).radar && ch(144).radar && !ch(149).radar);
        assert!(ch(36).ht40plus && !ch(40).ht40plus && ch(149).ht40plus && !ch(165).ht40plus && !ch(10).ht40plus);
        assert_eq!((ch(1).mode, ch(36).mode), (MODE_11G, MODE_11A));
        let clipped = world_channels(5170, 5330);
        assert_eq!(clipped.iter().filter(|c| c.freq > 5000).count(), 8);
    }
    #[test]
    fn start_params_follow_ath10k_start_and_chan_info_parses() {
        let mut svc = wmi::ServiceReady { num_rf_chains: 2, services: alloc::vec![0; 32], ..Default::default() };
        let names: Vec<_> = start_params(&svc).iter().map(|p| (p.0, p.2)).collect();
        assert_eq!(
            names,
            [("pmf qos", 1), ("dynamic bw", 1), ("idle ps", 1), ("tx chains", 3), ("rx chains", 3), ("arp ac", 0), ("ani", 1)]
        );
        // WMI_SERVICE_BURST (37): word 37/4, bit 37%4 -> burst off is inserted.
        svc.services[9] = 1 << 1;
        svc.num_rf_chains = 4;
        let p = start_params(&svc);
        assert_eq!((p[2].0, p[2].2, p[4].2), ("burst", 0, 7), "chains capped at WMI_MAX_SPATIAL_STREAM");
        let mut ev = Vec::new();
        tlv(&mut ev, TAG_CHAN_INFO_EVENT, &words(&[0, 2412, 1, (-96i32) as u32, 10, 100, 0, 0, 7, 0, 0, 0, 19]));
        let c = parse_chan_info(&ev).unwrap();
        assert_eq!((c.freq, c.noise_floor, c.rx_clear, c.cycles, c.rx_frames), (2412, -96, 10, 100, 7));
        assert_eq!(parse_chan_info(&ev[..20]), Err(Error::Length));
        assert_eq!(htt_version(&[0, 1, 3, 0]), Some((3, 1)));
        assert_eq!(htt_version(&[1, 1, 3, 0]), None);
    }
    fn frame(subtype: u16, bssid: [u8; 6], ies: &[u8]) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&(subtype << 4).to_le_bytes());
        f.extend_from_slice(&[0; 2]);
        f.extend_from_slice(&[0xff; 6]);
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&[0; 2]);
        f.extend_from_slice(&[0; 12]);
        f.extend_from_slice(ies);
        f
    }
    #[test]
    fn beacons_probe_responses_and_events_parse() {
        let b = frame(8, [1, 2, 3, 4, 5, 6], &[0, 4, b'w', b'u', b'p', b'f', 1, 1, 0x82, 3, 1, 6]);
        let bss = parse_bss(&b).unwrap().unwrap();
        assert_eq!((bss.bssid, bss.ssid.as_slice(), bss.ds_channel, bss.probe_response), ([1, 2, 3, 4, 5, 6], &b"wupf"[..], Some(6), false));
        assert!(parse_bss(&frame(5, [0; 6], &[0, 0])).unwrap().unwrap().ssid.is_empty());
        assert_eq!(parse_bss(&frame(4, [0; 6], &[])).unwrap(), None, "probe request");
        let mut long = alloc::vec![0, 33];
        long.extend_from_slice(&[b'x'; 33]);
        assert_eq!(parse_bss(&frame(8, [0; 6], &long)), Err(Error::Length));
        // A trailing FCS after the last element is ignored.
        let fcs = frame(8, [9; 6], &[0, 1, b'a', 0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(parse_bss(&fcs).unwrap().unwrap().ssid, b"a");
        assert_eq!(parse_bss(&frame(8, [0; 6], &[1, 1, 2])), Err(Error::Missing), "no SSID element");
        // Management rx event: header then the frame, cut to buf_len.
        let mut hdr = words(&[6, 40, 1000, 0, b.len() as u32, 0, 0, 0, 0, 0]);
        let mut body = Vec::new();
        tlv(&mut body, tag::MGMT_RX_HDR, &hdr);
        let mut padded = b.clone();
        padded.extend_from_slice(&[0; 3]);
        tlv(&mut body, tag::ARRAY_BYTE, &padded);
        let rx = parse_mgmt_rx(&body).unwrap();
        assert_eq!((rx.channel, rx.rssi(), rx.frame.len(), rx.dropped()), (6, -55, b.len(), false));
        hdr[20] = 0x01;
        let mut body = Vec::new();
        tlv(&mut body, tag::MGMT_RX_HDR, &hdr);
        tlv(&mut body, tag::ARRAY_BYTE, &b[..10]);
        assert_eq!(parse_mgmt_rx(&body), Err(Error::Length), "buf_len past the frame");
        let mut ev = Vec::new();
        tlv(&mut ev, tag::SCAN_EVENT, &words(&[scan_event::COMPLETED, 0, 0, 0xa001, 0xa000, 0]));
        assert_eq!(parse_scan_event(&ev).unwrap().kind, scan_event::COMPLETED);
        assert_eq!((frequency_channel(2412), frequency_channel(5180), frequency_channel(2484)), (1, 36, 14));
    }
}
