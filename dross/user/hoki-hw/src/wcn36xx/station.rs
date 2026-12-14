// SPDX-License-Identifier: GPL-2.0-only
//! High-level Pronto v3 WCN36xx STA state machine for Fossil Gen 6 (`hoki`).
//!
//! Connects [`super::hal`], [`super::dxe`], `wcn3990::ieee80211`,
//! `wifi_supplicant::Session`, and 802.3 <-> 802.11 LLC/SNAP conversion into a
//! pure, non-blocking poll-driven station (`Wcn36xxStation`).

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use wcn3990::ieee80211;
use wifi_supplicant::{Host, Key, Session};

use super::ChipVariant;
use super::dxe::{DxeDiag, DxeDma, DxeError, DxeIo, RxPacket};
use super::hal::{
    self, ConfigBssParams, ConfigStaParams, EncryptType, FeatureCap, FeatureCapsRsp,
    HAL_ADD_STA_SELF_RSP, HAL_CH_SWITCH_RSP, HAL_CONFIG_BSS_RSP, HAL_CONFIG_STA_RSP,
    HAL_DEL_STA_SELF_RSP, HAL_DELETE_BSS_RSP, HAL_DELETE_STA_RSP, HAL_END_SCAN_RSP,
    HAL_FEATURE_CAPS_EXCHANGE_RSP, HAL_FINISH_SCAN_RSP, HAL_INIT_SCAN_RSP, HAL_JOIN_RSP,
    HAL_RMV_BSSKEY_RSP, HAL_RMV_STAKEY_RSP, HAL_SET_BSSKEY_RSP, HAL_SET_LINK_ST_RSP,
    HAL_SET_STAKEY_RSP, HAL_START_RSP, HAL_START_SCAN_RSP, HAL_STOP_RSP, HAL_UPDATE_CFG_RSP,
    HalError, HalIndication, LinkState, StartRsp, StopType, SysMode,
};

pub const ETHER_HDR_LEN: usize = 14;
pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const ETHERTYPE_ARP: u16 = 0x0806;
pub const ETHERTYPE_IPV6: u16 = 0x86dd;
pub const ETHERTYPE_EAPOL: u16 = 0x888e;

/// Standard 2.4 GHz channels (world/US 1..=11).
pub const CHANNELS_2GHZ: &[u8] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
/// Standard non-DFS 5 GHz channels (UNII-1 + UNII-3).
pub const CHANNELS_5GHZ_NON_DFS: &[u8] = &[36, 40, 44, 48, 149, 153, 157, 161, 165];

const DEFAULT_DWELL_MS: u64 = 110;
const MGMT_RETRY_MS: u64 = 250;
const MGMT_MAX_TRIES: u8 = 4;
const HANDSHAKE_TIMEOUT_MS: u64 = 8_000;
const KEEPALIVE_INTERVAL_MS: u64 = 25_000;
const LISTEN_INTERVAL: u16 = 5;
const SCAN_BSS_LIMIT: usize = 64;

/// Abstract `WLAN_CTRL` SMD packet transport (backed by `crate::smd::SmdChannel`
/// in production, or a mock queue in host unit tests).
pub trait HalTransport {
    fn send_hal(&mut self, msg: &[u8]) -> bool;
    fn recv_hal(&mut self) -> Option<Vec<u8>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2Psk,
    Other,
}

/// One BSS discovered during a scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanResult {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub channel: u8,
    pub rssi_dbm: i32,
    pub security: Security,
    pub beacon: ieee80211::Beacon,
    /// Full RSNXE element (`[244, len, body..]`) if advertised in the beacon/probe response.
    pub rsnxe: Option<Vec<u8>>,
}

impl ScanResult {
    pub fn frequency_mhz(&self) -> u16 {
        channel_to_freq_mhz(self.channel)
    }
}

pub fn channel_to_freq_mhz(ch: u8) -> u16 {
    if ch == 14 {
        2484
    } else if ch <= 13 {
        2407 + 5 * u16::from(ch)
    } else {
        5000 + 5 * u16::from(ch)
    }
}

// ---------------------------------------------------------------------------
// 802.3 Ethernet <-> 802.11 LLC/SNAP conversion
// ---------------------------------------------------------------------------

/// Encapsulate an 802.3 Ethernet II frame (`[DA(6), SA(6), EtherType(2), payload..]`)
/// into an 802.11 infrastructure STA (`ToDS=1`) LLC/SNAP Data frame.
///
/// - Sets the 802.11 `Protected` bit (`0x40` in FC byte 1) when `encrypted` is
///   true; Pronto hardware DPU inserts the CCMP IV and MIC when `tx_bd.dpu_ne == 0`.
/// - When `qos_tid` is `Some(tid)`, emits a 26-byte QoS Data header (`0x88`).
pub fn encap_eth_to_80211(
    eth: &[u8],
    bssid: [u8; 6],
    own_mac: [u8; 6],
    encrypted: bool,
    qos_tid: Option<u8>,
) -> Option<Vec<u8>> {
    if eth.len() < ETHER_HDR_LEN {
        return None;
    }
    let da = &eth[0..6];
    let ethertype = &eth[12..14];
    let payload = &eth[14..];

    let fc0: u8 = if qos_tid.is_some() { 0x88 } else { 0x08 }; // QoS Data vs Data
    let fc1: u8 = 0x01 | if encrypted { 0x40 } else { 0x00 }; // ToDS | Protected?
    let hdr_len = if qos_tid.is_some() { 26 } else { 24 };

    let mut out = Vec::with_capacity(hdr_len + 8 + payload.len());
    out.extend_from_slice(&[fc0, fc1, 0x00, 0x00]); // FC + Duration
    out.extend_from_slice(&bssid); // addr1 = BSSID (RA)
    out.extend_from_slice(&own_mac); // addr2 = SA (TA)
    out.extend_from_slice(da); // addr3 = DA
    out.extend_from_slice(&[0x00, 0x00]); // Seq Ctrl (filled by DPU)
    if let Some(tid) = qos_tid {
        out.extend_from_slice(&[tid & 0x0f, 0x00]); // QoS Control
    }
    // RFC 1042 LLC/SNAP header + big-endian EtherType.
    out.extend_from_slice(&[0xaa, 0xaa, 0x03, 0x00, 0x00, 0x00]);
    out.extend_from_slice(ethertype);
    out.extend_from_slice(payload);
    Some(out)
}

/// Decapsulate a received 802.11 infrastructure (`FromDS=1, ToDS=0`) LLC/SNAP
/// Data frame (QoS or non-QoS, with or without `Protected` bit set — Pronto DPU
/// strips the CCMP IV and MIC before DMA delivery) into an 802.3 Ethernet II
/// frame plus its big-endian `ethertype`.
pub fn decap_80211_to_eth(frame: &[u8]) -> Option<(Vec<u8>, u16)> {
    if frame.len() < 24 {
        return None;
    }
    let fc0 = frame[0];
    let fc1 = frame[1];

    // Must be Type = Data (2 -> bits 3..2 == 0b10 -> 0x08) and non-Null (subtype bit 2 == 0).
    if (fc0 & 0x0c) != 0x08 || (fc0 & 0x40) != 0 {
        return None;
    }
    // Infrastructure STA RX: FromDS=1, ToDS=0 (`fc1 & 0x03 == 0x02`).
    if (fc1 & 0x03) != 0x02 {
        return None;
    }

    let is_qos = (fc0 & 0x80) != 0;
    let has_htc = is_qos && (fc1 & 0x80) != 0;
    let hdr_len = 24 + if is_qos { 2 } else { 0 } + if has_htc { 4 } else { 0 };

    // LLC/SNAP header (8 bytes) immediately follows the 802.11 MAC header
    // (Pronto DPU always strips CCMP IV/MIC even when Protected=1).
    if frame.len() < hdr_len + 8 {
        return None;
    }
    let llc = &frame[hdr_len..hdr_len + 8];
    let rfc1042 = llc[0..6] == [0xaa, 0xaa, 0x03, 0x00, 0x00, 0x00];
    let bridge_tunnel = llc[0..6] == [0xaa, 0xaa, 0x03, 0x00, 0x00, 0xf8];
    if !rfc1042 && !bridge_tunnel {
        return None;
    }

    let ethertype = u16::from_be_bytes([llc[6], llc[7]]);
    let payload = &frame[hdr_len + 8..];

    let mut eth = Vec::with_capacity(ETHER_HDR_LEN + payload.len());
    eth.extend_from_slice(&frame[4..10]); // DA = addr1
    eth.extend_from_slice(&frame[16..22]); // SA = addr3
    eth.extend_from_slice(&llc[6..8]); // EtherType (BE)
    eth.extend_from_slice(payload);
    Some((eth, ethertype))
}

