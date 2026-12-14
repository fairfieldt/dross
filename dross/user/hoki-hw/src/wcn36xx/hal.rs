// SPDX-License-Identifier: GPL-2.0-only
//! Pronto v3 WCN36xx `WLAN_CTRL` SMD HAL wire encoders and parsers.
//!
//! Every struct length and field offset is verified directly against Linux
//! `drivers/net/wireless/ath/wcn36xx/{hal.h,smd.c}`. All multi-byte fields are
//! encoded explicitly in little-endian without unaligned packed references.

extern crate alloc;

use alloc::vec::Vec;

use super::ChipVariant;

// ---------------------------------------------------------------------------
// HAL message type IDs (`enum wcn36xx_hal_host_msg_type`)
// ---------------------------------------------------------------------------

pub const HAL_START_REQ: u16 = 0;
pub const HAL_START_RSP: u16 = 1;
pub const HAL_STOP_REQ: u16 = 2;
pub const HAL_STOP_RSP: u16 = 3;

pub const HAL_INIT_SCAN_REQ: u16 = 4;
pub const HAL_INIT_SCAN_RSP: u16 = 5;
pub const HAL_START_SCAN_REQ: u16 = 6;
pub const HAL_START_SCAN_RSP: u16 = 7;
pub const HAL_END_SCAN_REQ: u16 = 8;
pub const HAL_END_SCAN_RSP: u16 = 9;
pub const HAL_FINISH_SCAN_REQ: u16 = 10;
pub const HAL_FINISH_SCAN_RSP: u16 = 11;

pub const HAL_CONFIG_STA_REQ: u16 = 12;
pub const HAL_CONFIG_STA_RSP: u16 = 13;
pub const HAL_DELETE_STA_REQ: u16 = 14;
pub const HAL_DELETE_STA_RSP: u16 = 15;
pub const HAL_CONFIG_BSS_REQ: u16 = 16;
pub const HAL_CONFIG_BSS_RSP: u16 = 17;
pub const HAL_DELETE_BSS_REQ: u16 = 18;
pub const HAL_DELETE_BSS_RSP: u16 = 19;

pub const HAL_JOIN_REQ: u16 = 20;
pub const HAL_JOIN_RSP: u16 = 21;
pub const HAL_POST_ASSOC_REQ: u16 = 22;
pub const HAL_POST_ASSOC_RSP: u16 = 23;

pub const HAL_SET_BSSKEY_REQ: u16 = 24;
pub const HAL_SET_BSSKEY_RSP: u16 = 25;
pub const HAL_SET_STAKEY_REQ: u16 = 26;
pub const HAL_SET_STAKEY_RSP: u16 = 27;
pub const HAL_RMV_BSSKEY_REQ: u16 = 28;
pub const HAL_RMV_BSSKEY_RSP: u16 = 29;
pub const HAL_RMV_STAKEY_REQ: u16 = 30;
pub const HAL_RMV_STAKEY_RSP: u16 = 31;

pub const HAL_CH_SWITCH_REQ: u16 = 42;
pub const HAL_CH_SWITCH_RSP: u16 = 43;
pub const HAL_SET_LINK_ST_REQ: u16 = 44;
pub const HAL_SET_LINK_ST_RSP: u16 = 45;
pub const HAL_UPDATE_CFG_REQ: u16 = 48;
pub const HAL_UPDATE_CFG_RSP: u16 = 49;

pub const HAL_MISSED_BEACON_IND: u16 = 50;
pub const HAL_DELETE_STA_CONTEXT_IND: u16 = 67;
pub const HAL_ADD_STA_SELF_REQ: u16 = 125;
pub const HAL_ADD_STA_SELF_RSP: u16 = 126;
pub const HAL_DEL_STA_SELF_REQ: u16 = 127;
pub const HAL_DEL_STA_SELF_RSP: u16 = 128;
pub const HAL_COEX_IND: u16 = 129;
pub const HAL_OTA_TX_COMPL_IND: u16 = 130;
pub const HAL_FEATURE_CAPS_EXCHANGE_REQ: u16 = 175;
pub const HAL_FEATURE_CAPS_EXCHANGE_RSP: u16 = 176;
pub const HAL_DEL_BA_IND: u16 = 188;
pub const HAL_SCAN_OFFLOAD_IND: u16 = 210;
pub const HAL_AVOID_FREQ_RANGE_IND: u16 = 233;
pub const HAL_PRINT_REG_INFO_IND: u16 = 259;

pub const HAL_MSG_VERSION0: u16 = 0;
pub const HAL_MSG_VERSION1: u16 = 1;
pub const HAL_HEADER_LEN: usize = 8;

pub const HAL_STA_INVALID_IDX: u8 = 0xff;
pub const HAL_BSS_INVALID_IDX: u8 = 0xff;
pub const HAL_STATUS_SUCCESS: u32 = 0;

/// Bytes stripped from V1 `CONFIG_STA` and `CONFIG_BSS` when RF is non-WCN3680.
pub const DIFF_STA_PARAMS_V1_NOVHT: usize = 10;
pub const DIFF_BSS_PARAMS_V1_NOVHT: usize = 12;

/// Hardware rate indices (`enum wcn36xx_hal_rate_index`).
pub const HW_RATE_1MBPS: u16 = 0x82;
pub const HW_RATE_2MBPS: u16 = 0x84;
pub const HW_RATE_5_5MBPS: u16 = 0x8b;
pub const HW_RATE_6MBPS: u16 = 0x0c;
pub const HW_RATE_9MBPS: u16 = 0x12;
pub const HW_RATE_11MBPS: u16 = 0x96;
pub const HW_RATE_12MBPS: u16 = 0x18;
pub const HW_RATE_18MBPS: u16 = 0x24;
pub const HW_RATE_24MBPS: u16 = 0x30;
pub const HW_RATE_36MBPS: u16 = 0x48;
pub const HW_RATE_48MBPS: u16 = 0x60;
pub const HW_RATE_54MBPS: u16 = 0x6c;