/// Build an 802.11 Probe Request management frame for active channel scanning.
pub fn build_probe_request(own_mac: [u8; 6], ssid: &[u8], is_5ghz: bool) -> Vec<u8> {
    let mut f = Vec::with_capacity(64);
    f.extend_from_slice(&[0x40, 0x00, 0x00, 0x00]); // Probe Request FC + Duration
    f.extend_from_slice(&[0xff; 6]); // DA = broadcast
    f.extend_from_slice(&own_mac); // SA = us
    f.extend_from_slice(&[0xff; 6]); // BSSID = wildcard
    f.extend_from_slice(&[0x00, 0x00]); // Seq Ctrl
    // SSID IE (ID 0)
    let slen = ssid.len().min(32);
    f.push(0);
    f.push(slen as u8);
    f.extend_from_slice(&ssid[..slen]);
    // Supported Rates IE (ID 1)
    if is_5ghz {
        f.extend_from_slice(&[1, 8, 0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
    } else {
        f.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
        // Extended Supported Rates IE (ID 50)
        f.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);
    }
    f
}

// ---------------------------------------------------------------------------
// Station Errors, States, and Events
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StationError {
    InvalidState,
    UnsupportedSecurity,
    InvalidPassphrase,
    SupplicantInit,
    Dxe(DxeError),
    Hal(HalError),
}

impl From<DxeError> for StationError {
    fn from(e: DxeError) -> Self {
        Self::Dxe(e)
    }
}

impl From<HalError> for StationError {
    fn from(e: HalError) -> Self {
        Self::Hal(e)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StationState {
    Uninitialized,
    Starting,
    Ready,
    Scanning,
    Joining,
    Authenticating,
    Associating,
    PostAssoc,
    Handshake,
    Connected,
    Disconnecting,
    Stopping,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StationEvent {
    Ready {
        api_version: [u8; 4],
        dot11ac: bool,
    },
    ScanComplete,
    Connected {
        bssid: [u8; 6],
        channel: u8,
        aid: u16,
    },
    Disconnected {
        reason: &'static str,
    },
    RxEthernet(Vec<u8>),
    Stopped,
    Error(&'static str),
}

// ---------------------------------------------------------------------------
// Internal HAL command queue and active join context
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum HalCmd {
    Start,
    FeatureCaps,
    UpdateCfg(Vec<(u16, u32)>),
    AddStaSelf,
    InitScan,
    StartScan(u8),
    EndScan(u8),
    FinishScan(u8),
    SwitchChannel(u8, [u8; 6]),
    SetLinkState([u8; 6], LinkState),
    Join([u8; 6], u8),
    ConfigBssPre,
    ConfigBssPost,
    ConfigStaPost,
    ConfigBssRekey,
    ConfigStaRekey,
    SetStaKey {
        key_idx: u8,
        key: [u8; 16],
        rsc: [u8; 6],
        rsc_len: u8,
    },
    SetBssKey {
        key_idx: u8,
        key: [u8; 16],
        rsc: [u8; 6],
        rsc_len: u8,
    },
    RmvStaKey {
        sta_idx: u8,
        enc_type: EncryptType,
        key_idx: u8,
    },
    RmvBssKey {
        bss_idx: u8,
        enc_type: EncryptType,
        key_idx: u8,
    },
    DeleteSta(u8),
    DeleteBss(u8),
    DelStaSelf,
    Stop,
}

impl HalCmd {
    fn expected_rsp(&self) -> u16 {
        match self {
            Self::Start => HAL_START_RSP,
            Self::FeatureCaps => HAL_FEATURE_CAPS_EXCHANGE_RSP,
            Self::UpdateCfg(_) => HAL_UPDATE_CFG_RSP,
            Self::AddStaSelf => HAL_ADD_STA_SELF_RSP,
            Self::InitScan => HAL_INIT_SCAN_RSP,
            Self::StartScan(_) => HAL_START_SCAN_RSP,
            Self::EndScan(_) => HAL_END_SCAN_RSP,
            Self::FinishScan(_) => HAL_FINISH_SCAN_RSP,
            Self::SwitchChannel(_, _) => HAL_CH_SWITCH_RSP,
            Self::SetLinkState(_, _) => HAL_SET_LINK_ST_RSP,
            Self::Join(_, _) => HAL_JOIN_RSP,
            Self::ConfigBssPre | Self::ConfigBssPost | Self::ConfigBssRekey => HAL_CONFIG_BSS_RSP,
            Self::ConfigStaPost | Self::ConfigStaRekey => HAL_CONFIG_STA_RSP,
            Self::SetStaKey { .. } => HAL_SET_STAKEY_RSP,
            Self::SetBssKey { .. } => HAL_SET_BSSKEY_RSP,
            Self::RmvStaKey { .. } => HAL_RMV_STAKEY_RSP,
            Self::RmvBssKey { .. } => HAL_RMV_BSSKEY_RSP,
            Self::DeleteSta(_) => HAL_DELETE_STA_RSP,
            Self::DeleteBss(_) => HAL_DELETE_BSS_RSP,
            Self::DelStaSelf => HAL_DEL_STA_SELF_RSP,
            Self::Stop => HAL_STOP_RSP,
        }
    }
}

struct ScanJob {
    channels: Vec<u8>,
    idx: usize,
    active: bool,
    ssid: Vec<u8>,
    dwell_ms: u64,
    dwell_until_ms: Option<u64>,
    current_ch: u8,
}

struct JoinCtx {
    target: ScanResult,
    aid: u16,
    bss_index: u8,
    bss_sta_index: u8,
    bss_dpu_desc_index: u8,
    ucast_dpu_signature: u8,
    bcast_dpu_signature: u8,
    mgmt_dpu_signature: u8,
    sta_index: u8,
    sta_dpu_index: u8,
    uc_ucast_sig: u8,
    encrypt_type: EncryptType,
    is_data_encrypted: bool,
    stakey_installed: bool,
    bsskey_idx: Option<u8>,
    session: Option<Session>,
    keys_pending: u32,
    mgmt_tries: u8,
    deadline_ms: u64,
    last_tx_ms: u64,
    disconnect_reason: Option<&'static str>,
}

enum SupplicantAction {
    SendEapol(Vec<u8>),
    InstallPairwise {
        key: [u8; 16],
        rsc: [u8; 6],
        rsc_len: u8,
    },
    InstallGroup {
        key_idx: u8,
        key: [u8; 16],
        rsc: [u8; 6],
        rsc_len: u8,
    },
}

struct SupplicantHost<'a>(&'a mut Vec<SupplicantAction>);

impl Host for SupplicantHost<'_> {
    fn send(&mut self, payload: &[u8]) -> bool {
        self.0.push(SupplicantAction::SendEapol(payload.to_vec()));
        true
    }

    fn install_key(&mut self, which: Key, key: &[u8; 16], sequence: &[u8]) -> bool {
        let mut rsc = [0u8; 6];
        let rlen = sequence.len().min(6);
        rsc[..rlen].copy_from_slice(&sequence[..rlen]);
        match which {
            // Pronto installs the pairwise key once (TX+RX) after message 4.
            Key::PairwiseNext => {}
            Key::Pairwise => self.0.push(SupplicantAction::InstallPairwise {
                key: *key,
                rsc,
                rsc_len: rlen as u8,
            }),
            Key::Group(key_idx) => self.0.push(SupplicantAction::InstallGroup {
                key_idx,
                key: *key,
                rsc,
                rsc_len: rlen as u8,
            }),
        }
        true
    }
}

/// Complete Pronto v3 WCN36xx station controller.
pub struct Wcn36xxStation {
    chip: ChipVariant,
    own_mac: [u8; 6],
    dxe: DxeDma,
    state: StationState,
    fw_info: Option<StartRsp>,
    fw_caps: FeatureCapsRsp,
    self_sta_index: u8,
    self_dpu_desc_index: u8,
    self_dpu_signature: u8,
    hal_queue: VecDeque<HalCmd>,
    hal_inflight: Option<HalCmd>,
    scan: Option<ScanJob>,
    scan_results: Vec<ScanResult>,
    join: Option<JoinCtx>,
    stop_after_disconnect: bool,
    reset_after_disconnect: bool,
    restart_after_stop: bool,
    last_eapol_debug: (u8, usize, u16, Option<u16>),
    last_deauth_reason: Option<u16>,
    tx_eapol_ok: u32,
    tx_eapol_err: u32,
    tx_data_err: u32,
    keepalives_sent: u32,
    last_now_ms: u64,
    last_tx_err: Option<DxeError>,
    last_hal_err: Option<(u16, HalError)>,
}

impl Wcn36xxStation {
    pub fn new(chip: ChipVariant, own_mac: [u8; 6], dxe: DxeDma) -> Self {
        Self {
            chip,
            own_mac,
            dxe,
            state: StationState::Uninitialized,
            fw_info: None,
            fw_caps: FeatureCapsRsp::default(),
            self_sta_index: hal::HAL_STA_INVALID_IDX,
            self_dpu_desc_index: 0,
            self_dpu_signature: 0,
            hal_queue: VecDeque::new(),
            hal_inflight: None,
            scan: None,
            scan_results: Vec::new(),
            join: None,
            stop_after_disconnect: false,
            reset_after_disconnect: false,
            restart_after_stop: false,
            last_eapol_debug: (0, 0, 0, None),
            last_deauth_reason: None,
            tx_eapol_ok: 0,
            tx_eapol_err: 0,
            tx_data_err: 0,
            keepalives_sent: 0,
            last_now_ms: 0,
            last_tx_err: None,
            last_hal_err: None,
        }
    }

    pub fn last_eapol_debug(&self) -> (u8, usize, u16, Option<u16>) {
        self.last_eapol_debug
    }

    pub fn last_deauth_reason(&self) -> Option<u16> {
        self.last_deauth_reason
    }

    pub fn tx_stats(&self) -> (u32, u32, u32, Option<DxeError>) {
        (self.tx_eapol_ok, self.tx_eapol_err, self.tx_data_err, self.last_tx_err)
    }

    pub fn keepalives_sent(&self) -> u32 {
        self.keepalives_sent
    }

    pub fn last_hal_err(&self) -> Option<(u16, HalError)> {
        self.last_hal_err
    }

    pub fn indices_debug(&self) -> (u8, u8, u8, u8) {
        match self.join.as_ref() {
            Some(j) => (self.self_sta_index, j.bss_index, j.bss_sta_index, j.sta_index),
            None => (self.self_sta_index, 0xff, 0xff, 0xff),
        }
    }

    pub fn dxe_diag<I: DxeIo>(&self, io: &mut I) -> DxeDiag {
        self.dxe.diag(io)
    }

    pub fn state(&self) -> StationState {
        self.state
    }

    pub fn chip(&self) -> ChipVariant {
        self.chip
    }

    pub fn own_mac(&self) -> [u8; 6] {
        self.own_mac
    }

    pub fn fw_info(&self) -> Option<&StartRsp> {
        self.fw_info.as_ref()
    }

    pub fn fw_caps(&self) -> FeatureCapsRsp {
        self.fw_caps
    }

    pub fn scan_results(&self) -> &[ScanResult] {
        &self.scan_results
    }

    pub fn dxe(&self) -> &DxeDma {
        &self.dxe
    }

    pub fn dxe_mut(&mut self) -> &mut DxeDma {
        &mut self.dxe
    }

    /// Begin Pronto HAL startup (`START` -> `FEATURE_CAPS` -> optional `UPDATE_CFG` -> `ADD_STA_SELF`),
    /// then initialize the 4 DXE rings once `ADD_STA_SELF` completes.
    pub fn start(&mut self, extra_init_cfgs: &[(u16, u32)]) -> Result<(), StationError> {
        if !matches!(
            self.state,
            StationState::Uninitialized | StationState::Stopped
        ) {
            return Err(StationError::InvalidState);
        }
        self.hal_queue.clear();
        self.hal_inflight = None;
        self.stop_after_disconnect = false;
        self.reset_after_disconnect = false;
        self.restart_after_stop = false;
        self.state = StationState::Starting;
        self.hal_queue.push_back(HalCmd::Start);
        self.hal_queue.push_back(HalCmd::FeatureCaps);
        if !extra_init_cfgs.is_empty() {
            self.hal_queue
                .push_back(HalCmd::UpdateCfg(extra_init_cfgs.to_vec()));
        }
        self.hal_queue.push_back(HalCmd::AddStaSelf);
        Ok(())
    }

    /// Begin a 2.4 GHz and/or 5 GHz active or passive scan across `channels`.
    pub fn start_scan(
        &mut self,
        channels: &[u8],
        active: bool,
        ssid: Option<&[u8]>,
        dwell_ms: Option<u64>,
    ) -> Result<(), StationError> {
        if self.state != StationState::Ready || channels.is_empty() {
            return Err(StationError::InvalidState);
        }
        self.scan_results.clear();
        self.scan = Some(ScanJob {
            channels: channels.to_vec(),
            idx: 0,
            active,
            ssid: ssid.unwrap_or(&[]).to_vec(),
            dwell_ms: dwell_ms.unwrap_or(DEFAULT_DWELL_MS),
            dwell_until_ms: None,
            current_ch: channels[0],
        });
        self.state = StationState::Scanning;
        self.hal_queue.push_back(HalCmd::InitScan);
        Ok(())
    }

    /// Join an Open or WPA2-PSK BSS from `scan_results()`.
    pub fn connect(
        &mut self,
        target: &ScanResult,
        passphrase: Option<&[u8]>,
        now_ms: u64,
    ) -> Result<(), StationError> {
        if self.state != StationState::Ready {
            return Err(StationError::InvalidState);
        }
        let session = match (target.security, passphrase) {
            (Security::Open, None) => None,
            (Security::Wpa2Psk, Some(pass)) => {
                let pmk = wifi_supplicant::derive_pmk(pass, &target.ssid)
                    .ok_or(StationError::InvalidPassphrase)?;
                let rsn_body = target
                    .beacon
                    .elements
                    .rsn
                    .as_ref()
                    .ok_or(StationError::UnsupportedSecurity)?;
                let mut ap_rsn = Vec::with_capacity(2 + rsn_body.len());
                ap_rsn.push(48);
                ap_rsn.push(rsn_body.len() as u8);
                ap_rsn.extend_from_slice(rsn_body);
                let s = Session::new(
                    self.own_mac,
                    target.bssid,
                    &target.ssid,
                    &pmk,
                    &ap_rsn,
                    target.rsnxe.as_deref().unwrap_or(&[]),
                    &ieee80211::RSN_PSK_CCMP,
                )
                .map_err(|_| StationError::SupplicantInit)?;
                Some(s)
            }
            _ => return Err(StationError::UnsupportedSecurity),
        };

        self.last_eapol_debug = (0, 0, 0, None);
        self.last_deauth_reason = None;
        self.last_hal_err = None;
        self.join = Some(JoinCtx {
            target: target.clone(),
            aid: 0,
            bss_index: hal::HAL_BSS_INVALID_IDX,
            bss_sta_index: hal::HAL_STA_INVALID_IDX,
            bss_dpu_desc_index: 0,
            ucast_dpu_signature: 0,
            bcast_dpu_signature: 0,
            mgmt_dpu_signature: 0,
            sta_index: hal::HAL_STA_INVALID_IDX,
            sta_dpu_index: 0,
            uc_ucast_sig: 0,
            encrypt_type: EncryptType::None,
            is_data_encrypted: false,
            stakey_installed: false,
            bsskey_idx: None,
            session,
            keys_pending: 0,
            mgmt_tries: 0,
            deadline_ms: now_ms,
            last_tx_ms: now_ms,
            disconnect_reason: None,
        });

        self.state = StationState::Joining;
        self.hal_queue
            .push_back(HalCmd::SwitchChannel(target.channel, target.bssid));
        self.hal_queue
            .push_back(HalCmd::SetLinkState(target.bssid, LinkState::PreAssoc));
        self.hal_queue
            .push_back(HalCmd::Join(target.bssid, target.channel));
        self.hal_queue.push_back(HalCmd::ConfigBssPre);
        Ok(())
    }

    /// Gracefully disconnect from the current BSS (`deauth`, `DELETE_STA`,
    /// `DELETE_BSS`, `SET_LINK_ST(IDLE)`).
    pub fn disconnect<I: DxeIo>(&mut self, io: &mut I, reason: &'static str) {
        if matches!(
            self.state,
            StationState::Uninitialized
                | StationState::Starting
                | StationState::Ready
                | StationState::Disconnecting
                | StationState::Stopping
                | StationState::Stopped
        ) {
            return;
        }
        if self.state == StationState::Scanning {
            if let Some(sc) = self.scan.take() {
                self.hal_queue.push_back(HalCmd::EndScan(sc.current_ch));
                self.hal_queue.push_back(HalCmd::FinishScan(1));
            }
            self.state = StationState::Ready;
            return;
        }

        if let Some(j) = self.join.as_mut() {
            j.disconnect_reason = Some(reason);
            // Send 802.11 Deauthentication if we reached auth/assoc/connected and AP didn't already deauth us.
            if reason != "deauthenticated by AP"
                && j.bss_index != hal::HAL_BSS_INVALID_IDX
                && self.dxe.is_running()
            {
                let frame = ieee80211::deauth(
                    j.target.bssid,
                    self.own_mac,
                    ieee80211::REASON_DEAUTH_LEAVING,
                );
                let _ = self.dxe.tx_frame_mgmt(
                    io,
                    &frame,
                    self.self_sta_index,
                    self.self_dpu_desc_index,
                    j.target.channel > 14,
                    false,
                );
            }
            // Drop supplicant session immediately so key material is wiped.
            j.session = None;
            let bssid = j.target.bssid;
            let bss_idx = j.bss_index;
            let bss_sta_idx = j.bss_sta_index;
            let enc_type = j.encrypt_type;
            let stakey = j.stakey_installed;
            let bsskey = j.bsskey_idx;
            self.hal_queue.clear();
            // Pronto v3 STA teardown order:
            // 1. Remove installed DPU pairwise & group keys (`DISABLE_KEY`)
            // 2. `SET_LINK_ST(bssid, IDLE)`
            // 3. `DELETE_STA(bss_sta_index)` (the AP STA created by `CONFIG_BSS`; NEVER `self_sta_index`!)
            // 4. `DELETE_BSS(bss_index)`
            // 5. `SET_LINK_ST([0; 6], IDLE)`
            if stakey && bss_sta_idx != hal::HAL_STA_INVALID_IDX {
                self.hal_queue.push_back(HalCmd::RmvStaKey {
                    sta_idx: bss_sta_idx,
                    enc_type,
                    key_idx: 0,
                });
            }
            if let Some(key_idx) = bsskey
                && bss_idx != hal::HAL_BSS_INVALID_IDX
            {
                self.hal_queue.push_back(HalCmd::RmvBssKey {
                    bss_idx,
                    enc_type,
                    key_idx,
                });
            }
            self.hal_queue
                .push_back(HalCmd::SetLinkState(bssid, LinkState::Idle));
            if bss_sta_idx != hal::HAL_STA_INVALID_IDX && bss_sta_idx != self.self_sta_index {
                self.hal_queue.push_back(HalCmd::DeleteSta(bss_sta_idx));
            }
            if bss_idx != hal::HAL_BSS_INVALID_IDX {
                self.hal_queue.push_back(HalCmd::DeleteBss(bss_idx));
            }
            self.hal_queue
                .push_back(HalCmd::SetLinkState([0u8; 6], LinkState::Idle));
            self.state = StationState::Disconnecting;
        }
    }

    /// Gracefully tear down any active link, delete self STA, send `HAL_STOP`,
    /// and quiesce DXE channels/IRQs once HAL teardown finishes.
    pub fn stop<I: DxeIo>(&mut self, io: &mut I) {
        self.restart_after_stop = false;
        self.reset_after_disconnect = false;
        if matches!(self.state, StationState::Stopped | StationState::Stopping) {
            return;
        }
        if self.join.is_some() {
            self.stop_after_disconnect = true;
            self.disconnect(io, "stopping");
            return;
        }
        self.enqueue_stop_sequence();
    }

    /// Emergency immediate DXE quiesce (e.g. if firmware stopped responding
    /// during service restart).
    pub fn force_stop<I: DxeIo>(&mut self, io: &mut I) {
        self.join = None;
        self.scan = None;
        self.stop_after_disconnect = false;
        self.reset_after_disconnect = false;
        self.restart_after_stop = false;
        self.hal_queue.clear();
        self.hal_inflight = None;
        self.dxe.stop(io);
        self.state = StationState::Stopped;
    }

    fn enqueue_stop_sequence(&mut self) {
        self.scan = None;
        self.hal_queue.clear();
        if self.self_sta_index != hal::HAL_STA_INVALID_IDX {
            self.hal_queue.push_back(HalCmd::DelStaSelf);
        }
        self.hal_queue.push_back(HalCmd::Stop);
        self.state = StationState::Stopping;
    }

    /// Transmit an 802.3 Ethernet frame (ARP, IPv4, IPv6, etc.) when connected.
    pub fn tx_ethernet<I: DxeIo>(&mut self, io: &mut I, eth: &[u8]) -> Result<(), StationError> {
        if self.state != StationState::Connected {
            return Err(StationError::InvalidState);
        }
        let Some(j) = self.join.as_ref() else {
            return Err(StationError::InvalidState);
        };
        let frame = encap_eth_to_80211(eth, j.target.bssid, self.own_mac, j.is_data_encrypted, None)
            .ok_or(StationError::Dxe(DxeError::InvalidFrameLen))?;
        // TX BD uses `j.bss_dpu_desc_index` from `CONFIG_BSS_RSP`, so `dpu_sign` MUST
        // come from `CONFIG_BSS_RSP.ucast_dpu_signature` (not `CONFIG_STA_RSP.uc_ucast_sig`,
        // which belongs to `CONFIG_STA_RSP.dpu_index`; mismatching them makes Pronto DPU
        // silently drop every TX_LOW frame).
        let dpu_sign = j.ucast_dpu_signature;
        if let Err(e) = self.dxe.tx_frame_data(
            io,
            &frame,
            j.bss_sta_index,
            j.bss_dpu_desc_index,
            dpu_sign,
            j.is_data_encrypted,
        ) {
            self.tx_data_err = self.tx_data_err.saturating_add(1);
            self.last_tx_err = Some(e);
            return Err(StationError::Dxe(e));
        }
        if let Some(jm) = self.join.as_mut() {
            jm.last_tx_ms = self.last_now_ms;
        }
        Ok(())
    }

    /// Drive HAL commands/responses, DXE TX reclaim & RX processing, scan dwell
    /// timers, auth/assoc retries, and WPA2 4-way handshake timers.
    pub fn poll<I: DxeIo, H: HalTransport>(
        &mut self,
        io: &mut I,
        hal_tx: &mut H,
        now_ms: u64,
    ) -> Vec<StationEvent> {
        self.last_now_ms = now_ms;
        let mut events = Vec::new();

        // 1. Drain incoming HAL messages from WLAN_CTRL.
        while let Some(pkt) = hal_tx.recv_hal() {
            self.handle_hal_rx(io, &pkt, now_ms, &mut events);
        }

        // 2. Drive scan dwell timer.
        if self.state == StationState::Scanning {
            if let Some(sc) = self.scan.as_mut()
                && let Some(until) = sc.dwell_until_ms
                && now_ms >= until
            {
                sc.dwell_until_ms = None;
                let ch = sc.current_ch;
                self.hal_queue.push_back(HalCmd::EndScan(ch));
            }
        }

        // 3. Reap TX completions and poll DXE RX frames.
        if self.dxe.is_running() {
            let _ = self.dxe.reap_tx(io);
            let rx_pkts = self.dxe.poll_rx(io);
            for pkt in rx_pkts {
                self.handle_rx_packet(io, pkt, now_ms, &mut events);
            }
        }

        // 4. Drive Auth/Assoc retry timers and Supplicant timers.
        self.poll_join_timers(io, now_ms, &mut events);

        // 5. Kick next queued HAL command if channel is idle.
        self.pump_hal_tx(hal_tx);

        events
    }

    fn pump_hal_tx<H: HalTransport>(&mut self, hal_tx: &mut H) {
        if self.hal_inflight.is_some() {
            return;
        }
        let Some(cmd) = self.hal_queue.pop_front() else {
            return;
        };
        let bytes = self.encode_hal_cmd(&cmd);
        if hal_tx.send_hal(&bytes) {
            self.hal_inflight = Some(cmd);
        } else {
            // Re-queue at front if SMD TX FIFO was temporarily full.
            self.hal_queue.push_front(cmd);
        }
    }

    fn build_sta_params(&self, j: &JoinCtx, post_assoc: bool) -> ConfigStaParams {
        let is_5ghz = j.target.channel > 14;
        let short_preamble = (j.target.beacon.capability & ieee80211::CAP_SHORT_PREAMBLE) != 0;
        ConfigStaParams::for_station(
            j.target.bssid,
            self.own_mac,
            if post_assoc { j.aid } else { 0 },
            self.self_sta_index,
            j.bss_index,
            j.encrypt_type,
            is_5ghz,
            short_preamble,
        )
    }

    fn build_bss_params(&self, j: &JoinCtx, update: bool) -> ConfigBssParams {
        let sta = self.build_sta_params(j, update);
        let short_slot = (j.target.beacon.capability & ieee80211::CAP_SHORT_SLOT_TIME) != 0;
        let mut bss = ConfigBssParams::for_station(
            j.target.bssid,
            self.own_mac,
            &j.target.ssid,
            j.target.channel,
            j.target.beacon.beacon_interval,
            short_slot,
            update,
            sta,
        );
        if let Some(rates) = j.target.beacon.elements.rates.as_ref() {
            bss.rates = rates[..rates.len().min(12)].to_vec();
        }
        bss
    }

    fn encode_hal_cmd(&self, cmd: &HalCmd) -> Vec<u8> {
        match cmd {
            HalCmd::Start => hal::encode_start_req(self.chip, &[]),
            HalCmd::FeatureCaps => hal::encode_feature_caps_req(self.chip),
            HalCmd::UpdateCfg(cfgs) => hal::encode_update_cfg_req(cfgs),
            HalCmd::AddStaSelf => hal::encode_add_sta_self_req(self.own_mac),
            HalCmd::InitScan => {
                let active_bss = self
                    .join
                    .as_ref()
                    .map(|j| j.bss_index)
                    .filter(|&b| b != hal::HAL_BSS_INVALID_IDX);
                hal::encode_init_scan_req(SysMode::Scan, active_bss)
            }
            HalCmd::StartScan(ch) => hal::encode_start_scan_req(*ch),
            HalCmd::EndScan(ch) => hal::encode_end_scan_req(*ch),
            HalCmd::FinishScan(oper_ch) => hal::encode_finish_scan_req(SysMode::Scan, *oper_ch, None),
            HalCmd::SwitchChannel(ch, bssid) => {
                hal::encode_switch_channel_req(*ch, self.own_mac, *bssid)
            }
            HalCmd::SetLinkState(bssid, st) => hal::encode_set_link_st_req(*bssid, self.own_mac, *st),
            HalCmd::Join(bssid, ch) => hal::encode_join_req(*bssid, self.own_mac, *ch),
            HalCmd::ConfigBssPre => {
                let j = self.join.as_ref().expect("join ctx for ConfigBssPre");
                let bss = self.build_bss_params(j, false);
                hal::encode_config_bss_req(self.chip, &bss)
            }
            HalCmd::ConfigBssPost | HalCmd::ConfigBssRekey => {
                let j = self.join.as_ref().expect("join ctx for ConfigBssPost");
                let bss = self.build_bss_params(j, true);
                hal::encode_config_bss_req(self.chip, &bss)
            }
            HalCmd::ConfigStaPost | HalCmd::ConfigStaRekey => {
                let j = self.join.as_ref().expect("join ctx for ConfigStaPost");
                let sta = self.build_sta_params(j, true);
                hal::encode_config_sta_req(self.chip, &sta)
            }
            HalCmd::SetStaKey {
                key_idx,
                key,
                rsc,
                rsc_len,
            } => {
                let j = self.join.as_ref().expect("join ctx for SetStaKey");
                hal::encode_set_stakey_req(
                    j.bss_sta_index,
                    j.encrypt_type,
                    *key_idx,
                    key,
                    &rsc[..*rsc_len as usize],
                )
            }
            HalCmd::SetBssKey {
                key_idx,
                key,
                rsc,
                rsc_len,
            } => {
                let j = self.join.as_ref().expect("join ctx for SetBssKey");
                hal::encode_set_bsskey_req(
                    j.bss_index,
                    j.encrypt_type,
                    *key_idx,
                    key,
                    &rsc[..*rsc_len as usize],
                )
            }
            HalCmd::RmvStaKey {
                sta_idx,
                enc_type,
                key_idx,
            } => hal::encode_rmv_stakey_req(*sta_idx, *enc_type, *key_idx, true),
            HalCmd::RmvBssKey {
                bss_idx,
                enc_type,
                key_idx,
            } => hal::encode_rmv_bsskey_req(*bss_idx, *enc_type, *key_idx),
            HalCmd::DeleteSta(idx) => hal::encode_delete_sta_req(*idx),
            HalCmd::DeleteBss(idx) => hal::encode_delete_bss_req(*idx),
            HalCmd::DelStaSelf => hal::encode_del_sta_self_req(self.own_mac),
            HalCmd::Stop => hal::encode_stop_req(StopType::RfKill),
        }
    }

    fn handle_hal_rx<I: DxeIo>(
        &mut self,
        io: &mut I,
        pkt: &[u8],
        now_ms: u64,
        events: &mut Vec<StationEvent>,
    ) {
        let Ok(hdr) = hal::parse_header(pkt) else {
            return;
        };

        // Unsolicited firmware indications.
        if hal::is_indication(hdr.msg_type) {
            if let Ok(ind) = hal::parse_indication(pkt) {
                match ind {
                    HalIndication::MissedBeacon { .. }
                    | HalIndication::DeleteStaContext { .. } => {
                        if self.state == StationState::Connected {
                            self.disconnect(io, "firmware connection loss");
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        let Some(cmd) = self.hal_inflight.take() else {
            return;
        };
        let expected = cmd.expected_rsp();
        if hdr.msg_type != expected {
            // Put back if an out-of-order response arrived; ignore unexpected message.
            self.hal_inflight = Some(cmd);
            return;
        }

        // While disconnecting, consume any stale pre-disconnect in-flight response without
        // mutating connection state, and run teardown commands to completion cleanly.
        if self.state == StationState::Disconnecting {
            match cmd {
                HalCmd::RmvStaKey { .. } => {
                    if let Err(e) = hal::parse_status_rsp(pkt, HAL_RMV_STAKEY_RSP) {
                        self.last_hal_err = Some((HAL_RMV_STAKEY_RSP, e));
                    }
                }
                HalCmd::RmvBssKey { .. } => {
                    if let Err(e) = hal::parse_status_rsp(pkt, HAL_RMV_BSSKEY_RSP) {
                        self.last_hal_err = Some((HAL_RMV_BSSKEY_RSP, e));
                    }
                }
                HalCmd::DeleteSta(_) => {
                    if let Err(e) = hal::parse_delete_sta_rsp(pkt) {
                        self.last_hal_err = Some((HAL_DELETE_STA_RSP, e));
                    }
                }
                HalCmd::DeleteBss(_) => {
                    if let Err(e) = hal::parse_delete_bss_rsp(pkt) {
                        self.last_hal_err = Some((HAL_DELETE_BSS_RSP, e));
                        // Pronto v3 1.5.1.2 can reject DELETE_BSS with status 16, leaking 2 DPU
                        // descriptors per disconnect until CONFIG_BSS fails. Perform a clean
                        // in-place HAL+DXE soft-reset (`DEL_STA_SELF` -> `STOP` -> `START` ->
                        // `FEATURE_CAPS` -> `ADD_STA_SELF`) to reclaim all firmware slots.
                        self.reset_after_disconnect = true;
                    }
                }
                HalCmd::SetLinkState(_, _) => {
                    if let Err(e) = hal::parse_status_rsp(pkt, HAL_SET_LINK_ST_RSP) {
                        self.last_hal_err = Some((HAL_SET_LINK_ST_RSP, e));
                    }
                }
                HalCmd::ConfigBssPre => {
                    // If CONFIG_BSS_PRE was in-flight when disconnect() was called and succeeded,
                    // schedule DELETE_BSS so firmware doesn't leak that BSS slot!
                    if let Ok(rsp) = hal::parse_config_bss_rsp(pkt) {
                        self.hal_queue.push_front(HalCmd::DeleteBss(rsp.bss_index));
                    }
                }
                _ => {}
            }
            self.finish_disconnect_if_done(events);
            return;
        }

        match cmd {
            HalCmd::Start => match hal::parse_start_rsp(pkt) {
                Ok(rsp) => self.fw_info = Some(rsp),
                Err(_) => {
                    self.restart_after_stop = false;
                    self.state = StationState::Uninitialized;
                    self.hal_queue.clear();
                    events.push(StationEvent::Error("HAL_START_RSP failed"));
                }
            },
            HalCmd::FeatureCaps => match hal::parse_feature_caps_rsp(pkt) {
                Ok(caps) => {
                    self.fw_caps = caps;
                    // Auto-select V1 (WCN3680) vs V1-NOVHT (WCN3660) from FW DOT11AC cap.
                    self.chip = if caps.has_cap(FeatureCap::Dot11ac) {
                        ChipVariant::Wcn3680
                    } else {
                        ChipVariant::Wcn3660
                    };
                    // Match Linux `wcn36xx/main.c`: initialize DXE rings after FEATURE_CAPS, before ADD_STA_SELF.
                    if !self.dxe.is_running() {
                        self.dxe.init(io);
                    }
                }
                Err(_) => {
                    self.restart_after_stop = false;
                    self.state = StationState::Uninitialized;
                    self.hal_queue.clear();
                    events.push(StationEvent::Error("FEATURE_CAPS_RSP failed"));
                }
            },
            HalCmd::UpdateCfg(_) => {
                let _ = hal::parse_status_rsp(pkt, HAL_UPDATE_CFG_RSP);
            }
            HalCmd::AddStaSelf => match hal::parse_add_sta_self_rsp(pkt) {
                Ok(rsp) => {
                    self.self_sta_index = rsp.self_sta_index;
                    self.self_dpu_desc_index = rsp.dpu_index;
                    self.self_dpu_signature = rsp.dpu_signature;
                    if !self.dxe.is_running() {
                        self.dxe.init(io);
                    }
                    self.state = StationState::Ready;
                    if self.restart_after_stop {
                        self.restart_after_stop = false;
                    } else {
                        let ver = self.fw_info.as_ref().map_or([0; 4], |f| f.api_version);
                        events.push(StationEvent::Ready {
                            api_version: ver,
                            dot11ac: self.fw_caps.has_cap(FeatureCap::Dot11ac),
                        });
                    }
                }
                Err(_) => {
                    self.restart_after_stop = false;
                    self.state = StationState::Uninitialized;
                    self.hal_queue.clear();
                    events.push(StationEvent::Error("ADD_STA_SELF_RSP failed"));
                }
            },
            HalCmd::InitScan => {
                if hal::parse_status_rsp(pkt, HAL_INIT_SCAN_RSP).is_ok() {
                    if let Some(sc) = self.scan.as_ref() {
                        self.hal_queue.push_back(HalCmd::StartScan(sc.channels[0]));
                    }
                } else {
                    self.scan = None;
                    self.state = StationState::Ready;
                    events.push(StationEvent::Error("INIT_SCAN_RSP failed"));
                }
            }
            HalCmd::StartScan(ch) => {
                if hal::parse_start_scan_rsp(pkt).is_ok() {
                    if let Some(sc) = self.scan.as_mut() {
                        sc.current_ch = ch;
                        sc.dwell_until_ms = Some(now_ms.saturating_add(sc.dwell_ms));
                        if sc.active {
                            let probe = build_probe_request(self.own_mac, &sc.ssid, ch > 14);
                            let _ = self.dxe.tx_frame_mgmt(
                                io,
                                &probe,
                                self.self_sta_index,
                                self.self_dpu_desc_index,
                                ch > 14,
                                false,
                            );
                        }
                    }
                } else {
                    self.hal_queue.push_back(HalCmd::FinishScan(1));
                }
            }
            HalCmd::EndScan(_) => {
                let _ = hal::parse_status_rsp(pkt, HAL_END_SCAN_RSP);
                if let Some(sc) = self.scan.as_mut() {
                    sc.idx += 1;
                    if sc.idx < sc.channels.len() {
                        let next_ch = sc.channels[sc.idx];
                        self.hal_queue.push_back(HalCmd::StartScan(next_ch));
                    } else {
                        let oper = sc.channels[0];
                        self.hal_queue.push_back(HalCmd::FinishScan(oper));
                    }
                }
            }
            HalCmd::FinishScan(_) => {
                let _ = hal::parse_status_rsp(pkt, HAL_FINISH_SCAN_RSP);
                self.scan = None;
                self.scan_results.sort_by(|a, b| b.rssi_dbm.cmp(&a.rssi_dbm));
                self.state = StationState::Ready;
                events.push(StationEvent::ScanComplete);
            }
            HalCmd::SwitchChannel(_, _) => {
                if hal::parse_switch_channel_rsp(pkt).is_err() {
                    self.disconnect(io, "switch channel failed");
                }
            }
            HalCmd::SetLinkState(_, st) => {
                match hal::parse_status_rsp(pkt, HAL_SET_LINK_ST_RSP) {
                    Ok(()) => {
                        let _ = st;
                    }
                    Err(e) => {
                        self.last_hal_err = Some((HAL_SET_LINK_ST_RSP, e));
                        self.disconnect(io, "set link state failed");
                    }
                }
            }
            HalCmd::Join(_, _) => {
                if let Err(e) = hal::parse_join_rsp(pkt) {
                    self.last_hal_err = Some((HAL_JOIN_RSP, e));
                    self.disconnect(io, "HAL join failed");
                }
            }
            HalCmd::ConfigBssPre => match hal::parse_config_bss_rsp(pkt) {
                Ok(rsp) => {
                    if let Some(j) = self.join.as_mut() {
                        j.bss_index = rsp.bss_index;
                        j.bss_sta_index = rsp.bss_sta_index;
                        j.bss_dpu_desc_index = rsp.dpu_desc_index;
                        j.ucast_dpu_signature = rsp.ucast_dpu_signature;
                        j.bcast_dpu_signature = rsp.bcast_dpu_signature;
                        j.mgmt_dpu_signature = rsp.mgmt_dpu_signature;
                    }
                    self.state = StationState::Authenticating;
                    self.send_auth(io, now_ms);
                }
                Err(e) => {
                    self.last_hal_err = Some((HAL_CONFIG_BSS_RSP, e));
                    self.disconnect(io, "pre-assoc CONFIG_BSS failed");
                }
            },
            HalCmd::ConfigBssPost | HalCmd::ConfigBssRekey => match hal::parse_config_bss_rsp(pkt)
            {
                Ok(rsp) => {
                    if let Some(j) = self.join.as_mut() {
                        j.bss_index = rsp.bss_index;
                        j.bss_sta_index = rsp.bss_sta_index;
                        j.bss_dpu_desc_index = rsp.dpu_desc_index;
                        j.ucast_dpu_signature = rsp.ucast_dpu_signature;
                        j.bcast_dpu_signature = rsp.bcast_dpu_signature;
                        j.mgmt_dpu_signature = rsp.mgmt_dpu_signature;
                    }
                }
                Err(e) => {
                    self.last_hal_err = Some((HAL_CONFIG_BSS_RSP, e));
                    self.disconnect(io, "post-assoc CONFIG_BSS failed");
                }
            },
            HalCmd::ConfigStaPost => match hal::parse_config_sta_rsp(pkt) {
                Ok(rsp) => {
                    if let Some(j) = self.join.as_mut() {
                        j.sta_index = rsp.sta_index;
                        j.sta_dpu_index = rsp.dpu_index;
                        j.uc_ucast_sig = rsp.uc_ucast_sig;
                    }
                    self.on_post_assoc_complete(io, now_ms, events);
                }
                Err(e) => {
                    self.last_hal_err = Some((HAL_CONFIG_STA_RSP, e));
                    self.disconnect(io, "CONFIG_STA failed");
                }
            },
            HalCmd::ConfigStaRekey => match hal::parse_config_sta_rsp(pkt) {
                Ok(rsp) => {
                    if let Some(j) = self.join.as_mut() {
                        j.sta_index = rsp.sta_index;
                        j.sta_dpu_index = rsp.dpu_index;
                        j.uc_ucast_sig = rsp.uc_ucast_sig;
                    }
                }
                Err(e) => {
                    self.last_hal_err = Some((HAL_CONFIG_STA_RSP, e));
                    self.disconnect(io, "CONFIG_STA failed");
                }
            },
            HalCmd::SetStaKey { .. } => {
                match hal::parse_status_rsp(pkt, HAL_SET_STAKEY_RSP) {
                    Ok(()) => {
                        if let Some(j) = self.join.as_mut() {
                            j.stakey_installed = true;
                        }
                        self.on_key_installed(events);
                    }
                    Err(e) => {
                        self.last_hal_err = Some((HAL_SET_STAKEY_RSP, e));
                        self.disconnect(io, "SET_STAKEY failed");
                    }
                }
            }
            HalCmd::SetBssKey { key_idx, .. } => {
                match hal::parse_status_rsp(pkt, HAL_SET_BSSKEY_RSP) {
                    Ok(()) => {
                        if let Some(j) = self.join.as_mut() {
                            j.bsskey_idx = Some(key_idx);
                        }
                        self.on_key_installed(events);
                    }
                    Err(e) => {
                        self.last_hal_err = Some((HAL_SET_BSSKEY_RSP, e));
                        self.disconnect(io, "SET_BSSKEY failed");
                    }
                }
            }
            HalCmd::RmvStaKey { .. } => {
                let _ = hal::parse_status_rsp(pkt, HAL_RMV_STAKEY_RSP);
            }
            HalCmd::RmvBssKey { .. } => {
                let _ = hal::parse_status_rsp(pkt, HAL_RMV_BSSKEY_RSP);
            }
            HalCmd::DeleteSta(_) => {
                let _ = hal::parse_delete_sta_rsp(pkt);
            }
            HalCmd::DeleteBss(_) => {
                let _ = hal::parse_delete_bss_rsp(pkt);
            }
            HalCmd::DelStaSelf => {
                let _ = hal::parse_del_sta_self_rsp(pkt);
                self.self_sta_index = hal::HAL_STA_INVALID_IDX;
            }
            HalCmd::Stop => {
                let _ = hal::parse_status_rsp(pkt, HAL_STOP_RSP);
                self.dxe.stop(io);
                if self.restart_after_stop {
                    self.state = StationState::Starting;
                    self.hal_queue.clear();
                    self.hal_queue.push_back(HalCmd::Start);
                    self.hal_queue.push_back(HalCmd::FeatureCaps);
                    self.hal_queue.push_back(HalCmd::AddStaSelf);
                } else {
                    self.state = StationState::Stopped;
                    events.push(StationEvent::Stopped);
                }
            }
        }
    }

    fn finish_disconnect_if_done(&mut self, events: &mut Vec<StationEvent>) {
        if !self.hal_queue.is_empty() {
            return;
        }
        let reason = self
            .join
            .take()
            .and_then(|j| j.disconnect_reason)
            .unwrap_or("disconnected");
        if self.stop_after_disconnect {
            self.stop_after_disconnect = false;
            self.reset_after_disconnect = false;
            self.enqueue_stop_sequence();
        } else if self.reset_after_disconnect {
            self.reset_after_disconnect = false;
            self.restart_after_stop = true;
            self.enqueue_stop_sequence();
        } else {
            self.state = StationState::Ready;
        }
        events.push(StationEvent::Disconnected { reason });
    }

    fn send_auth<I: DxeIo>(&mut self, io: &mut I, now_ms: u64) {
        let Some(j) = self.join.as_mut() else { return };
        let frame = ieee80211::auth_open(j.target.bssid, self.own_mac);
        let _ = self.dxe.tx_frame_mgmt(
            io,
            &frame,
            self.self_sta_index,
            self.self_dpu_desc_index,
            j.target.channel > 14,
            true,
        );
        j.mgmt_tries += 1;
        j.deadline_ms = now_ms.saturating_add(MGMT_RETRY_MS);
    }

    fn send_assoc<I: DxeIo>(&mut self, io: &mut I, now_ms: u64) {
        let Some(j) = self.join.as_mut() else { return };
        let band_2ghz = j.target.channel <= 14;
        let Ok(frame) = ieee80211::assoc_request_for(
            j.target.bssid,
            self.own_mac,
            &j.target.beacon,
            band_2ghz,
            LISTEN_INTERVAL,
        ) else {
            self.disconnect(io, "failed to build assoc request");
            return;
        };
        let _ = self.dxe.tx_frame_mgmt(
            io,
            &frame,
            self.self_sta_index,
            self.self_dpu_desc_index,
            !band_2ghz,
            true,
        );
        j.mgmt_tries += 1;
        j.deadline_ms = now_ms.saturating_add(MGMT_RETRY_MS);
    }

    fn on_post_assoc_complete<I: DxeIo>(
        &mut self,
        io: &mut I,
        now_ms: u64,
        events: &mut Vec<StationEvent>,
    ) {
        let has_supplicant = self.join.as_ref().is_some_and(|j| j.session.is_some());
        if has_supplicant {
            self.state = StationState::Handshake;
            if let Some(j) = self.join.as_mut() {
                j.deadline_ms = now_ms.saturating_add(HANDSHAKE_TIMEOUT_MS);
            }
            let mut actions = Vec::new();
            let ok = if let Some(j) = self.join.as_mut()
                && let Some(s) = j.session.as_mut()
            {
                s.associated(&mut SupplicantHost(&mut actions)).is_ok()
            } else {
                false
            };
            self.apply_supplicant_actions(io, actions, false, events);
            if !ok {
                self.disconnect(io, "supplicant associated failed");
            }
        } else if let Some(j) = self.join.as_ref() {
            self.state = StationState::Connected;
            events.push(StationEvent::Connected {
                bssid: j.target.bssid,
                channel: j.target.channel,
                aid: j.aid,
            });
        }
    }

    fn on_key_installed(&mut self, events: &mut Vec<StationEvent>) {
        let Some(j) = self.join.as_mut() else { return };
        j.keys_pending = j.keys_pending.saturating_sub(1);
        if self.state == StationState::Handshake
            && j.keys_pending == 0
            && j.session.as_ref().is_some_and(|s| s.completed())
        {
            self.state = StationState::Connected;
            events.push(StationEvent::Connected {
                bssid: j.target.bssid,
                channel: j.target.channel,
                aid: j.aid,
            });
        }
    }

    fn apply_supplicant_actions<I: DxeIo>(
        &mut self,
        io: &mut I,
        actions: Vec<SupplicantAction>,
        eapol_encrypt: bool,
        events: &mut Vec<StationEvent>,
    ) {
        for act in actions {
            match act {
                SupplicantAction::SendEapol(eapol_payload) => {
                    let Some(j) = self.join.as_ref() else { return };
                    let mut eth = Vec::with_capacity(ETHER_HDR_LEN + eapol_payload.len());
                    eth.extend_from_slice(&j.target.bssid);
                    eth.extend_from_slice(&self.own_mac);
                    eth.extend_from_slice(&ETHERTYPE_EAPOL.to_be_bytes());
                    eth.extend_from_slice(&eapol_payload);
                    // Reply encryption must match the incoming EAPOL frame (M2/M4 replies to
                    // unencrypted M1/M3 must stay unencrypted even if PTK was just installed on a
                    // previous M3 attempt whose M4 was lost over the air; post-connect GTK rekey
                    // replies to encrypted M1 stay encrypted).
                    let enc = eapol_encrypt && j.is_data_encrypted;
                    if let Some(frame) = encap_eth_to_80211(
                        &eth,
                        j.target.bssid,
                        self.own_mac,
                        enc,
                        None,
                    ) {
                        let dpu_sign = j.ucast_dpu_signature;
                        match self.dxe.tx_frame_eapol(
                            io,
                            &frame,
                            j.bss_sta_index,
                            j.bss_dpu_desc_index,
                            dpu_sign,
                            enc,
                        ) {
                            Ok(()) => self.tx_eapol_ok = self.tx_eapol_ok.saturating_add(1),
                            Err(e) => {
                                self.tx_eapol_err = self.tx_eapol_err.saturating_add(1);
                                self.last_tx_err = Some(e);
                            }
                        }
                    }
                }
                SupplicantAction::InstallPairwise { key, rsc, rsc_len } => {
                    if let Some(j) = self.join.as_mut() {
                        j.encrypt_type = EncryptType::Ccmp;
                        j.is_data_encrypted = true;
                        j.keys_pending += 1;
                    }
                    // Matches Linux `wcn36xx_set_key`: reconfigure BSS & STA with
                    // encrypt_type = CCMP before sending SET_STAKEY.
                    self.hal_queue.push_back(HalCmd::ConfigBssRekey);
                    self.hal_queue.push_back(HalCmd::ConfigStaRekey);
                    self.hal_queue.push_back(HalCmd::SetStaKey {
                        key_idx: 0,
                        key,
                        rsc,
                        rsc_len,
                    });
                }
                SupplicantAction::InstallGroup {
                    key_idx,
                    key,
                    rsc,
                    rsc_len,
                } => {
                    if let Some(j) = self.join.as_mut() {
                        j.encrypt_type = EncryptType::Ccmp;
                        j.keys_pending += 1;
                    }
                    self.hal_queue.push_back(HalCmd::SetBssKey {
                        key_idx,
                        key,
                        rsc,
                        rsc_len,
                    });
                }
            }
        }
        // Check if already completed with zero pending keys (e.g. cached).
        if let Some(j) = self.join.as_ref()
            && self.state == StationState::Handshake
            && j.keys_pending == 0
            && j.session.as_ref().is_some_and(|s| s.completed())
        {
            self.state = StationState::Connected;
            events.push(StationEvent::Connected {
                bssid: j.target.bssid,
                channel: j.target.channel,
                aid: j.aid,
            });
        }
    }

    fn handle_rx_packet<I: DxeIo>(
        &mut self,
        io: &mut I,
        pkt: RxPacket,
        now_ms: u64,
        events: &mut Vec<StationEvent>,
    ) {
        if pkt.frame.len() < 24 {
            return;
        }
        let fc0 = pkt.frame[0];
        let ftype = (fc0 >> 2) & 0x03;

        match ftype {
            // Management frame
            0 => {
                if self.state == StationState::Scanning {
                    self.ingest_scan_frame(&pkt);
                    return;
                }
                let Some(bssid) = self.join.as_ref().map(|j| j.target.bssid) else {
                    return;
                };
                if let Ok(Some(reply)) = ieee80211::parse_reply(&pkt.frame, self.own_mac, bssid) {
                    self.handle_mgmt_reply(io, reply, now_ms);
                }
            }
            // Data frame
            2 => {
                // Only accept data frames transmitted by our joined BSSID (addr2), and
                // drop AP-echoed broadcast/multicast frames whose source (addr3) is our own MAC
                // (IEEE 802.11-2020 §10.2.7; otherwise Netstack3 DAD/ARP sees self-probes as conflicts).
                let Some(bssid) = self.join.as_ref().map(|j| j.target.bssid) else {
                    return;
                };
                if pkt.frame[10..16] != bssid || pkt.frame[16..22] == self.own_mac {
                    return;
                }
                let protected = (pkt.frame[1] & 0x40) != 0;
                let Some((eth, ethertype)) = decap_80211_to_eth(&pkt.frame) else {
                    return;
                };
                if ethertype == ETHERTYPE_EAPOL {
                    if matches!(self.state, StationState::Handshake | StationState::Connected) {
                        self.handle_rx_eapol(io, &eth[ETHER_HDR_LEN..], protected, events);
                    }
                } else if self.state == StationState::Connected {
                    events.push(StationEvent::RxEthernet(eth));
                }
            }
            _ => {}
        }
    }

    fn ingest_scan_frame(&mut self, pkt: &RxPacket) {
        let Ok(Some(beacon)) = ieee80211::parse_beacon(&pkt.frame) else {
            return;
        };
        let fallback_ch = self
            .scan
            .as_ref()
            .map_or(1, |s| s.current_ch);
        let channel = beacon
            .elements
            .ds_channel
            .or_else(|| pkt.bd.scan_channel().map(|(c, _)| c))
            .unwrap_or(fallback_ch);
        let ssid = beacon.elements.ssid.clone().unwrap_or_default();
        let security = if ieee80211::is_open(&beacon) {
            Security::Open
        } else if ieee80211::is_wpa2_psk(&beacon) {
            Security::Wpa2Psk
        } else {
            Security::Other
        };
        let rssi = pkt.bd.rssi_dbm();
        // Extract full RSNXE (IE 244: [244, len, body..]) if present so hostap
        // accepts EAPOL-Key M3 from WPA2/WPA3 transition APs.
        let mut rsnxe = None;
        if pkt.frame.len() > 36 {
            let mut ies = &pkt.frame[36..];
            while ies.len() >= 2 {
                let id = ies[0];
                let n = ies[1] as usize;
                if ies.len() < 2 + n {
                    break;
                }
                if id == 244 {
                    rsnxe = Some(ies[..2 + n].to_vec());
                    break;
                }
                ies = &ies[2 + n..];
            }
        }

        if let Some(existing) = self
            .scan_results
            .iter_mut()
            .find(|r| r.bssid == beacon.bssid)
        {
            if rssi > existing.rssi_dbm {
                existing.rssi_dbm = rssi;
                existing.channel = channel;
                existing.beacon = beacon;
                existing.security = security;
                existing.rsnxe = rsnxe;
            }
            if existing.ssid.is_empty() && !ssid.is_empty() {
                existing.ssid = ssid;
            }
        } else if self.scan_results.len() < SCAN_BSS_LIMIT {
            self.scan_results.push(ScanResult {
                bssid: beacon.bssid,
                ssid,
                channel,
                rssi_dbm: rssi,
                security,
                beacon,
                rsnxe,
            });
        }
    }

    fn handle_mgmt_reply<I: DxeIo>(&mut self, io: &mut I, reply: ieee80211::Reply, now_ms: u64) {
        match (self.state, reply) {
            (
                StationState::Authenticating,
                ieee80211::Reply::Auth {
                    algorithm: 0,
                    transaction: 2,
                    status,
                },
            ) => {
                if status != 0 {
                    self.disconnect(io, "authentication refused");
                    return;
                }
                if let Some(j) = self.join.as_mut() {
                    j.mgmt_tries = 0;
                }
                self.state = StationState::Associating;
                self.send_assoc(io, now_ms);
            }
            (StationState::Associating, ieee80211::Reply::Assoc { status, aid, .. }) => {
                if status != 0 {
                    self.disconnect(io, "association refused");
                    return;
                }
                let bssid = if let Some(j) = self.join.as_mut() {
                    j.aid = aid;
                    j.target.bssid
                } else {
                    return;
                };
                self.state = StationState::PostAssoc;
                // Exact Linux `wcn36xx_bss_info_changed(BSS_CHANGED_ASSOC)` sequence (`main.c:887-898`):
                // 1. SET_LINK_ST(POSTASSOC)
                // 2. CONFIG_BSS(update=true)
                // 3. CONFIG_STA
                self.hal_queue
                    .push_back(HalCmd::SetLinkState(bssid, LinkState::PostAssoc));
                self.hal_queue.push_back(HalCmd::ConfigBssPost);
                self.hal_queue.push_back(HalCmd::ConfigStaPost);
            }
            (_, ieee80211::Reply::Deauth { reason }) | (_, ieee80211::Reply::Disassoc { reason }) => {
                self.last_deauth_reason = Some(reason);
                self.disconnect(io, "deauthenticated by AP");
            }
            _ => {}
        }
    }

    fn handle_rx_eapol<I: DxeIo>(
        &mut self,
        io: &mut I,
        payload: &[u8],
        protected: bool,
        events: &mut Vec<StationEvent>,
    ) {
        let mut actions = Vec::new();
        let key_info = if payload.len() >= 7 {
            u16::from_be_bytes([payload[5], payload[6]])
        } else {
            0
        };
        let (ok, disc) = if let Some(j) = self.join.as_mut()
            && let Some(s) = j.session.as_mut()
        {
            let res = s.eapol_encrypted(&mut SupplicantHost(&mut actions), payload, protected);
            (res.is_ok(), s.disconnected())
        } else {
            return;
        };
        self.last_eapol_debug = (
            self.last_eapol_debug.0.saturating_add(1),
            payload.len(),
            key_info,
            disc,
        );
        self.apply_supplicant_actions(io, actions, protected, events);
        if (!ok || disc.is_some()) && self.state == StationState::Handshake {
            self.disconnect(io, "4-way handshake rejected");
        }
    }

    fn poll_join_timers<I: DxeIo>(
        &mut self,
        io: &mut I,
        now_ms: u64,
        events: &mut Vec<StationEvent>,
    ) {
        match self.state {
            StationState::Authenticating => {
                if let Some(j) = self.join.as_ref()
                    && now_ms >= j.deadline_ms
                {
                    if j.mgmt_tries >= MGMT_MAX_TRIES {
                        self.disconnect(io, "auth timeout");
                    } else {
                        self.send_auth(io, now_ms);
                    }
                }
            }
            StationState::Associating => {
                if let Some(j) = self.join.as_ref()
                    && now_ms >= j.deadline_ms
                {
                    if j.mgmt_tries >= MGMT_MAX_TRIES {
                        self.disconnect(io, "assoc timeout");
                    } else {
                        self.send_assoc(io, now_ms);
                    }
                }
            }
            StationState::Handshake | StationState::Connected => {
                if self.state == StationState::Handshake
                    && let Some(j) = self.join.as_ref()
                    && now_ms >= j.deadline_ms
                {
                    self.disconnect(io, "4-way handshake timeout");
                    return;
                }
                // Send periodic 802.11 Null Data keepalive while idle so the AP never
                // kicks the watch with Reason 4 (Disassociated due to inactivity).
                if self.state == StationState::Connected
                    && let Some(j) = self.join.as_mut()
                    && now_ms.saturating_sub(j.last_tx_ms) >= KEEPALIVE_INTERVAL_MS
                {
                    let mut null_frame = [0u8; 24];
                    null_frame[0] = 0x48; // Data, Subtype = Null (no data)
                    null_frame[1] = 0x01; // ToDS = 1, Protected = 0
                    null_frame[4..10].copy_from_slice(&j.target.bssid);
                    null_frame[10..16].copy_from_slice(&self.own_mac);
                    null_frame[16..22].copy_from_slice(&j.target.bssid);
                    let dpu_sign = j.ucast_dpu_signature;
                    if self
                        .dxe
                        .tx_frame_data(
                            io,
                            &null_frame,
                            j.bss_sta_index,
                            j.bss_dpu_desc_index,
                            dpu_sign,
                            false,
                        )
                        .is_ok()
                    {
                        j.last_tx_ms = now_ms;
                        self.keepalives_sent = self.keepalives_sent.saturating_add(1);
                    }
                }
                let mut actions = Vec::new();
                if let Some(j) = self.join.as_mut()
                    && let Some(s) = j.session.as_mut()
                {
                    let _ = s.poll(&mut SupplicantHost(&mut actions));
                }
                if !actions.is_empty() {
                    self.apply_supplicant_actions(io, actions, false, events);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::dxe::{
        DXE_CTRL_VLD, DxeDesc, REQUIRED_DMA_SIZE, RX_BD_SIZE, RX_BUF_SIZE, RX_LOW_DESC_COUNT, RxBd,
        TX_BD_SIZE, TX_HIGH_DESC_COUNT, TX_LOW_DESC_COUNT,
    };
    use alloc::vec;
    use core::ptr;

    const OWN: [u8; 6] = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
    const AP: [u8; 6] = [0x7e, 0x11, 0x22, 0x33, 0x44, 0x55];
    const PEER: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];

    unsafe extern "C" {
        fn deck_rsn_fixture_m3(
            pmk: *const u8,
            own: *const u8,
            ap: *const u8,
            m2: *const u8,
            m2_len: usize,
            replay: u8,
            out: *mut u8,
            capacity: usize,
        ) -> i32;
    }

    #[test]
    fn eth_80211_llc_snap_roundtrip_all_variants() {
        for &(et, enc, qos) in &[
            (ETHERTYPE_ARP, false, None),
            (ETHERTYPE_IPV4, true, None),
            (ETHERTYPE_IPV6, true, Some(0)),
            (ETHERTYPE_EAPOL, false, None),
            (ETHERTYPE_IPV4, true, Some(5)),
        ] {
            let mut eth = Vec::new();
            eth.extend_from_slice(&PEER);
            eth.extend_from_slice(&OWN);
            eth.extend_from_slice(&et.to_be_bytes());
            eth.extend_from_slice(b"hello-hoki-wifi");

            let tx = encap_eth_to_80211(&eth, AP, OWN, enc, qos).unwrap();
            assert_eq!((tx[1] & 0x40) != 0, enc);
            assert_eq!((tx[0] & 0x80) != 0, qos.is_some());
            assert_eq!(&tx[4..10], &AP);
            assert_eq!(&tx[10..16], &OWN);
            assert_eq!(&tx[16..22], &PEER);

            // Convert ToDS TX frame into FromDS RX frame (simulating AP relay to PEER):
            // addr1=DA(PEER), addr2=BSSID(AP), addr3=SA(OWN), FromDS=1, ToDS=0.
            let mut rx = tx.clone();
            rx[1] = (rx[1] & !0x03) | 0x02;
            rx[4..10].copy_from_slice(&PEER);
            rx[10..16].copy_from_slice(&AP);
            rx[16..22].copy_from_slice(&OWN);

            let (dec_eth, dec_et) = decap_80211_to_eth(&rx).unwrap();
            assert_eq!(dec_et, et);
            assert_eq!(dec_eth, eth);
        }

        // Null Data (0x48) and QoS Null (0xc8) must be ignored.
        let mut null_f = vec![0x48, 0x02, 0, 0];
        null_f.resize(32, 0);
        assert_eq!(decap_80211_to_eth(&null_f), None);
        null_f[0] = 0xc8;
        assert_eq!(decap_80211_to_eth(&null_f), None);

        // Bridge Tunnel OUI (00:00:f8) is also accepted.
        let mut bt = vec![0x08, 0x42, 0, 0]; // Data, Protected+FromDS
        bt.extend_from_slice(&OWN);
        bt.extend_from_slice(&AP);
        bt.extend_from_slice(&PEER);
        bt.extend_from_slice(&[0, 0]);
        bt.extend_from_slice(&[0xaa, 0xaa, 0x03, 0x00, 0x00, 0xf8, 0x08, 0x00, 0x45, 0x00]);
        let (eth, et) = decap_80211_to_eth(&bt).unwrap();
        assert_eq!(et, ETHERTYPE_IPV4);
        assert_eq!(&eth[14..], &[0x45, 0x00]);
    }

    #[derive(Default)]
    struct MockIo;
    impl DxeIo for MockIo {
        fn read32(&mut self, _off: u64) -> u32 {
            0
        }
        fn write32(&mut self, _off: u64, _val: u32) {}
        fn set_smsm(&mut self, _s: u32, _c: u32) {}
        fn fence(&self) {}
    }

    struct MockHal {
        sent_types: Vec<u16>,
        rx: VecDeque<Vec<u8>>,
        stakey_installed: Option<Vec<u8>>,
        bsskey_installed: Option<Vec<u8>>,
        delete_bss_status: u32,
    }

    impl MockHal {
        fn new() -> Self {
            Self {
                sent_types: Vec::new(),
                rx: VecDeque::new(),
                stakey_installed: None,
                bsskey_installed: None,
                delete_bss_status: 0,
            }
        }
    }

    impl HalTransport for MockHal {
        fn send_hal(&mut self, msg: &[u8]) -> bool {
            let hdr = hal::parse_header(msg).unwrap();
            self.sent_types.push(hdr.msg_type);
            let rsp = match hdr.msg_type {
                hal::HAL_START_REQ => {
                    let mut r = vec![0u8; 144];
                    r[0..2].copy_from_slice(&HAL_START_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&144u32.to_le_bytes());
                    r[10] = 12;
                    r[11] = 2;
                    r[12..16].copy_from_slice(&[2, 1, 5, 1]); // v1.5.1.2
                    r
                }
                hal::HAL_FEATURE_CAPS_EXCHANGE_REQ => {
                    let mut r = msg.to_vec();
                    r[0..2].copy_from_slice(&HAL_FEATURE_CAPS_EXCHANGE_RSP.to_le_bytes());
                    r
                }
                hal::HAL_ADD_STA_SELF_REQ => {
                    let mut r = vec![0u8; 15];
                    r[0..2].copy_from_slice(&HAL_ADD_STA_SELF_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&15u32.to_le_bytes());
                    r[12] = 1; // self_sta_index
                    r[13] = 2; // dpu_index
                    r[14] = 3; // dpu_signature
                    r
                }
                hal::HAL_START_SCAN_REQ => {
                    let mut r = vec![0u8; 21];
                    r[0..2].copy_from_slice(&HAL_START_SCAN_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&21u32.to_le_bytes());
                    r
                }
                hal::HAL_CH_SWITCH_REQ => {
                    let mut r = vec![0u8; 20];
                    r[0..2].copy_from_slice(&HAL_CH_SWITCH_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&20u32.to_le_bytes());
                    r[12] = msg[8];
                    r
                }
                hal::HAL_JOIN_REQ => {
                    let mut r = vec![0u8; 13];
                    r[0..2].copy_from_slice(&HAL_JOIN_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&13u32.to_le_bytes());
                    r
                }
                hal::HAL_CONFIG_BSS_REQ => {
                    let mut r = vec![0u8; 29];
                    r[0..2].copy_from_slice(&HAL_CONFIG_BSS_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&29u32.to_le_bytes());
                    r[12] = 0; // bss_index
                    r[13] = 7; // dpu_desc_index
                    r[14] = 5; // ucast_dpu_signature
                    r[16] = 4; // bcast_dpu_signature
                    r[18] = 2; // mgmt_dpu_signature
                    r[19] = 3; // bss_sta_index
                    r[22..28].copy_from_slice(&AP);
                    r
                }
                hal::HAL_CONFIG_STA_REQ => {
                    let mut r = vec![0u8; 21];
                    r[0..2].copy_from_slice(&HAL_CONFIG_STA_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&21u32.to_le_bytes());
                    r[12] = 1; // sta_index
                    r[13] = 0; // bssid_index
                    r[14] = 6; // dpu_index
                    r[17] = 3; // uc_ucast_sig (intentionally differs from CONFIG_BSS_RSP.ucast_dpu_signature=5)
                    r
                }
                hal::HAL_SET_STAKEY_REQ => {
                    self.stakey_installed = Some(msg.to_vec());
                    let mut r = vec![0u8; 12];
                    r[0..2].copy_from_slice(&HAL_SET_STAKEY_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&12u32.to_le_bytes());
                    r
                }
                hal::HAL_SET_BSSKEY_REQ => {
                    self.bsskey_installed = Some(msg.to_vec());
                    let mut r = vec![0u8; 12];
                    r[0..2].copy_from_slice(&HAL_SET_BSSKEY_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&12u32.to_le_bytes());
                    r
                }
                hal::HAL_DELETE_STA_REQ => {
                    let mut r = vec![0u8; 13];
                    r[0..2].copy_from_slice(&hal::HAL_DELETE_STA_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&13u32.to_le_bytes());
                    r[12] = msg[8];
                    r
                }
                hal::HAL_DELETE_BSS_REQ => {
                    let mut r = vec![0u8; 13];
                    r[0..2].copy_from_slice(&HAL_DELETE_BSS_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&13u32.to_le_bytes());
                    r[8..12].copy_from_slice(&self.delete_bss_status.to_le_bytes());
                    r[12] = msg[8];
                    r
                }
                hal::HAL_DEL_STA_SELF_REQ => {
                    let mut r = vec![0u8; 18];
                    r[0..2].copy_from_slice(&HAL_DEL_STA_SELF_RSP.to_le_bytes());
                    r[4..8].copy_from_slice(&18u32.to_le_bytes());
                    r[12..18].copy_from_slice(&msg[8..14]);
                    r
                }
                other => {
                    let mut r = vec![0u8; 12];
                    r[0..2].copy_from_slice(&(other + 1).to_le_bytes());
                    r[4..8].copy_from_slice(&12u32.to_le_bytes());
                    r
                }
            };
            self.rx.push_back(rsp);
            true
        }

        fn recv_hal(&mut self) -> Option<Vec<u8>> {
            self.rx.pop_front()
        }
    }

    /// Inject a simulated RX frame into RX_HIGH (channel 3) at `slot_idx`.
    unsafe fn inject_rx_high(va: *mut u8, slot_idx: usize, rssi_dbm: i32, mpdu: &[u8]) {
        // Offsets match `dxe.rs`: RX_H descriptors start after TX_L + TX_H + RX_L descriptors.
        let desc_off = (TX_LOW_DESC_COUNT + TX_HIGH_DESC_COUNT + RX_LOW_DESC_COUNT + slot_idx) * 32;
        // RX_H buffer start: align64(desc_end) + 8*128 + 8*128 + 8*2048 + 8*2048 + 32*4096.
        // Instead of duplicating private constants, read `dst_addr_l` directly from the descriptor!
        let dptr = unsafe { va.add(desc_off).cast::<DxeDesc>() };
        let dst_phys = unsafe { ptr::read_volatile(&(*dptr).dst_addr_l) };
        let slot_off = (dst_phys - 0x8b00_0000) as usize;
        let mut bd = RxBd::default();
        bd.pdu.mpdu_header_off = RX_BD_SIZE as u8;
        bd.pdu.mpdu_header_len = 24;
        bd.pdu.mpdu_data_off = (RX_BD_SIZE + 24) as u16;
        bd.pdu.mpdu_len = mpdu.len() as u16;
        bd.phy_stat0 = ((rssi_dbm + 100) as u32) << 24;
        let bd_bytes = bd.to_dma_bytes();
        unsafe {
            ptr::copy_nonoverlapping(bd_bytes.as_ptr(), va.add(slot_off), RX_BD_SIZE);
            ptr::copy_nonoverlapping(mpdu.as_ptr(), va.add(slot_off + RX_BD_SIZE), mpdu.len());
            (*dptr).ctrl &= !DXE_CTRL_VLD;
        }
    }

    /// Extract the most recently transmitted TX_LOW `(bd_bytes, mpdu)` and clear VLD so HW completes it.
    unsafe fn take_tx_low(va: *mut u8, pair_idx: usize) -> Option<([u8; TX_BD_SIZE], Vec<u8>)> {
        let d0 = unsafe { va.add((pair_idx * 2) * 32).cast::<DxeDesc>() };
        let d1 = unsafe { va.add((pair_idx * 2 + 1) * 32).cast::<DxeDesc>() };
        let c0 = unsafe { ptr::read_volatile(&(*d0).ctrl) };
        if (c0 & DXE_CTRL_VLD) == 0 {
            return None;
        }
        let bd_off = (unsafe { ptr::read_volatile(&(*d0).src_addr_l) } - 0x8b00_0000) as usize;
        let pkt_off = (unsafe { ptr::read_volatile(&(*d1).src_addr_l) } - 0x8b00_0000) as usize;
        let pkt_len = unsafe { ptr::read_volatile(&(*d1).fr_len) } as usize;
        let mut bd = [0u8; TX_BD_SIZE];
        let mut mpdu = vec![0u8; pkt_len];
        unsafe {
            ptr::copy_nonoverlapping(va.add(bd_off), bd.as_mut_ptr(), TX_BD_SIZE);
            ptr::copy_nonoverlapping(va.add(pkt_off), mpdu.as_mut_ptr(), pkt_len);
            (*d0).ctrl &= !DXE_CTRL_VLD;
            (*d1).ctrl &= !DXE_CTRL_VLD;
        }
        Some((bd, mpdu))
    }

    fn make_wpa2_beacon(ssid: &[u8], ch: u8) -> Vec<u8> {
        let mut f = vec![0x80, 0x00, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        f.extend_from_slice(&AP);
        f.extend_from_slice(&AP);
        f.extend_from_slice(&[0x10, 0x00]); // seq
        f.extend_from_slice(&[0u8; 8]); // timestamp
        f.extend_from_slice(&100u16.to_le_bytes()); // beacon interval
        f.extend_from_slice(&(ieee80211::CAP_ESS | ieee80211::CAP_PRIVACY).to_le_bytes());
        f.push(0);
        f.push(ssid.len() as u8);
        f.extend_from_slice(ssid);
        f.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
        f.extend_from_slice(&[3, 1, ch]);
        f.extend_from_slice(&ieee80211::RSN_PSK_CCMP);
        f
    }

    fn make_fromds_eapol(payload: &[u8], protected: bool) -> Vec<u8> {
        let mut f = vec![0x08, 0x02 | if protected { 0x40 } else { 0 }, 0, 0];
        f.extend_from_slice(&OWN); // DA
        f.extend_from_slice(&AP); // BSSID
        f.extend_from_slice(&AP); // SA
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e]);
        f.extend_from_slice(payload);
        f
    }

    #[test]
    fn full_wpa2_psk_scan_join_handshake_data_and_teardown() {
        let mut raw_pool = vec![0u8; REQUIRED_DMA_SIZE + 64];
        let p = raw_pool.as_mut_ptr() as usize;
        let va = ((p + 63) & !63) as *mut u8;
        let dxe = unsafe { DxeDma::new(va, 0x8b00_0000, REQUIRED_DMA_SIZE).unwrap() };

        let mut sta = Wcn36xxStation::new(ChipVariant::Wcn3660, OWN, dxe);
        let mut io = MockIo;
        let mut hal = MockHal::new();
        let mut now = 0u64;

        // 1. Startup: START -> FEATURE_CAPS -> ADD_STA_SELF -> DXE init.
        sta.start(&[]).unwrap();
        let mut ready = false;
        for _ in 0..8 {
            now += 10;
            for ev in sta.poll(&mut io, &mut hal, now) {
                if matches!(ev, StationEvent::Ready { api_version: [1, 5, 1, 2], .. }) {
                    ready = true;
                }
            }
        }
        assert!(ready);
        assert_eq!(sta.state(), StationState::Ready);

        // 2. Scan channel 6 and inject a WPA2-PSK beacon for SSID "IEEE".
        sta.start_scan(&[6], true, None, Some(50)).unwrap();
        let mut rx_slot = 0usize;
        let beacon = make_wpa2_beacon(b"IEEE", 6);
        let mut scan_done = false;
        for step in 0..15 {
            now += 20;
            if step == 3 {
                unsafe { inject_rx_high(va, rx_slot, -52, &beacon) };
                rx_slot += 1;
            }
            for ev in sta.poll(&mut io, &mut hal, now) {
                if ev == StationEvent::ScanComplete {
                    scan_done = true;
                }
            }
        }
        assert!(scan_done);
        assert_eq!(sta.scan_results().len(), 1);
        let target = sta.scan_results()[0].clone();
        assert_eq!(target.ssid, b"IEEE");
        assert_eq!(target.security, Security::Wpa2Psk);
        assert_eq!(target.rssi_dbm, -52);

        // 3. Connect with passphrase "password".
        sta.connect(&target, Some(b"password"), now).unwrap();
        for _ in 0..8 {
            now += 10;
            let _ = sta.poll(&mut io, &mut hal, now);
        }
        assert_eq!(sta.state(), StationState::Authenticating);

        // 4. Inject 802.11 Open Auth response (tx=2, status=0).
        let mut auth_rsp = vec![0xb0, 0x00, 0, 0];
        auth_rsp.extend_from_slice(&OWN);
        auth_rsp.extend_from_slice(&AP);
        auth_rsp.extend_from_slice(&AP);
        auth_rsp.extend_from_slice(&[0x10, 0x00, 0, 0, 2, 0, 0, 0]);
        unsafe { inject_rx_high(va, rx_slot, -50, &auth_rsp) };
        rx_slot += 1;
        now += 10;
        let _ = sta.poll(&mut io, &mut hal, now);
        assert_eq!(sta.state(), StationState::Associating);

        // 5. Inject 802.11 Assoc response (status=0, aid=7).
        let mut assoc_rsp = vec![0x10, 0x00, 0, 0];
        assoc_rsp.extend_from_slice(&OWN);
        assoc_rsp.extend_from_slice(&AP);
        assoc_rsp.extend_from_slice(&AP);
        assoc_rsp.extend_from_slice(&[0x20, 0x00, 0x11, 0x00, 0, 0, 0x07, 0xc0]);
        unsafe { inject_rx_high(va, rx_slot, -50, &assoc_rsp) };
        rx_slot += 1;
        for _ in 0..6 {
            now += 10;
            let _ = sta.poll(&mut io, &mut hal, now);
        }
        assert_eq!(sta.state(), StationState::Handshake);

        // 6. Run real cryptographic 4-way handshake (M1 -> M2 -> M3 -> M4 + PTK + GTK)!
        let mut m1 = [0u8; 99];
        m1[..9].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x8a, 0, 16]);
        m1[16] = 1;
        m1[17..49].fill(0x42);
        unsafe { inject_rx_high(va, rx_slot, -50, &make_fromds_eapol(&m1, false)) };
        rx_slot += 1;
        now += 10;
        let _ = sta.poll(&mut io, &mut hal, now);

        // Reclaim M2 from TX_LOW pair 0 and verify it went out unencrypted (dpu_ne=1).
        let (m2_bd, m2_mpdu) = unsafe { take_tx_low(va, 0).expect("M2 transmitted") };
        let m2_w0 = u32::from_be_bytes(m2_bd[0..4].try_into().unwrap());
        assert_ne!(m2_w0 & (1 << 3), 0, "M2 must have dpu_ne=1");
        let m2_eapol = &m2_mpdu[24 + 8..];

        // Generate real AP Message 3 using hostap's test fixture.
        let pmk = wifi_supplicant::derive_pmk(b"password", b"IEEE").unwrap();
        let mut m3_buf = vec![0u8; 512];
        let m3_len = unsafe {
            deck_rsn_fixture_m3(
                pmk.as_ptr(),
                OWN.as_ptr(),
                AP.as_ptr(),
                m2_eapol.as_ptr(),
                m2_eapol.len(),
                2,
                m3_buf.as_mut_ptr(),
                m3_buf.len(),
            )
        };
        assert!(m3_len > 0);
        unsafe {
            inject_rx_high(
                va,
                rx_slot,
                -50,
                &make_fromds_eapol(&m3_buf[..m3_len as usize], false),
            );
        }
        rx_slot += 1;

        let mut connected = false;
        for _ in 0..10 {
            now += 10;
            for ev in sta.poll(&mut io, &mut hal, now) {
                if ev
                    == (StationEvent::Connected {
                        bssid: AP,
                        channel: 6,
                        aid: 7,
                    })
                {
                    connected = true;
                }
            }
        }
        assert!(connected);
        assert_eq!(sta.state(), StationState::Connected);
        assert!(hal.stakey_installed.is_some(), "PTK installed via SET_STAKEY");
        assert!(hal.bsskey_installed.is_some(), "GTK installed via SET_BSSKEY");
        // Verify M4 was sent on TX_LOW pair 1 unencrypted before PTK was active.
        let (m4_bd, _) = unsafe { take_tx_low(va, 1).expect("M4 transmitted") };
        assert_ne!(u32::from_be_bytes(m4_bd[0..4].try_into().unwrap()) & (1 << 3), 0);

        // 7. Send encrypted Ethernet ARP frame and verify Protected=1, dpu_ne=0,
        //    sta_index=bss_sta_index(3), dpu_desc_idx=7, dpu_sign=5!
        let mut arp = Vec::new();
        arp.extend_from_slice(&[0xff; 6]);
        arp.extend_from_slice(&OWN);
        arp.extend_from_slice(&ETHERTYPE_ARP.to_be_bytes());
        arp.extend_from_slice(&[0x00, 0x01, 0x08, 0x00, 0x06, 0x04]);
        sta.tx_ethernet(&mut io, &arp).unwrap();

        let (data_bd, data_mpdu) = unsafe { take_tx_low(va, 2).expect("encrypted data TX") };
        let w0 = u32::from_be_bytes(data_bd[0..4].try_into().unwrap());
        let w5 = u32::from_be_bytes(data_bd[20..24].try_into().unwrap());
        assert_eq!(w0 & (1 << 3), 0, "encrypted data must have dpu_ne=0");
        assert_eq!((w0 >> 21) & 0x07, 5, "dpu_sign from CONFIG_BSS_RSP.ucast_dpu_signature");
        assert_eq!((w5 >> 16) & 0xff, 3, "sta_index from CONFIG_BSS_RSP.bss_sta_index");
        assert_eq!((w5 >> 24) & 0xff, 7, "dpu_desc_idx from CONFIG_BSS_RSP.dpu_desc_index");
        assert_ne!(data_mpdu[1] & 0x40, 0, "802.11 Protected bit set");

        // 8. Receive an encrypted IPv4 packet (Protected=1, DPU stripped IV) and confirm RxEthernet.
        let mut rx_ip = vec![0x08, 0x42, 0, 0];
        rx_ip.extend_from_slice(&OWN);
        rx_ip.extend_from_slice(&AP);
        rx_ip.extend_from_slice(&PEER);
        rx_ip.extend_from_slice(&[0, 0, 0xaa, 0xaa, 0x03, 0, 0, 0, 0x08, 0x00, 0x45, 0x00, 0x12]);
        unsafe { inject_rx_high(va, rx_slot, -48, &rx_ip) };
        now += 10;
        let evs = sta.poll(&mut io, &mut hal, now);
        assert!(evs.iter().any(|e| matches!(e, StationEvent::RxEthernet(b) if &b[12..17] == &[0x08, 0x00, 0x45, 0x00, 0x12])));

        // 8b. Advance clock past KEEPALIVE_INTERVAL_MS and confirm an 802.11 Null Data keepalive is transmitted.
        now += KEEPALIVE_INTERVAL_MS + 100;
        let _ = sta.poll(&mut io, &mut hal, now);
        assert_eq!(sta.keepalives_sent(), 1);
        let (ka_bd, ka_mpdu) = unsafe { take_tx_low(va, 3).expect("null data keepalive TX") };
        assert_eq!(ka_mpdu.len(), 24);
        assert_eq!(ka_mpdu[0], 0x48, "Null Data subtype");
        assert_eq!(ka_mpdu[1], 0x01, "ToDS=1, Protected=0");
        let ka_w0 = u32::from_be_bytes(ka_bd[0..4].try_into().unwrap());
        assert_ne!(ka_w0 & (1 << 3), 0, "null keepalive must have dpu_ne=1");

        // 9. Clean stop: deauth -> RMV_STAKEY -> RMV_BSSKEY -> IDLE -> DELETE_BSS -> IDLE -> DEL_STA_SELF -> STOP -> DXE stop.
        sta.stop(&mut io);
        let mut stopped = false;
        for _ in 0..16 {
            now += 10;
            for ev in sta.poll(&mut io, &mut hal, now) {
                if ev == StationEvent::Stopped {
                    stopped = true;
                }
            }
        }
        assert!(stopped);
        assert_eq!(sta.state(), StationState::Stopped);
        assert!(!sta.dxe().is_running());
        assert!(hal.sent_types.contains(&hal::HAL_RMV_STAKEY_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_RMV_BSSKEY_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_DELETE_STA_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_DELETE_BSS_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_DEL_STA_SELF_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_STOP_REQ));
        assert_eq!(sta.last_hal_err(), None);
        let _ = (TX_LOW_DESC_COUNT, RX_BUF_SIZE);
    }

    #[test]
    fn delete_bss_error_triggers_clean_hal_soft_reset() {
        let mut raw_pool = vec![0u8; REQUIRED_DMA_SIZE + 64];
        let p = raw_pool.as_mut_ptr() as usize;
        let aligned = (p + 63) & !63;
        let va = aligned as *mut u8;
        let dxe = unsafe { DxeDma::new(va, 0x8b00_0000, REQUIRED_DMA_SIZE).unwrap() };
        let mut sta = Wcn36xxStation::new(ChipVariant::Wcn3660, OWN, dxe);
        let mut io = MockIo::default();
        let mut hal = MockHal::new();
        hal.delete_bss_status = 16; // Simulate Pronto v3 1.5.1.2 DELETE_BSS status=16.

        let mut now = 1000u64;
        sta.start(&[]).unwrap();
        for _ in 0..8 {
            now += 10;
            let _ = sta.poll(&mut io, &mut hal, now);
        }
        assert_eq!(sta.state(), StationState::Ready);

        // Scan and connect (open AP) so join context has a live BSS index.
        let mut bcn = make_wpa2_beacon(b"OpenNet", 6);
        // Strip RSN IE + Privacy bit to make it an open AP for fast join.
        bcn.truncate(bcn.len() - ieee80211::RSN_PSK_CCMP.len());
        let cap = ieee80211::CAP_ESS.to_le_bytes();
        bcn[34] = cap[0];
        bcn[35] = cap[1];
        sta.start_scan(&[6], true, None, Some(20)).unwrap();
        for i in 0..8 {
            now += 10;
            if i == 2 {
                unsafe { inject_rx_high(va, 0, -40, &bcn) };
            }
            let _ = sta.poll(&mut io, &mut hal, now);
        }
        assert_eq!(sta.state(), StationState::Ready);
        let ap = sta.scan_results()[0].clone();
        sta.connect(&ap, None, now).unwrap();
        for _ in 0..8 {
            now += 10;
            let _ = sta.poll(&mut io, &mut hal, now);
        }
        assert_eq!(sta.state(), StationState::Authenticating);

        // Disconnect while DELETE_BSS returns status=16 -> must auto-run DEL_STA_SELF, STOP,
        // START, FEATURE_CAPS, ADD_STA_SELF and return cleanly to Ready without duplicate Ready event.
        hal.sent_types.clear();
        sta.disconnect(&mut io, "test-reset");
        let mut saw_disc = false;
        let mut saw_dup_ready = false;
        for _ in 0..24 {
            now += 10;
            for ev in sta.poll(&mut io, &mut hal, now) {
                if matches!(ev, StationEvent::Disconnected { .. }) {
                    saw_disc = true;
                }
                if matches!(ev, StationEvent::Ready { .. }) {
                    saw_dup_ready = true;
                }
            }
        }
        assert!(saw_disc);
        assert!(!saw_dup_ready, "in-place HAL reset must not emit duplicate Ready event");
        assert_eq!(sta.state(), StationState::Ready);
        assert!(sta.dxe().is_running());
        assert!(hal.sent_types.contains(&hal::HAL_DELETE_BSS_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_DEL_STA_SELF_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_STOP_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_START_REQ));
        assert!(hal.sent_types.contains(&hal::HAL_ADD_STA_SELF_REQ));
    }
}