// ---------------------------------------------------------------------------
// HAL Enums (4-byte little-endian on wire unless noted)
// ---------------------------------------------------------------------------

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverType {
    Production = 0,
    Mfg = 1,
    Dvt = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopType {
    SysReset = 0,
    SysDeepSleep = 1,
    RfKill = 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysMode {
    Normal = 0,
    Learn = 1,
    Scan = 2,
    Promisc = 3,
    SuspendLink = 4,
    RoamScan = 5,
    RoamSuspendLink = 6,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhyChanBondState {
    SingleCentered = 0,
    DoubleLowPrimary = 1,
    DoubleCentered = 2,
    DoubleHighPrimary = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtMimoState {
    Static = 0,
    Dynamic = 1,
    Na = 2,
    NoLimit = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaRateMode {
    Taurus = 0,
    Titan = 1,
    Polaris = 2,
    Dot11b = 3,
    Dot11bg = 4,
    Dot11a = 5,
    Dot11n = 6,
    Dot11ac = 7,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BssType {
    Infrastructure = 0,
    InfraAp = 1,
    Ibss = 2,
    BtampSta = 3,
    BtampAp = 4,
    Auto = 5,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NwType {
    Dot11a = 0,
    Dot11b = 1,
    Dot11g = 2,
    Dot11n = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtOpMode {
    Pure = 0,
    OverlapLegacy = 1,
    NoLegacy20MhzHt = 2,
    Mixed = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncryptType {
    None = 0,
    Wep40 = 1,
    Wep104 = 2,
    Tkip = 3,
    Ccmp = 4,
    Wpi = 5,
    Aes128Cmac = 6,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyDirection {
    TxOnly = 0,
    RxOnly = 1,
    TxRx = 2,
    TxDefault = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Idle = 0,
    PreAssoc = 1,
    PostAssoc = 2,
    Ap = 3,
    Ibss = 4,
    Learn = 9,
    Scan = 10,
    FinishScan = 11,
    Listen = 14,
}

/// Bit positions in `wcn36xx_hal_feat_caps_msg.feat_caps[4]` (`firmware.h`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureCap {
    Mcc = 0,
    P2p = 1,
    Dot11ac = 2,
    SlmSessionization = 3,
    Dot11acOpMode = 4,
    Sap32Sta = 5,
    Tdls = 6,
    ScanOffload = 10,
    BcnMissOffload = 12,
    StaPowersave = 13,
    WlanCh144 = 37,
    AntennaDiversitySelection = 62,
}

// ---------------------------------------------------------------------------
// Init CFG TLV tables (`smd.c:38-180`)
// ---------------------------------------------------------------------------

/// Default INIT CFG table for non-WCN3680 (WCN3620 / WCN3660 / WCN3660B).
pub const WCN36XX_CFG_VALS: &[(u16, u32)] = &[
    (1, 1),       // CURRENT_TX_ANTENNA
    (2, 1),       // CURRENT_RX_ANTENNA
    (3, 0),       // LOW_GAIN_OVERRIDE
    (4, 785),     // POWER_STATE_PER_CHAIN
    (5, 5),       // CAL_PERIOD
    (6, 1),       // CAL_CONTROL
    (7, 0),       // PROXIMITY
    (8, 3),       // NETWORK_DENSITY
    (9, 6000),    // MAX_MEDIUM_TIME
    (10, 64),     // MAX_MPDUS_IN_AMPDU
    (11, 2347),   // RTS_THRESHOLD
    (12, 15),     // SHORT_RETRY_LIMIT
    (13, 15),     // LONG_RETRY_LIMIT
    (14, 8000),   // FRAGMENTATION_THRESHOLD
    (15, 5),      // DYNAMIC_THRESHOLD_ZERO
    (16, 10),     // DYNAMIC_THRESHOLD_ONE
    (17, 15),     // DYNAMIC_THRESHOLD_TWO
    (18, 0),      // FIXED_RATE
    (19, 4),      // RETRYRATE_POLICY
    (20, 0),      // RETRYRATE_SECONDARY
    (21, 0),      // RETRYRATE_TERTIARY
    (22, 5),      // FORCE_POLICY_PROTECTION
    (23, 1),      // FIXED_RATE_MULTICAST_24GHZ
    (24, 5),      // FIXED_RATE_MULTICAST_5GHZ
    (26, 5),      // DEFAULT_RATE_INDEX_5GHZ
    (27, 40),     // MAX_BA_SESSIONS
    (28, 200),    // PS_DATA_INACTIVITY_TIMEOUT
    (29, 1),      // PS_ENABLE_BCN_FILTER
    (30, 1),      // PS_ENABLE_RSSI_MONITOR
    (31, 20),     // NUM_BEACON_PER_RSSI_AVERAGE
    (32, 10),     // STATS_PERIOD
    (33, 30000),  // CFP_MAX_DURATION
    (34, 0),      // FRAME_TRANS_ENABLED
    (40, 128),    // BA_THRESHOLD_HIGH
    (41, 2560),   // MAX_BA_BUFFERS
    (57, 0),      // DYNAMIC_PS_POLL_VALUE
    (64, 1),      // TX_PWR_CTRL_ENABLE
    (75, 1),      // ENABLE_CLOSE_LOOP
    (99, 0),      // ENABLE_LPWR_IMG_TRANSITION
    (87, 120000), // BTC_STATIC_LEN_LE_BT
    (91, 30000),  // BTC_STATIC_LEN_LE_WLAN
    (98, 10),     // MAX_ASSOC_LIMIT
    (100, 0),     // ENABLE_MCC_ADAPTIVE_SCHEDULER
    (210, 133),   // ENABLE_DYNAMIC_RA_START_RATE (MCS 5)
    (215, 1000),  // LINK_FAIL_TX_CNT
];

/// Default INIT CFG table for WCN3680 / WCN3680B (`smd.c:86-180`).
pub const WCN3680_CFG_VALS: &[(u16, u32)] = &[
    (1, 1),                  // CURRENT_TX_ANTENNA
    (2, 1),                  // CURRENT_RX_ANTENNA
    (3, 0),                  // LOW_GAIN_OVERRIDE
    (4, 785),                // POWER_STATE_PER_CHAIN
    (5, 5),                  // CAL_PERIOD
    (6, 1),                  // CAL_CONTROL
    (7, 0),                  // PROXIMITY
    (8, 3),                  // NETWORK_DENSITY
    (9, 4096),               // MAX_MEDIUM_TIME
    (10, 64),                // MAX_MPDUS_IN_AMPDU
    (11, 2347),              // RTS_THRESHOLD
    (12, 15),                // SHORT_RETRY_LIMIT
    (13, 15),                // LONG_RETRY_LIMIT
    (14, 8000),              // FRAGMENTATION_THRESHOLD
    (15, 5),                 // DYNAMIC_THRESHOLD_ZERO
    (16, 10),                // DYNAMIC_THRESHOLD_ONE
    (17, 15),                // DYNAMIC_THRESHOLD_TWO
    (18, 0),                 // FIXED_RATE
    (19, 4),                 // RETRYRATE_POLICY
    (20, 0),                 // RETRYRATE_SECONDARY
    (21, 0),                 // RETRYRATE_TERTIARY
    (22, 5),                 // FORCE_POLICY_PROTECTION
    (23, 1),                 // FIXED_RATE_MULTICAST_24GHZ
    (24, 5),                 // FIXED_RATE_MULTICAST_5GHZ
    (25, 1),                 // DEFAULT_RATE_INDEX_24GHZ
    (26, 5),                 // DEFAULT_RATE_INDEX_5GHZ
    (27, 40),                // MAX_BA_SESSIONS
    (28, 200),               // PS_DATA_INACTIVITY_TIMEOUT
    (29, 1),                 // PS_ENABLE_BCN_FILTER
    (30, 1),                 // PS_ENABLE_RSSI_MONITOR
    (31, 20),                // NUM_BEACON_PER_RSSI_AVERAGE
    (32, 10),                // STATS_PERIOD
    (33, 30000),             // CFP_MAX_DURATION
    (34, 0),                 // FRAME_TRANS_ENABLED
    (40, 128),               // BA_THRESHOLD_HIGH
    (41, 2560),              // MAX_BA_BUFFERS
    (57, 0),                 // DYNAMIC_PS_POLL_VALUE
    (64, 0),                 // TX_PWR_CTRL_ENABLE
    (75, 0),                 // ENABLE_CLOSE_LOOP
    (99, 0),                 // ENABLE_LPWR_IMG_TRANSITION
    (87, 120000),            // BTC_STATIC_LEN_LE_BT
    (91, 30000),             // BTC_STATIC_LEN_LE_WLAN
    (98, 10),                // MAX_ASSOC_LIMIT
    (100, 0),                // ENABLE_MCC_ADAPTIVE_SCHEDULER
    (109, 0),                // TDLS_PUAPSD_MASK
    (108, 1),                // TDLS_PUAPSD_BUFFER_STA_CAPABLE
    (110, 0),                // TDLS_PUAPSD_INACTIVITY_TIME
    (111, 10),               // TDLS_PUAPSD_RX_FRAME_THRESHOLD
    (116, 1),                // TDLS_OFF_CHANNEL_CAPABLE
    (115, 1),                // ENABLE_ADAPTIVE_RX_DRAIN
    (114, 0),                // FLEXCONNECT_POWER_FACTOR
    (112, 3),                // ANTENNA_DIVERSITY
    (113, 0),                // ATH_DISABLE
    (166, 60000),            // BTC_STATIC_OPP_WLAN_ACTIVE_WLAN_LEN
    (167, 90000),            // BTC_STATIC_OPP_WLAN_ACTIVE_BT_LEN
    (168, 30000),            // BTC_SAP_STATIC_OPP_ACTIVE_WLAN_LEN
    (169, 30000),            // BTC_SAP_STATIC_OPP_ACTIVE_BT_LEN
    (171, 50),               // ASD_PROBE_INTERVAL
    (172, (-60i32) as u32),  // ASD_TRIGGER_THRESHOLD
    (173, 3),                // ASD_RTT_RSSI_HYST_THRESHOLD
    (174, 0),                // BTC_CTS2S_ON_STA_DURING_SCO
    (194, 0),                // RA_FILTER_ENABLE
    (195, 60),               // RA_RATE_LIMIT_INTERVAL
    (196, 2),                // BTC_FATAL_HID_NSNIFF_BLK
    (197, 1),                // BTC_CRITICAL_HID_NSNIFF_BLK
    (198, 0),                // BTC_DYN_A2DP_TX_QUEUE_THOLD
    (199, 1),                // BTC_DYN_OPP_TX_QUEUE_THOLD
    (201, 10),               // MAX_UAPSD_CONSEC_SP
    (202, 50),               // MAX_UAPSD_CONSEC_RX_CNT
    (203, 50),               // MAX_UAPSD_CONSEC_TX_CNT
    (205, 500),              // MAX_UAPSD_CONSEC_TX_CNT_MEAS_WINDOW
    (204, 500),              // MAX_UAPSD_CONSEC_RX_CNT_MEAS_WINDOW
    (206, 0),                // MAX_PSPOLL_IN_WMM_UAPSD_PS_MODE
    (207, 10),               // MAX_UAPSD_INACTIVITY_INTERVALS
    (208, 1),                // ENABLE_DYNAMIC_WMMPS
    (209, 0),                // BURST_MODE_BE_TXOP_VALUE
    (210, 136),              // ENABLE_DYNAMIC_RA_START_RATE
    (211, 1),                // BTC_FAST_WLAN_CONN_PREF
    (212, 0),                // ENABLE_RTSCTS_HTVHT
    (213, 30000),            // BTC_STATIC_OPP_WLAN_IDLE_WLAN_LEN
    (214, 120000),           // BTC_STATIC_OPP_WLAN_IDLE_BT_LEN
    (215, 1000),             // LINK_FAIL_TX_CNT
    (216, 0),                // TOGGLE_ARP_BDRATES
    (217, 0),                // OPTIMIZE_CA_EVENT
    (218, 0),                // EXT_SCAN_CONC_MODE
    (219, 0),                // BAR_WAKEUP_HOST_DISABLE
    (220, 0),                // SAR_BOFFSET_CORRECTION_ENABLE
    (223, 5),                // BTC_DISABLE_WLAN_LINK_CRITICAL
    (224, 2),                // DISABLE_SCAN_DURING_SCO
    (222, 0),                // CONS_BCNMISS_COUNT
    (221, 0),                // UNITS_OF_BCN_WAIT_TIME
    (225, 0),                // TRIGGER_NULLFRAME_BEFORE_HB
    (226, 0),                // ENABLE_POWERSAVE_OFFLOAD
];

// ---------------------------------------------------------------------------
// Error & Header types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HalError {
    Truncated,
    UnexpectedMsgType { expected: u16, got: u16 },
    FirmwareStatus(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HalHeader {
    pub msg_type: u16,
    pub msg_version: u16,
    pub len: u32,
}

pub fn parse_header(buf: &[u8]) -> Result<HalHeader, HalError> {
    if buf.len() < HAL_HEADER_LEN {
        return Err(HalError::Truncated);
    }
    Ok(HalHeader {
        msg_type: le16(&buf[0..2]),
        msg_version: le16(&buf[2..4]),
        len: le32(&buf[4..8]),
    })
}

fn push_header(out: &mut Vec<u8>, msg_type: u16, msg_version: u16, total_len: usize) {
    out.extend_from_slice(&msg_type.to_le_bytes());
    out.extend_from_slice(&msg_version.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
}

fn patch_len(out: &mut [u8]) {
    let len = out.len() as u32;
    out[4..8].copy_from_slice(&len.to_le_bytes());
}

#[inline]
fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

#[inline]
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn push_cfg_tlv_u32(out: &mut Vec<u8>, id: u16, val: u32) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // len = sizeof(u32)
    out.extend_from_slice(&0u16.to_le_bytes()); // pad_bytes
    out.extend_from_slice(&0u16.to_le_bytes()); // reserve
    out.extend_from_slice(&val.to_le_bytes());
}

fn expect_header(buf: &[u8], expected_type: u16, min_len: usize) -> Result<HalHeader, HalError> {
    let hdr = parse_header(buf)?;
    if hdr.msg_type != expected_type {
        return Err(HalError::UnexpectedMsgType {
            expected: expected_type,
            got: hdr.msg_type,
        });
    }
    if buf.len() < min_len {
        return Err(HalError::Truncated);
    }
    Ok(hdr)
}

/// Generic parser for responses whose body begins with `u32 status` at offset 8.
pub fn parse_status_rsp(buf: &[u8], expected_type: u16) -> Result<(), HalError> {
    let _ = expect_header(buf, expected_type, 12)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// START / STOP / FEATURE_CAPS / UPDATE_CFG
// ---------------------------------------------------------------------------

/// Encode `WCN36XX_HAL_START_REQ` with the chip's default init CFG TLV table
/// plus any caller overrides (`smd.c:612-652`).
pub fn encode_start_req(chip: ChipVariant, extra_cfgs: &[(u16, u32)]) -> Vec<u8> {
    let base = match chip {
        ChipVariant::Wcn3680 => WCN3680_CFG_VALS,
        ChipVariant::Wcn3660 => WCN36XX_CFG_VALS,
    };
    let cfg_bytes = (base.len() + extra_cfgs.len()) * 12;
    let total = 16 + cfg_bytes;
    let mut out = Vec::with_capacity(total);
    push_header(&mut out, HAL_START_REQ, HAL_MSG_VERSION0, total);
    out.extend_from_slice(&(DriverType::Production as u32).to_le_bytes());
    out.extend_from_slice(&(cfg_bytes as u32).to_le_bytes());
    for &(id, val) in base {
        push_cfg_tlv_u32(&mut out, id, val);
    }
    for &(id, val) in extra_cfgs {
        push_cfg_tlv_u32(&mut out, id, val);
    }
    debug_assert_eq!(out.len(), total);
    out
}

/// Parsed `WCN36XX_HAL_START_RSP` (`144` bytes; note `u16 status` at offset 8!).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartRsp {
    pub status: u16,
    pub max_stations: u8,
    pub max_bssids: u8,
    /// `[major, minor, version, revision]`.
    pub api_version: [u8; 4],
    pub crm_version: [u8; 64],
    pub wlan_version: [u8; 64],
}

pub fn parse_start_rsp(buf: &[u8]) -> Result<StartRsp, HalError> {
    let _ = expect_header(buf, HAL_START_RSP, 144)?;
    let status = le16(&buf[8..10]);
    if status != 0 {
        return Err(HalError::FirmwareStatus(status as u32));
    }
    let mut crm = [0u8; 64];
    let mut wlan = [0u8; 64];
    crm.copy_from_slice(&buf[16..80]);
    wlan.copy_from_slice(&buf[80..144]);
    Ok(StartRsp {
        status,
        max_stations: buf[10],
        max_bssids: buf[11],
        // struct wcnss_wlan_version: { revision, version, minor, major }
        api_version: [buf[15], buf[14], buf[13], buf[12]],
        crm_version: crm,
        wlan_version: wlan,
    })
}

/// Encode `WCN36XX_HAL_STOP_REQ` (`12` bytes).
pub fn encode_stop_req(reason: StopType) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    push_header(&mut out, HAL_STOP_REQ, HAL_MSG_VERSION0, 12);
    out.extend_from_slice(&(reason as u32).to_le_bytes());
    out
}

/// Encode `WCN36XX_HAL_FEATURE_CAPS_EXCHANGE_REQ` (`24` bytes).
pub fn encode_feature_caps_req(chip: ChipVariant) -> Vec<u8> {
    let mut caps = [0u32; 4];
    let set_cap = |caps: &mut [u32; 4], cap: FeatureCap| {
        let bit = cap as usize;
        caps[bit / 32] |= 1u32 << (bit % 32);
    };
    set_cap(&mut caps, FeatureCap::StaPowersave);
    if chip == ChipVariant::Wcn3680 {
        set_cap(&mut caps, FeatureCap::Dot11ac);
        set_cap(&mut caps, FeatureCap::WlanCh144);
        set_cap(&mut caps, FeatureCap::AntennaDiversitySelection);
    }
    let mut out = Vec::with_capacity(24);
    push_header(&mut out, HAL_FEATURE_CAPS_EXCHANGE_REQ, HAL_MSG_VERSION0, 24);
    for w in caps {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeatureCapsRsp {
    pub feat_caps: [u32; 4],
}

impl FeatureCapsRsp {
    pub fn has_cap(&self, cap: FeatureCap) -> bool {
        let bit = cap as usize;
        (self.feat_caps[bit / 32] & (1u32 << (bit % 32))) != 0
    }
}

pub fn parse_feature_caps_rsp(buf: &[u8]) -> Result<FeatureCapsRsp, HalError> {
    let _ = expect_header(buf, HAL_FEATURE_CAPS_EXCHANGE_RSP, 24)?;
    Ok(FeatureCapsRsp {
        feat_caps: [
            le32(&buf[8..12]),
            le32(&buf[12..16]),
            le32(&buf[16..20]),
            le32(&buf[20..24]),
        ],
    })
}

/// Encode `WCN36XX_HAL_UPDATE_CFG_REQ` (`12 + 12*N` bytes).
pub fn encode_update_cfg_req(cfgs: &[(u16, u32)]) -> Vec<u8> {
    let cfg_bytes = cfgs.len() * 12;
    let total = 12 + cfg_bytes;
    let mut out = Vec::with_capacity(total);
    push_header(&mut out, HAL_UPDATE_CFG_REQ, HAL_MSG_VERSION0, total);
    out.extend_from_slice(&(cfg_bytes as u32).to_le_bytes());
    for &(id, val) in cfgs {
        push_cfg_tlv_u32(&mut out, id, val);
    }
    out
}

// ---------------------------------------------------------------------------
// ADD_STA_SELF / DEL_STA_SELF
// ---------------------------------------------------------------------------

/// Encode `WCN36XX_HAL_ADD_STA_SELF_REQ` (`18` bytes).
pub fn encode_add_sta_self_req(self_mac: [u8; 6]) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    push_header(&mut out, HAL_ADD_STA_SELF_REQ, HAL_MSG_VERSION0, 18);
    out.extend_from_slice(&self_mac);
    out.extend_from_slice(&0u32.to_le_bytes()); // status = 0
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddStaSelfRsp {
    pub self_sta_index: u8,
    pub dpu_index: u8,
    pub dpu_signature: u8,
}

pub fn parse_add_sta_self_rsp(buf: &[u8]) -> Result<AddStaSelfRsp, HalError> {
    let _ = expect_header(buf, HAL_ADD_STA_SELF_RSP, 15)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(AddStaSelfRsp {
        self_sta_index: buf[12],
        dpu_index: buf[13],
        dpu_signature: buf[14],
    })
}

/// Encode `WCN36XX_HAL_DEL_STA_SELF_REQ` (`14` bytes).
pub fn encode_del_sta_self_req(self_mac: [u8; 6]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    push_header(&mut out, HAL_DEL_STA_SELF_REQ, HAL_MSG_VERSION0, 14);
    out.extend_from_slice(&self_mac);
    out
}

pub fn parse_del_sta_self_rsp(buf: &[u8]) -> Result<[u8; 6], HalError> {
    let _ = expect_header(buf, HAL_DEL_STA_SELF_RSP, 18)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&buf[12..18]);
    Ok(mac)
}

// ---------------------------------------------------------------------------
// Scanning: INIT_SCAN / START_SCAN / END_SCAN / FINISH_SCAN
// ---------------------------------------------------------------------------

/// Encode `WCN36XX_HAL_INIT_SCAN_REQ` (`48` bytes).
pub fn encode_init_scan_req(mode: SysMode, active_bss_index: Option<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    push_header(&mut out, HAL_INIT_SCAN_REQ, HAL_MSG_VERSION0, 48);
    out.extend_from_slice(&(mode as u32).to_le_bytes()); // [8..12]
    out.extend_from_slice(&[0u8; 6]); // bssid [12..18]
    if let Some(bss_idx) = active_bss_index {
        out.push(1); // notify [18]
        out.push(2); // frame_type = null data [19]
        out.push(0); // frame_len [20]
        out.extend_from_slice(&[0u8; 24]); // mac_mgmt_hdr [21..45]
        out.extend_from_slice(&[bss_idx, 0, 1]); // scan_entry [45..48]
    } else {
        out.extend_from_slice(&[0u8; 30]); // notify..scan_entry [18..48]
    }
    debug_assert_eq!(out.len(), 48);
    out
}

/// Encode `WCN36XX_HAL_START_SCAN_REQ` (`9` bytes).
pub fn encode_start_scan_req(scan_channel: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    push_header(&mut out, HAL_START_SCAN_REQ, HAL_MSG_VERSION0, 9);
    out.push(scan_channel);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartScanRsp {
    pub start_tsf: [u32; 2],
    pub tx_mgmt_power: u8,
}

pub fn parse_start_scan_rsp(buf: &[u8]) -> Result<StartScanRsp, HalError> {
    let _ = expect_header(buf, HAL_START_SCAN_RSP, 21)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(StartScanRsp {
        start_tsf: [le32(&buf[12..16]), le32(&buf[16..20])],
        tx_mgmt_power: buf[20],
    })
}

/// Encode `WCN36XX_HAL_END_SCAN_REQ` (`9` bytes).
pub fn encode_end_scan_req(scan_channel: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    push_header(&mut out, HAL_END_SCAN_REQ, HAL_MSG_VERSION0, 9);
    out.push(scan_channel);
    out
}

/// Encode `WCN36XX_HAL_FINISH_SCAN_REQ` (`53` bytes).
pub fn encode_finish_scan_req(
    mode: SysMode,
    oper_channel: u8,
    active_bss_index: Option<u8>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(53);
    push_header(&mut out, HAL_FINISH_SCAN_REQ, HAL_MSG_VERSION0, 53);
    out.extend_from_slice(&(mode as u32).to_le_bytes()); // [8..12]
    out.push(oper_channel); // [12]
    out.extend_from_slice(&(PhyChanBondState::SingleCentered as u32).to_le_bytes()); // [13..17]
    out.extend_from_slice(&[0u8; 6]); // bssid [17..23]
    if let Some(bss_idx) = active_bss_index {
        out.push(1); // notify [23]
        out.push(2); // frame_type [24]
        out.push(0); // frame_length [25]
        out.extend_from_slice(&[0u8; 24]); // mac_mgmt_hdr [26..50]
        out.extend_from_slice(&[bss_idx, 0, 1]); // scan_entry [50..53]
    } else {
        out.extend_from_slice(&[0u8; 30]);
    }
    debug_assert_eq!(out.len(), 53);
    out
}

// ---------------------------------------------------------------------------
// Channel Switch / Join / Link State
// ---------------------------------------------------------------------------

/// Encode `WCN36XX_HAL_CH_SWITCH_REQ` (`28` bytes).
pub fn encode_switch_channel_req(
    channel: u8,
    self_mac: [u8; 6],
    bssid: [u8; 6],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(28);
    push_header(&mut out, HAL_CH_SWITCH_REQ, HAL_MSG_VERSION0, 28);
    out.push(channel); // [8]
    out.push(0); // local_power_constraint [9]
    out.extend_from_slice(&(PhyChanBondState::SingleCentered as u32).to_le_bytes()); // [10..14]
    out.push(0); // tx_mgmt_power [14] (matches Linux smd.c)
    out.push(0xbf); // max_tx_power [15] (WCN36XX_MAX_POWER)
    out.extend_from_slice(&self_mac); // [16..22]
    out.extend_from_slice(&bssid); // [22..28]
    debug_assert_eq!(out.len(), 28);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchChannelRsp {
    pub channel_number: u8,
    pub tx_mgmt_power: u8,
    pub bssid: [u8; 6],
}

pub fn parse_switch_channel_rsp(buf: &[u8]) -> Result<SwitchChannelRsp, HalError> {
    let _ = expect_header(buf, HAL_CH_SWITCH_RSP, 20)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    let mut bssid = [0u8; 6];
    bssid.copy_from_slice(&buf[14..20]);
    Ok(SwitchChannelRsp {
        channel_number: buf[12],
        tx_mgmt_power: buf[13],
        bssid,
    })
}

/// Encode `WCN36XX_HAL_JOIN_REQ` (`31` bytes).
pub fn encode_join_req(bssid: [u8; 6], self_mac: [u8; 6], channel: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(31);
    push_header(&mut out, HAL_JOIN_REQ, HAL_MSG_VERSION0, 31);
    out.extend_from_slice(&bssid); // [8..14]
    out.push(channel); // [14]
    out.extend_from_slice(&self_mac); // [15..21]
    out.push(0); // local_power_constraint [21]
    out.extend_from_slice(&(PhyChanBondState::SingleCentered as u32).to_le_bytes()); // [22..26]
    out.extend_from_slice(&(LinkState::PreAssoc as u32).to_le_bytes()); // [26..30]
    out.push(0xbf); // max_tx_power [30] (WCN36XX_MAX_POWER, matches Linux smd.c)
    debug_assert_eq!(out.len(), 31);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinRsp {
    pub tx_mgmt_power: u8,
}

pub fn parse_join_rsp(buf: &[u8]) -> Result<JoinRsp, HalError> {
    let _ = expect_header(buf, HAL_JOIN_RSP, 13)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(JoinRsp {
        tx_mgmt_power: buf[12],
    })
}

/// Encode `WCN36XX_HAL_SET_LINK_ST_REQ` (`24` bytes).
pub fn encode_set_link_st_req(
    bssid: [u8; 6],
    self_mac: [u8; 6],
    state: LinkState,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    push_header(&mut out, HAL_SET_LINK_ST_REQ, HAL_MSG_VERSION0, 24);
    out.extend_from_slice(&bssid); // [8..14]
    out.extend_from_slice(&(state as u32).to_le_bytes()); // [14..18]
    out.extend_from_slice(&self_mac); // [18..24]
    debug_assert_eq!(out.len(), 24);
    out
}

// ---------------------------------------------------------------------------
// Supported Rates, CONFIG_STA, CONFIG_BSS, POST_ASSOC
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupportedRates {
    pub op_rate_mode: StaRateMode,
    pub dsss_rates: [u16; 4],
    pub ofdm_rates: [u16; 8],
    pub legacy_rates: [u16; 3],
    pub enhanced_rate_bitmap: u32,
    pub supported_mcs_set: [u8; 16],
    pub rx_highest_data_rate: u16,
    pub vht_rx_mcs_map: u16,
    pub vht_rx_highest_data_rate: u16,
    pub vht_tx_mcs_map: u16,
    pub vht_tx_highest_data_rate: u16,
}

impl SupportedRates {
    /// Default rates matching `wcn36xx_set_default_rates` (2.4 GHz or 5 GHz).
    pub fn default_for_band(is_5ghz: bool) -> Self {
        let dsss = if is_5ghz {
            [0; 4]
        } else {
            [HW_RATE_1MBPS, HW_RATE_2MBPS, HW_RATE_5_5MBPS, HW_RATE_11MBPS]
        };
        let ofdm = [
            HW_RATE_6MBPS,
            HW_RATE_9MBPS,
            HW_RATE_12MBPS,
            HW_RATE_18MBPS,
            HW_RATE_24MBPS,
            HW_RATE_36MBPS,
            HW_RATE_48MBPS,
            HW_RATE_54MBPS,
        ];
        Self {
            op_rate_mode: if is_5ghz {
                StaRateMode::Dot11a
            } else {
                StaRateMode::Dot11bg
            },
            dsss_rates: dsss,
            ofdm_rates: ofdm,
            legacy_rates: [0; 3],
            enhanced_rate_bitmap: 0,
            supported_mcs_set: [0; 16],
            rx_highest_data_rate: 0,
            vht_rx_mcs_map: 0xffff,
            vht_rx_highest_data_rate: 0,
            vht_tx_mcs_map: 0xffff,
            vht_tx_highest_data_rate: 0,
        }
    }

    fn write_v0(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.op_rate_mode as u32).to_le_bytes());
        for r in self.dsss_rates {
            out.extend_from_slice(&r.to_le_bytes());
        }
        for r in self.ofdm_rates {
            out.extend_from_slice(&r.to_le_bytes());
        }
        for r in self.legacy_rates {
            out.extend_from_slice(&r.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved
        out.extend_from_slice(&self.enhanced_rate_bitmap.to_le_bytes());
        out.extend_from_slice(&self.supported_mcs_set);
        out.extend_from_slice(&self.rx_highest_data_rate.to_le_bytes());
    }

    fn write_v1(&self, out: &mut Vec<u8>) {
        self.write_v0(out);
        out.extend_from_slice(&self.vht_rx_mcs_map.to_le_bytes());
        out.extend_from_slice(&self.vht_rx_highest_data_rate.to_le_bytes());
        out.extend_from_slice(&self.vht_tx_mcs_map.to_le_bytes());
        out.extend_from_slice(&self.vht_tx_highest_data_rate.to_le_bytes());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigStaParams {
    pub bssid: [u8; 6],
    pub aid: u16,
    /// `0` = Self (used in STA mode!), `1` = Peer (AP mode).
    pub sta_type: u8,
    pub short_preamble_supported: bool,
    pub mac: [u8; 6],
    pub listen_interval: u16,
    pub wmm_enabled: bool,
    pub ht_capable: bool,
    pub encrypt_type: EncryptType,
    /// `0` = Add, `1` = Update.
    pub action: u8,
    pub sta_index: u8,
    pub bssid_index: u8,
    pub supported_rates: SupportedRates,
    pub vht_capable: bool,
}

impl ConfigStaParams {
    pub fn for_station(
        bssid: [u8; 6],
        self_mac: [u8; 6],
        aid: u16,
        self_sta_index: u8,
        bss_index: u8,
        encrypt_type: EncryptType,
        is_5ghz: bool,
        short_preamble: bool,
    ) -> Self {
        Self {
            bssid,
            aid,
            sta_type: 0, // Self (matches `smd.c:375`)
            short_preamble_supported: short_preamble,
            mac: self_mac,
            listen_interval: 5,
            wmm_enabled: false,
            ht_capable: false,
            encrypt_type,
            action: 0,
            sta_index: self_sta_index,
            bssid_index: bss_index,
            supported_rates: SupportedRates::default_for_band(is_5ghz),
            vht_capable: false,
        }
    }

    /// Serialize `struct wcn36xx_hal_config_sta_params` (v0, 105 bytes).
    fn write_v0(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&self.bssid); // 0..6
        out.extend_from_slice(&self.aid.to_le_bytes()); // 6..8
        out.push(self.sta_type); // 8
        out.push(u8::from(self.short_preamble_supported)); // 9
        out.extend_from_slice(&self.mac); // 10..16
        out.extend_from_slice(&self.listen_interval.to_le_bytes()); // 16..18
        out.push(u8::from(self.wmm_enabled)); // 18
        out.push(u8::from(self.ht_capable)); // 19
        out.push(0); // tx_channel_width_set 20
        out.push(0); // rifs_mode 21
        out.push(0); // lsig_txop_protection 22
        out.push(0); // max_ampdu_size 23
        out.push(0); // max_ampdu_density 24
        out.push(0); // max_amsdu_size 25
        out.push(0); // sgi_40mhz 26
        out.push(0); // sgi_20Mhz 27
        self.supported_rates.write_v0(out); // 28..86 (58 bytes)
        out.push(0); // rmf 86
        out.extend_from_slice(&(self.encrypt_type as u32).to_le_bytes()); // 87..91
        out.push(self.action); // 91
        out.push(0); // uapsd 92
        out.push(0); // max_sp_len 93
        out.push(0); // green_field_capable 94
        out.extend_from_slice(&(HtMimoState::Static as u32).to_le_bytes()); // 95..99
        out.push(0); // delayed_ba_support 99
        out.push(0); // max_ampdu_duration 100
        out.push(0); // dsss_cck_mode_40mhz 101
        out.push(self.sta_index); // 102
        out.push(self.bssid_index); // 103
        out.push(0); // p2p 104
        debug_assert_eq!(out.len() - start, 105);
    }

    /// Serialize `struct wcn36xx_hal_config_sta_params_v1` (116 bytes full V1).
    fn write_v1(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&self.bssid); // 0..6
        out.extend_from_slice(&self.aid.to_le_bytes()); // 6..8
        out.push(self.sta_type); // 8
        out.push(u8::from(self.short_preamble_supported)); // 9
        out.extend_from_slice(&self.mac); // 10..16
        out.extend_from_slice(&self.listen_interval.to_le_bytes()); // 16..18
        out.push(u8::from(self.wmm_enabled)); // 18
        out.push(u8::from(self.ht_capable)); // 19
        out.push(0); // tx_channel_width_set 20
        out.push(0); // rifs_mode 21
        out.push(0); // lsig_txop_protection 22
        out.push(0); // max_ampdu_size 23
        out.push(0); // max_ampdu_density 24
        out.push(0); // max_amsdu_size 25
        out.push(0); // sgi_40mhz 26
        out.push(0); // sgi_20Mhz 27
        out.push(0); // rmf 28
        out.extend_from_slice(&(self.encrypt_type as u32).to_le_bytes()); // 29..33
        out.push(self.action); // 33
        out.push(0); // uapsd 34
        out.push(0); // max_sp_len 35
        out.push(0); // green_field_capable 36
        out.extend_from_slice(&(HtMimoState::Static as u32).to_le_bytes()); // 37..41
        out.push(0); // delayed_ba_support 41
        out.push(0); // max_ampdu_duration 42
        out.push(0); // dsss_cck_mode_40mhz 43
        out.push(self.sta_index); // 44
        out.push(self.bssid_index); // 45
        out.push(0); // p2p 46
        out.push(0); // ldpc/bf/reserved bitfields 47 (aligns supported_rates to 48!)
        self.supported_rates.write_v1(out); // 48..114 (66 bytes)
        out.push(u8::from(self.vht_capable)); // 114
        out.push(0); // vht_tx_channel_width_set 115
        debug_assert_eq!(out.len() - start, 116);
    }
}

/// Encode `WCN36XX_HAL_CONFIG_STA_REQ` (124 bytes for WCN3680 V1; 114 bytes
/// for WCN3660 V1-NOVHT, matching `smd.c:1445-1471`).
pub fn encode_config_sta_req(chip: ChipVariant, params: &ConfigStaParams) -> Vec<u8> {
    let mut out = Vec::with_capacity(124);
    let version = match chip {
        ChipVariant::Wcn3680 => HAL_MSG_VERSION1,
        ChipVariant::Wcn3660 => HAL_MSG_VERSION0,
    };
    push_header(&mut out, HAL_CONFIG_STA_REQ, version, 124);
    params.write_v1(&mut out);
    debug_assert_eq!(out.len(), 124);
    if chip == ChipVariant::Wcn3660 {
        out.truncate(124 - DIFF_STA_PARAMS_V1_NOVHT);
        patch_len(&mut out);
    }
    out
}

/// Parsed `WCN36XX_HAL_CONFIG_STA_RSP` (`21` bytes) — critical for Pronto TX
/// hardware encryption (`sta_index`, `dpu_index`, `uc_ucast_sig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigStaRsp {
    pub sta_index: u8,
    pub bssid_index: u8,
    pub dpu_index: u8,
    pub bcast_dpu_index: u8,
    pub bcast_mgmt_dpu_idx: u8,
    pub uc_ucast_sig: u8,
    pub uc_bcast_sig: u8,
    pub uc_mgmt_sig: u8,
    pub p2p: u8,
}

pub fn parse_config_sta_rsp(buf: &[u8]) -> Result<ConfigStaRsp, HalError> {
    let _ = expect_header(buf, HAL_CONFIG_STA_RSP, 21)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(ConfigStaRsp {
        sta_index: buf[12],
        bssid_index: buf[13],
        dpu_index: buf[14],
        bcast_dpu_index: buf[15],
        bcast_mgmt_dpu_idx: buf[16],
        uc_ucast_sig: buf[17],
        uc_bcast_sig: buf[18],
        uc_mgmt_sig: buf[19],
        p2p: buf[20],
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigBssParams {
    pub bssid: [u8; 6],
    pub self_mac_addr: [u8; 6],
    pub bss_type: BssType,
    /// `0` = AP, `1` = STA.
    pub oper_mode: u8,
    pub nw_type: NwType,
    pub short_slot_time_supported: bool,
    pub beacon_interval: u16,
    pub dtim_period: u8,
    pub oper_channel: u8,
    pub ssid: Vec<u8>,
    /// `0` = Add (pre-assoc), `1` = Update (post-assoc / rekey).
    pub update: bool,
    pub rates: Vec<u8>,
    pub max_tx_power: i8,
    pub sta: ConfigStaParams,
}

impl ConfigBssParams {
    pub fn for_station(
        bssid: [u8; 6],
        self_mac: [u8; 6],
        ssid: &[u8],
        channel: u8,
        beacon_interval: u16,
        short_slot: bool,
        update: bool,
        sta: ConfigStaParams,
    ) -> Self {
        let is_5ghz = channel > 14;
        Self {
            bssid,
            self_mac_addr: self_mac,
            bss_type: BssType::Infrastructure,
            oper_mode: 1, // STA
            nw_type: if is_5ghz {
                NwType::Dot11a
            } else {
                NwType::Dot11g
            },
            short_slot_time_supported: short_slot,
            beacon_interval: if beacon_interval == 0 {
                100
            } else {
                beacon_interval
            },
            dtim_period: 1,
            oper_channel: channel,
            ssid: ssid[..ssid.len().min(32)].to_vec(),
            update,
            rates: Vec::new(),
            max_tx_power: 20,
            sta,
        }
    }

    fn write_ssid_and_middle(&self, out: &mut Vec<u8>) {
        // ssid: u8 length + [u8; 32] (33 bytes)
        let slen = self.ssid.len().min(32);
        out.push(slen as u8);
        let mut sbuf = [0u8; 32];
        sbuf[..slen].copy_from_slice(&self.ssid[..slen]);
        out.extend_from_slice(&sbuf);

        // action (1 byte)
        out.push(u8::from(self.update));

        // rateset: u8 num_rates + [u8; 12] (13 bytes)
        let rlen = self.rates.len().min(12);
        out.push(rlen as u8);
        let mut rbuf = [0u8; 12];
        rbuf[..rlen].copy_from_slice(&self.rates[..rlen]);
        out.extend_from_slice(&rbuf);

        out.push(u8::from(self.sta.ht_capable)); // ht
        out.push(0); // obss_prot_enabled
        out.push(0); // rmf
        out.extend_from_slice(&(HtOpMode::Pure as u32).to_le_bytes()); // ht_oper_mode
        out.push(0); // dual_cts_protection
        out.push(0); // max_probe_resp_retry_limit
        out.push(0); // hidden_ssid
        out.push(0); // proxy_probe_resp
        out.push(0); // edca_params_valid
        out.extend_from_slice(&[0u8; 16]); // acbe, acbk, acvi, acvo (4 * 4 bytes)
        out.push(0); // ext_set_sta_key_param_valid
        out.extend_from_slice(&[0u8; 240]); // ext_set_sta_key_param (240 bytes)
        out.push(0); // wcn36xx_hal_persona = WCN36XX_HAL_STA_MODE (0)
        out.push(0); // spectrum_mgt_enable
        out.push(0); // tx_mgmt_power (matches Linux smd.c)
        out.push(0xbf); // max_tx_power (WCN36XX_MAX_POWER)
    }

    fn write_prefix(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.bssid); // 0..6
        out.extend_from_slice(&self.self_mac_addr); // 6..12
        out.extend_from_slice(&(self.bss_type as u32).to_le_bytes()); // 12..16
        out.push(self.oper_mode); // 16
        out.extend_from_slice(&(self.nw_type as u32).to_le_bytes()); // 17..21
        out.push(u8::from(self.short_slot_time_supported)); // 21
        out.push(0); // lla_coexist 22
        out.push(0); // llb_coexist 23
        out.push(0); // llg_coexist 24
        out.push(0); // ht20_coexist 25
        out.push(0); // lln_non_gf_coexist 26
        out.push(0); // lsig_tx_op_protection_full_support 27
        out.push(0); // rifs_mode 28
        out.extend_from_slice(&self.beacon_interval.to_le_bytes()); // 29..31
        out.push(self.dtim_period); // 31
        out.push(0); // tx_channel_width_set 32
        out.push(self.oper_channel); // 33
        out.push(0); // ext_channel 34
        out.push(0); // reserved 35
    }

    /// Serialize `struct wcn36xx_hal_config_bss_params` (v0, 461 bytes).
    fn write_v0(&self, out: &mut Vec<u8>) {
        let start = out.len();
        self.write_prefix(out); // 36 bytes
        self.sta.write_v0(out); // 105 bytes
        self.write_ssid_and_middle(out); // 320 bytes
        debug_assert_eq!(out.len() - start, 461);
    }

    /// Serialize `struct wcn36xx_hal_config_bss_params_v1` (474 bytes full V1).
    fn write_v1(&self, out: &mut Vec<u8>) {
        let start = out.len();
        self.write_prefix(out); // 0..36 (36 bytes)
        self.write_ssid_and_middle(out); // 36..356 (320 bytes)
        self.sta.write_v1(out); // 356..472 (116 bytes)
        out.push(u8::from(self.sta.vht_capable)); // 472
        out.push(0); // vht_tx_channel_width_set 473
        debug_assert_eq!(out.len() - start, 474);
    }
}

/// Encode `WCN36XX_HAL_CONFIG_BSS_REQ` (482 bytes for WCN3680 V1; 470 bytes
/// for WCN3660 V1-NOVHT, matching `smd.c:1614-1734`).
pub fn encode_config_bss_req(chip: ChipVariant, params: &ConfigBssParams) -> Vec<u8> {
    let mut out = Vec::with_capacity(482);
    let version = match chip {
        ChipVariant::Wcn3680 => HAL_MSG_VERSION1,
        ChipVariant::Wcn3660 => HAL_MSG_VERSION0,
    };
    push_header(&mut out, HAL_CONFIG_BSS_REQ, version, 482);
    params.write_v1(&mut out);
    debug_assert_eq!(out.len(), 482);
    if chip == ChipVariant::Wcn3660 {
        out.truncate(482 - DIFF_BSS_PARAMS_V1_NOVHT);
        patch_len(&mut out);
    }
    out
}

/// Parsed `WCN36XX_HAL_CONFIG_BSS_RSP` (`29` bytes) — extracts the DPU/STA
/// indices and signatures required for Pronto hardware TX/RX encryption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigBssRsp {
    pub bss_index: u8,
    pub dpu_desc_index: u8,
    pub ucast_dpu_signature: u8,
    pub bcast_dpu_desc_indx: u8,
    pub bcast_dpu_signature: u8,
    pub mgmt_dpu_desc_index: u8,
    pub mgmt_dpu_signature: u8,
    pub bss_sta_index: u8,
    pub bss_self_sta_index: u8,
    pub bss_bcast_sta_idx: u8,
    pub mac: [u8; 6],
    pub tx_mgmt_power: i8,
}

pub fn parse_config_bss_rsp(buf: &[u8]) -> Result<ConfigBssRsp, HalError> {
    let _ = expect_header(buf, HAL_CONFIG_BSS_RSP, 29)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&buf[22..28]);
    Ok(ConfigBssRsp {
        bss_index: buf[12],
        dpu_desc_index: buf[13],
        ucast_dpu_signature: buf[14],
        bcast_dpu_desc_indx: buf[15],
        bcast_dpu_signature: buf[16],
        mgmt_dpu_desc_index: buf[17],
        mgmt_dpu_signature: buf[18],
        bss_sta_index: buf[19],
        bss_self_sta_index: buf[20],
        bss_bcast_sta_idx: buf[21],
        mac,
        tx_mgmt_power: buf[28] as i8,
    })
}

/// Encode `WCN36XX_HAL_POST_ASSOC_REQ` (`574` bytes, `struct post_assoc_req_msg`).
pub fn encode_post_assoc_req(sta: &ConfigStaParams, bss: &ConfigBssParams) -> Vec<u8> {
    let mut out = Vec::with_capacity(574);
    push_header(&mut out, HAL_POST_ASSOC_REQ, HAL_MSG_VERSION0, 574);
    sta.write_v0(&mut out); // 105 bytes
    bss.write_v0(&mut out); // 461 bytes
    debug_assert_eq!(out.len(), 574);
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostAssocRsp {
    pub sta: ConfigStaRsp,
    pub bss: ConfigBssRsp,
}

/// Parse `WCN36XX_HAL_POST_ASSOC_RSP` (`42` bytes: 8 header + 13 sta_rsp + 21 bss_rsp).
pub fn parse_post_assoc_rsp(buf: &[u8]) -> Result<PostAssocRsp, HalError> {
    let _ = expect_header(buf, HAL_POST_ASSOC_RSP, 42)?;
    let sta_status = le32(&buf[8..12]);
    if sta_status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(sta_status));
    }
    let bss_status = le32(&buf[21..25]);
    if bss_status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(bss_status));
    }
    let sta = ConfigStaRsp {
        sta_index: buf[12],
        bssid_index: buf[13],
        dpu_index: buf[14],
        bcast_dpu_index: buf[15],
        bcast_mgmt_dpu_idx: buf[16],
        uc_ucast_sig: buf[17],
        uc_bcast_sig: buf[18],
        uc_mgmt_sig: buf[19],
        p2p: buf[20],
    };
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&buf[35..41]);
    let bss = ConfigBssRsp {
        bss_index: buf[25],
        dpu_desc_index: buf[26],
        ucast_dpu_signature: buf[27],
        bcast_dpu_desc_indx: buf[28],
        bcast_dpu_signature: buf[29],
        mgmt_dpu_desc_index: buf[30],
        mgmt_dpu_signature: buf[31],
        bss_sta_index: buf[32],
        bss_self_sta_index: buf[33],
        bss_bcast_sta_idx: buf[34],
        mac,
        tx_mgmt_power: buf[41] as i8,
    };
    Ok(PostAssocRsp { sta, bss })
}

// ---------------------------------------------------------------------------
// Security keys: SET_STAKEY / SET_BSSKEY
// ---------------------------------------------------------------------------

fn write_hal_key_slot(
    out: &mut Vec<u8>,
    id: u8,
    unicast: bool,
    direction: KeyDirection,
    rsc: &[u8],
    key: &[u8],
) {
    out.push(id); // 0
    out.push(u8::from(unicast)); // 1
    out.extend_from_slice(&(direction as u32).to_le_bytes()); // 2..6
    let mut rsc_buf = [0u8; 16];
    let rlen = rsc.len().min(16);
    rsc_buf[..rlen].copy_from_slice(&rsc[..rlen]);
    out.extend_from_slice(&rsc_buf); // 6..22
    out.push(0); // pae_role = 0 (supplicant) 22
    let klen = key.len().min(32);
    out.extend_from_slice(&(klen as u16).to_le_bytes()); // 23..25
    let mut kbuf = [0u8; 32];
    kbuf[..klen].copy_from_slice(&key[..klen]);
    out.extend_from_slice(&kbuf); // 25..57
}

/// Encode `WCN36XX_HAL_SET_STAKEY_REQ` (`248` bytes, `smd.c:2007-2039`).
///
/// In STA mode, `sta_index` MUST be `bss_sta_index` from `CONFIG_BSS_RSP`.
pub fn encode_set_stakey_req(
    sta_index: u8,
    enc_type: EncryptType,
    key_idx: u8,
    key: &[u8],
    rsc: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(248);
    push_header(&mut out, HAL_SET_STAKEY_REQ, HAL_MSG_VERSION0, 248);
    out.extend_from_slice(&(sta_index as u16).to_le_bytes()); // [8..10]
    out.extend_from_slice(&(enc_type as u32).to_le_bytes()); // [10..14]
    out.extend_from_slice(&0u32.to_le_bytes()); // wep_type = STATIC [14..18]
    out.push(0); // def_wep_idx [18]
    write_hal_key_slot(&mut out, key_idx, true, KeyDirection::TxRx, rsc, key); // key[0] [19..76]
    out.extend_from_slice(&[0u8; 57 * 3]); // key[1..4] [76..247]
    out.push(1); // single_tid_rc = 1 [247]
    debug_assert_eq!(out.len(), 248);
    out
}

/// Encode `WCN36XX_HAL_SET_BSSKEY_REQ` (`243` bytes, `smd.c:2056-2078`).
pub fn encode_set_bsskey_req(
    bss_idx: u8,
    enc_type: EncryptType,
    key_idx: u8,
    key: &[u8],
    rsc: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(243);
    push_header(&mut out, HAL_SET_BSSKEY_REQ, HAL_MSG_VERSION0, 243);
    out.push(bss_idx); // [8]
    out.extend_from_slice(&(enc_type as u32).to_le_bytes()); // [9..13]
    out.push(1); // num_keys = 1 [13]
    write_hal_key_slot(&mut out, key_idx, false, KeyDirection::RxOnly, rsc, key); // keys[0] [14..71]
    out.extend_from_slice(&[0u8; 57 * 3]); // keys[1..4] [71..242]
    out.push(0); // single_tid_rc [242]
    debug_assert_eq!(out.len(), 243);
    out
}

/// Encode `WCN36XX_HAL_RMV_STAKEY_REQ` (`16` bytes, `smd.c:2095-2125`).
pub fn encode_rmv_stakey_req(
    sta_index: u8,
    enc_type: EncryptType,
    key_idx: u8,
    unicast: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    push_header(&mut out, HAL_RMV_STAKEY_REQ, HAL_MSG_VERSION0, 16);
    out.extend_from_slice(&(sta_index as u16).to_le_bytes()); // [8..10]
    out.extend_from_slice(&(enc_type as u32).to_le_bytes()); // [10..14]
    out.push(key_idx); // [14]
    out.push(u8::from(unicast)); // [15]
    debug_assert_eq!(out.len(), 16);
    out
}

/// Encode `WCN36XX_HAL_RMV_BSSKEY_REQ` (`18` bytes, `smd.c:2127-2156`).
pub fn encode_rmv_bsskey_req(
    bss_idx: u8,
    enc_type: EncryptType,
    key_idx: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(18);
    push_header(&mut out, HAL_RMV_BSSKEY_REQ, HAL_MSG_VERSION0, 18);
    out.push(bss_idx); // [8]
    out.extend_from_slice(&(enc_type as u32).to_le_bytes()); // [9..13]
    out.push(key_idx); // [13]
    out.extend_from_slice(&0u32.to_le_bytes()); // wep_type = STATIC [14..18]
    debug_assert_eq!(out.len(), 18);
    out
}

// ---------------------------------------------------------------------------
// Teardown: DELETE_STA / DELETE_BSS
// ---------------------------------------------------------------------------

/// Encode `WCN36XX_HAL_DELETE_STA_REQ` (`9` bytes).
pub fn encode_delete_sta_req(sta_index: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    push_header(&mut out, HAL_DELETE_STA_REQ, HAL_MSG_VERSION0, 9);
    out.push(sta_index);
    out
}

pub fn parse_delete_sta_rsp(buf: &[u8]) -> Result<u8, HalError> {
    let _ = expect_header(buf, HAL_DELETE_STA_RSP, 13)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(buf[12])
}

/// Encode `WCN36XX_HAL_DELETE_BSS_REQ` (`9` bytes).
pub fn encode_delete_bss_req(bss_index: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    push_header(&mut out, HAL_DELETE_BSS_REQ, HAL_MSG_VERSION0, 9);
    out.push(bss_index);
    out
}

pub fn parse_delete_bss_rsp(buf: &[u8]) -> Result<u8, HalError> {
    let _ = expect_header(buf, HAL_DELETE_BSS_RSP, 13)?;
    let status = le32(&buf[8..12]);
    if status != HAL_STATUS_SUCCESS {
        return Err(HalError::FirmwareStatus(status));
    }
    Ok(buf[12])
}

// ---------------------------------------------------------------------------
// Unsolicited Firmware Indications
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HalIndication {
    MissedBeacon { bss_index: u8 },
    DeleteStaContext {
        aid: u16,
        sta_id: u16,
        bssid: [u8; 6],
        addr2: [u8; 6],
        reason_code: u16,
    },
    OtaTxCompl { status: u32 },
    Coex,
    AvoidFreqRange,
    DelBa,
    PrintRegInfo,
    ScanOffload { ind_type: u32, channel_mhz: u32 },
    Other(u16),
}

pub fn is_indication(msg_type: u16) -> bool {
    matches!(
        msg_type,
        HAL_MISSED_BEACON_IND
            | HAL_DELETE_STA_CONTEXT_IND
            | HAL_COEX_IND
            | HAL_OTA_TX_COMPL_IND
            | HAL_DEL_BA_IND
            | HAL_SCAN_OFFLOAD_IND
            | HAL_AVOID_FREQ_RANGE_IND
            | HAL_PRINT_REG_INFO_IND
    )
}

pub fn parse_indication(buf: &[u8]) -> Result<HalIndication, HalError> {
    let hdr = parse_header(buf)?;
    match hdr.msg_type {
        HAL_MISSED_BEACON_IND => Ok(HalIndication::MissedBeacon {
            bss_index: buf.get(8).copied().unwrap_or(0),
        }),
        HAL_DELETE_STA_CONTEXT_IND => {
            if buf.len() < 26 {
                return Err(HalError::Truncated);
            }
            let mut bssid = [0u8; 6];
            let mut addr2 = [0u8; 6];
            bssid.copy_from_slice(&buf[12..18]);
            addr2.copy_from_slice(&buf[18..24]);
            Ok(HalIndication::DeleteStaContext {
                aid: le16(&buf[8..10]),
                sta_id: le16(&buf[10..12]),
                bssid,
                addr2,
                reason_code: le16(&buf[24..26]),
            })
        }
        HAL_OTA_TX_COMPL_IND => {
            if buf.len() < 12 {
                return Err(HalError::Truncated);
            }
            Ok(HalIndication::OtaTxCompl {
                status: le32(&buf[8..12]),
            })
        }
        HAL_COEX_IND => Ok(HalIndication::Coex),
        HAL_AVOID_FREQ_RANGE_IND => Ok(HalIndication::AvoidFreqRange),
        HAL_DEL_BA_IND => Ok(HalIndication::DelBa),
        HAL_PRINT_REG_INFO_IND => Ok(HalIndication::PrintRegInfo),
        HAL_SCAN_OFFLOAD_IND => {
            if buf.len() < 20 {
                return Err(HalError::Truncated);
            }
            Ok(HalIndication::ScanOffload {
                ind_type: le32(&buf[8..12]),
                channel_mhz: le32(&buf[12..16]),
            })
        }
        other => Ok(HalIndication::Other(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const OWN: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    const AP: [u8; 6] = [0x7e, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];

    #[test]
    fn exact_message_sizes_match_linux_hal_h() {
        let start3660 = encode_start_req(ChipVariant::Wcn3660, &[]);
        assert_eq!(start3660.len(), 16 + WCN36XX_CFG_VALS.len() * 12);
        assert_eq!(parse_header(&start3660).unwrap().len as usize, start3660.len());

        let start3680 = encode_start_req(ChipVariant::Wcn3680, &[]);
        assert_eq!(start3680.len(), 16 + WCN3680_CFG_VALS.len() * 12);
        assert_eq!(parse_header(&start3680).unwrap().len as usize, start3680.len());

        assert_eq!(encode_stop_req(StopType::RfKill).len(), 12);
        assert_eq!(encode_feature_caps_req(ChipVariant::Wcn3680).len(), 24);
        assert_eq!(encode_update_cfg_req(&[(18, 0), (215, 1000)]).len(), 12 + 24);
        assert_eq!(encode_add_sta_self_req(OWN).len(), 18);
        assert_eq!(encode_del_sta_self_req(OWN).len(), 14);
        assert_eq!(encode_init_scan_req(SysMode::Scan, None).len(), 48);
        assert_eq!(encode_start_scan_req(36).len(), 9);
        assert_eq!(encode_end_scan_req(36).len(), 9);
        assert_eq!(encode_finish_scan_req(SysMode::Scan, 1, None).len(), 53);
        assert_eq!(encode_switch_channel_req(36, OWN, AP).len(), 28);
        assert_eq!(encode_join_req(AP, OWN, 36).len(), 31);
        assert_eq!(encode_set_link_st_req(AP, OWN, LinkState::PreAssoc).len(), 24);

        let sta = ConfigStaParams::for_station(AP, OWN, 5, 1, 0, EncryptType::Ccmp, false, true);
        let req_sta_3680 = encode_config_sta_req(ChipVariant::Wcn3680, &sta);
        assert_eq!(req_sta_3680.len(), 124);
        assert_eq!(parse_header(&req_sta_3680).unwrap().msg_version, HAL_MSG_VERSION1);

        let req_sta_3660 = encode_config_sta_req(ChipVariant::Wcn3660, &sta);
        assert_eq!(req_sta_3660.len(), 114);
        assert_eq!(parse_header(&req_sta_3660).unwrap().msg_version, HAL_MSG_VERSION0);
        assert_eq!(parse_header(&req_sta_3660).unwrap().len, 114);

        let bss = ConfigBssParams::for_station(AP, OWN, b"TestNet", 6, 100, true, true, sta.clone());
        let req_bss_3680 = encode_config_bss_req(ChipVariant::Wcn3680, &bss);
        assert_eq!(req_bss_3680.len(), 482);
        assert_eq!(parse_header(&req_bss_3680).unwrap().msg_version, HAL_MSG_VERSION1);
        // Verify exact C-compiler offsets inside bss_params_v1 (+8 for header):
        // ssid at +36 -> offset 44; sta at +356 -> offset 364; vht_capable at +472 -> offset 480.
        assert_eq!(req_bss_3680[44], 7); // ssid.length
        assert_eq!(&req_bss_3680[45..52], b"TestNet");
        assert_eq!(&req_bss_3680[364..370], &AP); // sta.bssid
        assert_eq!(le16(&req_bss_3680[370..372]), 5); // sta.aid

        let req_bss_3660 = encode_config_bss_req(ChipVariant::Wcn3660, &bss);
        assert_eq!(req_bss_3660.len(), 470);
        assert_eq!(parse_header(&req_bss_3660).unwrap().msg_version, HAL_MSG_VERSION0);
        assert_eq!(parse_header(&req_bss_3660).unwrap().len, 470);

        assert_eq!(encode_post_assoc_req(&sta, &bss).len(), 574);
        assert_eq!(encode_set_stakey_req(2, EncryptType::Ccmp, 0, &[0xaa; 16], &[1, 2, 3, 4, 5, 6]).len(), 248);
        assert_eq!(encode_set_bsskey_req(0, EncryptType::Ccmp, 1, &[0xbb; 16], &[0; 6]).len(), 243);
        assert_eq!(encode_delete_sta_req(2).len(), 9);
        assert_eq!(encode_delete_bss_req(0).len(), 9);
    }

    #[test]
    fn config_bss_and_sta_rsp_extract_dpu_fields() {
        // CONFIG_BSS_RSP (29 bytes)
        let mut bss_rsp = vec![0u8; 29];
        bss_rsp[0..2].copy_from_slice(&HAL_CONFIG_BSS_RSP.to_le_bytes());
        bss_rsp[4..8].copy_from_slice(&29u32.to_le_bytes());
        bss_rsp[12] = 0; // bss_index
        bss_rsp[13] = 7; // dpu_desc_index
        bss_rsp[14] = 3; // ucast_dpu_signature
        bss_rsp[15] = 8; // bcast_dpu_desc_indx
        bss_rsp[16] = 4; // bcast_dpu_signature
        bss_rsp[17] = 9; // mgmt_dpu_desc_index
        bss_rsp[18] = 5; // mgmt_dpu_signature
        bss_rsp[19] = 2; // bss_sta_index
        bss_rsp[20] = 1; // bss_self_sta_index
        bss_rsp[21] = 3; // bss_bcast_sta_idx
        bss_rsp[22..28].copy_from_slice(&AP);
        bss_rsp[28] = 18;

        let parsed = parse_config_bss_rsp(&bss_rsp).unwrap();
        assert_eq!(parsed.bss_index, 0);
        assert_eq!(parsed.dpu_desc_index, 7);
        assert_eq!(parsed.ucast_dpu_signature, 3);
        assert_eq!(parsed.bcast_dpu_signature, 4);
        assert_eq!(parsed.mgmt_dpu_signature, 5);
        assert_eq!(parsed.bss_sta_index, 2);
        assert_eq!(parsed.mac, AP);

        // CONFIG_STA_RSP (21 bytes)
        let mut sta_rsp = vec![0u8; 21];
        sta_rsp[0..2].copy_from_slice(&HAL_CONFIG_STA_RSP.to_le_bytes());
        sta_rsp[4..8].copy_from_slice(&21u32.to_le_bytes());
        sta_rsp[12] = 1; // sta_index
        sta_rsp[13] = 0; // bssid_index
        sta_rsp[14] = 6; // dpu_index
        sta_rsp[17] = 5; // uc_ucast_sig
        sta_rsp[18] = 4; // uc_bcast_sig
        sta_rsp[19] = 2; // uc_mgmt_sig

        let s = parse_config_sta_rsp(&sta_rsp).unwrap();
        assert_eq!(s.sta_index, 1);
        assert_eq!(s.dpu_index, 6);
        assert_eq!(s.uc_ucast_sig, 5);
    }

    #[test]
    fn start_rsp_parses_u16_status_and_fw_version() {
        let mut rsp = vec![0u8; 144];
        rsp[0..2].copy_from_slice(&HAL_START_RSP.to_le_bytes());
        rsp[4..8].copy_from_slice(&144u32.to_le_bytes());
        rsp[8..10].copy_from_slice(&0u16.to_le_bytes()); // status=0
        rsp[10] = 12; // stations
        rsp[11] = 2; // bssids
        // revision=2, version=1, minor=5, major=1 -> [1, 5, 1, 2]
        rsp[12] = 2;
        rsp[13] = 1;
        rsp[14] = 5;
        rsp[15] = 1;
        rsp[16..24].copy_from_slice(b"CNSS-PR3");

        let parsed = parse_start_rsp(&rsp).unwrap();
        assert_eq!(parsed.max_stations, 12);
        assert_eq!(parsed.max_bssids, 2);
        assert_eq!(parsed.api_version, [1, 5, 1, 2]);
        assert_eq!(&parsed.crm_version[..8], b"CNSS-PR3");
    }

    #[test]
    fn feature_caps_sets_expected_bits() {
        let req3680 = encode_feature_caps_req(ChipVariant::Wcn3680);
        let mut rsp = req3680.clone();
        rsp[0..2].copy_from_slice(&HAL_FEATURE_CAPS_EXCHANGE_RSP.to_le_bytes());
        let caps = parse_feature_caps_rsp(&rsp).unwrap();
        assert!(caps.has_cap(FeatureCap::StaPowersave));
        assert!(caps.has_cap(FeatureCap::Dot11ac));
        assert!(caps.has_cap(FeatureCap::WlanCh144));
        assert!(caps.has_cap(FeatureCap::AntennaDiversitySelection));
    }
}
