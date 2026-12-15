// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm Hexagon ADSP APR audio + Listen Sound Model (LSM) codecs and
//! `msm_dig_codec` (`0x0c0f_0000`) DMIC0 register programmer for Fossil Gen 6 (`hoki`).
//!
//! Covers:
//! - APR v0/v1 packet framing (`Q6CORE`, `Q6AFE`, `Q6ASM`, `Q6ADM`, `Q6LSM`)
//! - `AFE_PORT_ID_TERTIARY_MI2S_TX` (`0x1005`) + internal digital codec MCLK (`9.6 MHz`)
//! - `msm_dig_codec` (`msm8916-wcd-digital.c`) DMIC0 + DEC1 capture setup
//! - `Q6ASM` + `Q6ADM` 16 kHz / 16-bit mono PCM capture stream (`ADDRESS_UPPER = 0`)
//! - `Q6LSM` (`APR_SVC_LSM = 11`) Listen Sound Model low-power voice-wake probe
//! - Real-time PCM RMS / dBFS / peak / 16-bar meter / voice-activity wake detector

extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;

pub const APR_HDR_BYTES: usize = 20;
pub const APR_DOMAIN_ADSP: u8 = 4;
pub const APR_DOMAIN_APPS: u8 = 5;

pub const APR_SVC_CORE: u8 = 3;
pub const APR_SVC_AFE: u8 = 4;
pub const APR_SVC_ASM: u8 = 7;
pub const APR_SVC_ADM: u8 = 8;
pub const APR_SVC_LSM: u8 = 11;

pub const APR_BASIC_RSP_RESULT: u32 = 0x0001_10e8;
pub const APR_RSP_ACCEPTED: u32 = 0x0001_00be;

// Q6CORE
pub const AVCS_CMD_GET_STATE: u32 = 0x0001_290c;
pub const AVCS_CMDRSP_GET_STATE: u32 = 0x0001_290d;

// Q6AFE (Tertiary MI2S TX = internal msm_dig_codec DMIC0; Quaternary MI2S RX = NXP TFA9897 speaker;
// SLIMBUS_7_RX/TX = WCN3990 Bluetooth eSCO audio)
pub const AFE_PORT_TERTIARY_MI2S_TX: u16 = 0x1005;
pub const AFE_PORT_QUATERNARY_MI2S_RX: u16 = 0x1006;
pub const AFE_PORT_SLIMBUS_7_RX: u16 = 0x400e;
pub const AFE_PORT_SLIMBUS_7_TX: u16 = 0x400f;
pub const AFE_PORT_CMD_DEVICE_START: u32 = 0x0001_00e5;
pub const AFE_PORT_CMD_DEVICE_STOP: u32 = 0x0001_00e6;
pub const AFE_PORT_CMD_SET_PARAM_V2: u32 = 0x0001_00ef;
pub const AFE_SVC_CMD_SET_PARAM: u32 = 0x0001_00f3;
pub const AFE_MODULE_AUDIO_DEV_INTERFACE: u32 = 0x0001_020c;
pub const AFE_PARAM_ID_I2S_CONFIG: u32 = 0x0001_020d;
pub const AFE_PARAM_ID_SLIMBUS_CONFIG: u32 = 0x0001_0212;
pub const AFE_SLIMBUS_DEVICE_1: u16 = 0;
pub const AFE_SLIMBUS_DEVICE_2: u16 = 1;
pub const AFE_PARAM_ID_LPAIF_CLK_CONFIG: u32 = 0x0001_0238;
pub const AFE_PARAM_ID_INT_DIGITAL_CDC_CLK_CONFIG: u32 = 0x0001_0239;
pub const AFE_MODULE_CLOCK_SET: u32 = 0x0001_028f;
pub const AFE_PARAM_ID_CLOCK_SET: u32 = 0x0001_0290;
pub const LPASS_CLK_ID_INTERNAL_DIGITAL_CODEC_CORE: u32 = 0x0303;
pub const LPASS_CLK_ID_TER_MI2S_IBIT: u32 = 0x0104;
pub const LPASS_CLK_ID_QUAD_MI2S_IBIT: u32 = 0x0106;
pub const LPASS_CLK_ATTRIBUTE_COUPLE_NO: u16 = 0x0001;

// Q6ASM / Q6ADM
pub const ASM_PORT: u16 = 0x0101;       // session 1, stream 1 (DMIC0 capture)
pub const ASM_RX_PORT: u16 = 0x0201;    // session 2, stream 1 (TFA9897 speaker playback)
pub const ASM_BT_TX_PORT: u16 = 0x0301; // session 3, stream 1 (BT headset SLIMBUS_7_TX capture)
pub const ASM_BT_RX_PORT: u16 = 0x0401; // session 4, stream 1 (BT headset SLIMBUS_7_RX playback)
pub const ASM_CMD_SHARED_MEM_MAP_REGIONS: u32 = 0x0001_0d92;
pub const ASM_CMDRSP_SHARED_MEM_MAP_REGIONS: u32 = 0x0001_0d93;
pub const ASM_CMD_SHARED_MEM_UNMAP_REGIONS: u32 = 0x0001_0d94;
pub const ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2: u32 = 0x0001_0d98;
pub const ASM_DATA_EVENT_WRITE_DONE_V2: u32 = 0x0001_0d99;
pub const ASM_STREAM_CMD_OPEN_WRITE_V3: u32 = 0x0001_0db3;
pub const ASM_STREAM_CMD_OPEN_READ_V3: u32 = 0x0001_0db4;
pub const ASM_STREAM_CMD_SET_ENCDEC_PARAM: u32 = 0x0001_0c10;
pub const ASM_SESSION_CMD_RUN_V2: u32 = 0x0001_0daa;
pub const ASM_DATA_CMD_WRITE_V2: u32 = 0x0001_0dab;
pub const ASM_DATA_CMD_READ_V2: u32 = 0x0001_0dac;
pub const ASM_DATA_EVENT_READ_DONE_V2: u32 = 0x0001_0d9a;
pub const ASM_STREAM_CMD_CLOSE: u32 = 0x0001_0bcd;
pub const ADM_CMD_DEVICE_OPEN_V5: u32 = 0x0001_0326;
pub const ADM_CMDRSP_DEVICE_OPEN_V5: u32 = 0x0001_0329;
pub const ADM_CMD_DEVICE_CLOSE_V5: u32 = 0x0001_0327;
pub const ADM_CMD_MATRIX_MAP_ROUTINGS_V5: u32 = 0x0001_0325;

// Q6LSM (Listen Sound Model — always-on low-power voice wake on Hexagon ADSP)
pub const LSM_PORT: u16 = 0x0001; // session 1
pub const LSM_SESSION_CMD_OPEN_TX: u32 = 0x0001_2a82;
pub const LSM_SESSION_CMD_OPEN_TX_V2: u32 = 0x0001_2a8b;
pub const LSM_SESSION_CMD_CLOSE: u32 = 0x0001_2a84;

// Capture parameters: 16 kHz, 16-bit mono PCM, 20 ms period = 320 samples = 640 bytes.
pub const SAMPLE_RATE: u32 = 16_000;
pub const PERIOD_SAMPLES: usize = 320;
pub const PERIOD_BYTES: usize = PERIOD_SAMPLES * 2;

// msm_dig_codec (`0x0c0f_0000`, msm8916-wcd-digital.c) register offsets.
pub const CDC_CLK_TX_RESET_B1_CTL: u64 = 0x004;
pub const CDC_CLK_DMIC_B1_CTL: u64 = 0x008;
pub const CDC_CLK_TX_I2S_CTL: u64 = 0x010;
pub const CDC_CLK_OTHR_RESET_B1_CTL: u64 = 0x014;
pub const CDC_CLK_TX_CLK_EN_B1_CTL: u64 = 0x018;
pub const CDC_CLK_MCLK_CTL: u64 = 0x024;
pub const CDC_CONN_TX_B1_CTL: u64 = 0x1a0;
pub const CDC_TX1_VOL_CTL_GAIN: u64 = 0x284;
pub const CDC_TX1_VOL_CTL_CFG: u64 = 0x288;
pub const CDC_TX1_MUX_CTL: u64 = 0x28c;
pub const CDC_TX1_CLK_FS_CTL: u64 = 0x290;
pub const CDC_TX1_DMIC_CTL: u64 = 0x294;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AprHeader {
    pub hdr_bytes: usize,
    pub msg_type: u8,
    pub src_svc: u8,
    pub src_domain: u8,
    pub src_port: u16,
    pub dst_svc: u8,
    pub dst_domain: u8,
    pub dst_port: u16,
    pub token: u32,
    pub opcode: u32,
}

impl AprHeader {
    pub fn parse(pkt: &[u8]) -> Option<Self> {
        if pkt.len() < APR_HDR_BYTES {
            return None;
        }
        let field = u16::from_le_bytes([pkt[0], pkt[1]]);
        let hdr_bytes = (((field >> 4) & 0xf) as usize) * 4;
        let pkt_size = u16::from_le_bytes([pkt[2], pkt[3]]) as usize;
        if hdr_bytes < APR_HDR_BYTES || hdr_bytes > pkt.len() || pkt_size > pkt.len() {
            return None;
        }
        Some(Self {
            hdr_bytes,
            msg_type: ((field >> 8) & 3) as u8,
            src_svc: pkt[4],
            src_domain: pkt[5],
            src_port: u16::from_le_bytes([pkt[6], pkt[7]]),
            dst_svc: pkt[8],
            dst_domain: pkt[9],
            dst_port: u16::from_le_bytes([pkt[10], pkt[11]]),
            token: u32::from_le_bytes(pkt[12..16].try_into().ok()?),
            opcode: u32::from_le_bytes(pkt[16..20].try_into().ok()?),
        })
    }

    pub fn payload<'a>(&self, pkt: &'a [u8]) -> &'a [u8] {
        &pkt[self.hdr_bytes..]
    }
}

pub fn build_apr_cmd(
    svc: u8,
    src_port: u16,
    dst_port: u16,
    token: u32,
    opcode: u32,
    payload: &[u8],
) -> Vec<u8> {
    let total = APR_HDR_BYTES + payload.len();
    let mut pkt = vec![0u8; total];
    // SEQ_CMD (2 << 8) | hdr_words=5 (5 << 4) | ver=0 -> 0x0250
    pkt[0..2].copy_from_slice(&0x0250u16.to_le_bytes());
    pkt[2..4].copy_from_slice(&(total as u16).to_le_bytes());
    pkt[4] = svc;
    pkt[5] = APR_DOMAIN_APPS;
    pkt[6..8].copy_from_slice(&src_port.to_le_bytes());
    pkt[8] = svc;
    pkt[9] = APR_DOMAIN_ADSP;
    pkt[10..12].copy_from_slice(&dst_port.to_le_bytes());
    pkt[12..16].copy_from_slice(&token.to_le_bytes());
    pkt[16..20].copy_from_slice(&opcode.to_le_bytes());
    pkt[APR_HDR_BYTES..].copy_from_slice(payload);
    pkt
}

pub fn cmd_core_get_state(token: u32) -> Vec<u8> {
    build_apr_cmd(APR_SVC_CORE, 0, 0, token, AVCS_CMD_GET_STATE, &[])
}

/// Enable internal digital codec core clock (9.6 MHz) or Tertiary MI2S bitclock
/// via `AFE_SVC_CMD_SET_PARAM` + `AFE_MODULE_CLOCK_SET` / `AFE_PARAM_ID_CLOCK_SET`.
pub fn cmd_afe_clock_set(token: u32, _port: u16, clk_id: u32, freq_hz: u32, enable: bool) -> Vec<u8> {
    // afe_svc_cmd_set_param (16B) + afe_port_param_data_v2 (12B) + afe_clk_set (20B) = 48 bytes
    let mut b = [0u8; 48];
    b[0..4].copy_from_slice(&32u32.to_le_bytes()); // payload_size = 12 + 20
    b[16..20].copy_from_slice(&AFE_MODULE_CLOCK_SET.to_le_bytes());
    b[20..24].copy_from_slice(&AFE_PARAM_ID_CLOCK_SET.to_le_bytes());
    b[24..26].copy_from_slice(&20u16.to_le_bytes());
    // afe_clk_set (api_ver=1, clk_id, clk_freq_in_hz, clk_attri=COUPLE_NO=1, clk_root=0, enable)
    b[28..32].copy_from_slice(&1u32.to_le_bytes());
    b[32..36].copy_from_slice(&clk_id.to_le_bytes());
    b[36..40].copy_from_slice(&freq_hz.to_le_bytes());
    b[40..42].copy_from_slice(&LPASS_CLK_ATTRIBUTE_COUPLE_NO.to_le_bytes());
    b[42..44].copy_from_slice(&0u16.to_le_bytes());
    b[44..48].copy_from_slice(&u32::from(enable).to_le_bytes());
    build_apr_cmd(APR_SVC_AFE, 0, 0, token, AFE_SVC_CMD_SET_PARAM, &b)
}

/// Legacy digital codec core clock fallback (`AFE_PARAM_ID_INT_DIGITAL_CDC_CLK_CONFIG`).
pub fn cmd_afe_dig_cdc_clk(token: u32, port: u16, freq_hz: u32) -> Vec<u8> {
    // afe_port_cmd_set_param_v2 (16B) + param_data_v2 (12B) + afe_digital_clk_cfg (12B) = 40 bytes
    let mut b = [0u8; 40];
    b[0..2].copy_from_slice(&port.to_le_bytes());
    b[2..4].copy_from_slice(&24u16.to_le_bytes());
    b[16..20].copy_from_slice(&AFE_MODULE_AUDIO_DEV_INTERFACE.to_le_bytes());
    b[20..24].copy_from_slice(&AFE_PARAM_ID_INT_DIGITAL_CDC_CLK_CONFIG.to_le_bytes());
    b[24..26].copy_from_slice(&12u16.to_le_bytes());
    b[28..32].copy_from_slice(&1u32.to_le_bytes()); // i2s_cfg_minor_version = 1
    b[32..36].copy_from_slice(&freq_hz.to_le_bytes());
    b[36..38].copy_from_slice(&0u16.to_le_bytes()); // clk_root = default
    build_apr_cmd(APR_SVC_AFE, 0, 0, token, AFE_PORT_CMD_SET_PARAM_V2, &b)
}

/// Configure Tertiary MI2S TX (internal `msm_dig_codec` DMIC0 path) for 16 kHz / 16-bit mono.
pub fn cmd_afe_i2s_config(token: u32, port: u16, rate: u32) -> Vec<u8> {
    let mut b = [0u8; 48];
    b[0..2].copy_from_slice(&port.to_le_bytes());
    b[2..4].copy_from_slice(&32u16.to_le_bytes());
    b[16..20].copy_from_slice(&AFE_MODULE_AUDIO_DEV_INTERFACE.to_le_bytes());
    b[20..24].copy_from_slice(&AFE_PARAM_ID_I2S_CONFIG.to_le_bytes());
    b[24..26].copy_from_slice(&20u16.to_le_bytes());
    b[28..32].copy_from_slice(&1u32.to_le_bytes()); // api_version = 1
    b[32..34].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[34..36].copy_from_slice(&1u16.to_le_bytes()); // SD0 (channel_mode = SD0)
    b[36..38].copy_from_slice(&0u16.to_le_bytes()); // mono = 0
    b[38..40].copy_from_slice(&1u16.to_le_bytes()); // internal WS (CPU master)
    b[40..44].copy_from_slice(&rate.to_le_bytes());
    build_apr_cmd(APR_SVC_AFE, 0, 0, token, AFE_PORT_CMD_SET_PARAM_V2, &b)
}

/// Configure a Q6AFE SLIMbus port (`SLIMBUS_7_RX` 0x400E or `SLIMBUS_7_TX` 0x400F) for mono 16-bit
/// PCM on `shared_ch` (157 RX / 161 TX) at `rate` (8000 Hz CVSD or 16000 Hz mSBC).
pub fn cmd_afe_slimbus_config(
    token: u32,
    port: u16,
    dev_id: u16,
    shared_ch: u8,
    rate: u32,
) -> Vec<u8> {
    // afe_port_cmd_set_param_v2 (16B) + param_data_v2 (12B) + afe_param_id_slimbus_cfg (24B) = 52B
    let mut b = [0u8; 52];
    b[0..2].copy_from_slice(&port.to_le_bytes());
    b[2..4].copy_from_slice(&36u16.to_le_bytes());
    b[16..20].copy_from_slice(&AFE_MODULE_AUDIO_DEV_INTERFACE.to_le_bytes());
    b[20..24].copy_from_slice(&AFE_PARAM_ID_SLIMBUS_CONFIG.to_le_bytes());
    b[24..26].copy_from_slice(&24u16.to_le_bytes());
    b[28..32].copy_from_slice(&1u32.to_le_bytes()); // api_version = 1
    b[32..34].copy_from_slice(&dev_id.to_le_bytes()); // AFE_SLIMBUS_DEVICE_1 (0) or _2 (1)
    b[34..36].copy_from_slice(&16u16.to_le_bytes()); // bit_width = 16
    b[36..38].copy_from_slice(&0u16.to_le_bytes()); // data_format = 0 (NOT_INDICATED / linear PCM)
    b[38..40].copy_from_slice(&1u16.to_le_bytes()); // num_channels = 1
    b[40] = shared_ch; // shared_ch_mapping[0]
    b[48..52].copy_from_slice(&rate.to_le_bytes());
    build_apr_cmd(APR_SVC_AFE, 0, 0, token, AFE_PORT_CMD_SET_PARAM_V2, &b)
}

pub fn cmd_afe_device_run(token: u32, port: u16, start: bool) -> Vec<u8> {
    let mut b = [0u8; 4];
    b[0..2].copy_from_slice(&port.to_le_bytes());
    build_apr_cmd(
        APR_SVC_AFE,
        0,
        0,
        token,
        if start { AFE_PORT_CMD_DEVICE_START } else { AFE_PORT_CMD_DEVICE_STOP },
        &b,
    )
}

pub fn cmd_asm_map_region(token: u32, phys_addr: u32, size: u32) -> Vec<u8> {
    let mut b = [0u8; 20];
    b[0..2].copy_from_slice(&3u16.to_le_bytes()); // ASM_MEMORY_MAP_SHMEM8_4K_POOL
    b[2..4].copy_from_slice(&1u16.to_le_bytes()); // num_regions = 1
    b[8..12].copy_from_slice(&phys_addr.to_le_bytes());
    b[12..16].copy_from_slice(&0u32.to_le_bytes()); // SDM429W physical addr upper = 0
    b[16..20].copy_from_slice(&size.to_le_bytes());
    build_apr_cmd(APR_SVC_ASM, 0, 0, token, ASM_CMD_SHARED_MEM_MAP_REGIONS, &b)
}

pub fn cmd_asm_unmap_region(token: u32, handle: u32) -> Vec<u8> {
    build_apr_cmd(APR_SVC_ASM, 0, 0, token, ASM_CMD_SHARED_MEM_UNMAP_REGIONS, &handle.to_le_bytes())
}

pub fn cmd_asm_open_read(token: u32) -> Vec<u8> {
    cmd_asm_open_read_port(ASM_PORT, token)
}

pub fn cmd_asm_open_read_port(asm_port: u16, token: u32) -> Vec<u8> {
    let mut b = [0u8; 20];
    b[8..12].copy_from_slice(&0x0001_0c68u32.to_le_bytes()); // ASM_STREAM_POSTPROC_TOPO_ID_NONE (preprocopo_id)
    b[12..16].copy_from_slice(&0x0001_0da5u32.to_le_bytes()); // ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2 (enc_cfg_id)
    b[16..18].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_STREAM_CMD_OPEN_READ_V3, &b)
}

pub fn cmd_asm_set_encoder(token: u32, rate: u32) -> Vec<u8> {
    cmd_asm_set_encoder_port(ASM_PORT, token, rate)
}

pub fn cmd_asm_set_encoder_port(asm_port: u16, token: u32, rate: u32) -> Vec<u8> {
    let mut b = [0u8; 36];
    b[0..4].copy_from_slice(&0x0001_0da3u32.to_le_bytes()); // ASM_PARAM_ID_ENCDEC_ENC_CFG_BLK_V2
    b[4..8].copy_from_slice(&28u32.to_le_bytes());
    b[12..16].copy_from_slice(&20u32.to_le_bytes());
    b[16..18].copy_from_slice(&1u16.to_le_bytes()); // 1 channel (mono)
    b[18..20].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[20..24].copy_from_slice(&rate.to_le_bytes());
    b[24] = 1; // signed little-endian
    b[28] = 3; // PCM_CHANNEL_FC
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_STREAM_CMD_SET_ENCDEC_PARAM, &b)
}

pub fn cmd_asm_run(token: u32) -> Vec<u8> {
    cmd_asm_run_port(ASM_PORT, token)
}

pub fn cmd_asm_run_port(asm_port: u16, token: u32) -> Vec<u8> {
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_SESSION_CMD_RUN_V2, &[0u8; 12])
}

pub fn cmd_asm_read(token: u32, phys_addr: u32, map_handle: u32, len: u32, seq: u32) -> Vec<u8> {
    cmd_asm_read_port(ASM_PORT, token, phys_addr, map_handle, len, seq)
}

pub fn cmd_asm_read_port(
    asm_port: u16,
    token: u32,
    phys_addr: u32,
    map_handle: u32,
    len: u32,
    seq: u32,
) -> Vec<u8> {
    let mut b = [0u8; 20];
    b[0..4].copy_from_slice(&phys_addr.to_le_bytes());
    b[4..8].copy_from_slice(&0u32.to_le_bytes());
    b[8..12].copy_from_slice(&map_handle.to_le_bytes());
    b[12..16].copy_from_slice(&len.to_le_bytes());
    b[16..20].copy_from_slice(&seq.to_le_bytes());
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_DATA_CMD_READ_V2, &b)
}

pub fn cmd_asm_close(token: u32) -> Vec<u8> {
    cmd_asm_close_port(ASM_PORT, token)
}

pub fn cmd_asm_close_port(asm_port: u16, token: u32) -> Vec<u8> {
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_STREAM_CMD_CLOSE, &[])
}

pub fn cmd_asm_open_write(token: u32) -> Vec<u8> {
    cmd_asm_open_write_port(ASM_RX_PORT, token)
}

pub fn cmd_asm_open_write_port(asm_port: u16, token: u32) -> Vec<u8> {
    // struct asm_stream_cmd_open_write_v3 { u32 mode_flags; u16 sink_ep; u16 bps; u32 popp_id; u32 dec_fmt_id; }
    let mut b = [0u8; 16];
    b[6..8].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[8..12].copy_from_slice(&0x0001_0c68u32.to_le_bytes()); // ASM_NULL_POPP_TOPOLOGY
    b[12..16].copy_from_slice(&0x0001_0da5u32.to_le_bytes()); // ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_STREAM_CMD_OPEN_WRITE_V3, &b)
}

pub fn cmd_asm_media_fmt_pcm(token: u32, rate: u32) -> Vec<u8> {
    cmd_asm_media_fmt_pcm_port(ASM_RX_PORT, token, rate)
}

pub fn cmd_asm_media_fmt_pcm_port(asm_port: u16, token: u32, rate: u32) -> Vec<u8> {
    // struct asm_multi_channel_pcm_fmt_blk_v2: 4B fmt_blk_size (20) + 20B pcm_fmt = 24 bytes
    let mut b = [0u8; 24];
    b[0..4].copy_from_slice(&20u32.to_le_bytes());
    b[4..6].copy_from_slice(&1u16.to_le_bytes()); // 1 channel (mono -> L+R duplicated by AFE/TFA left)
    b[6..8].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[8..12].copy_from_slice(&rate.to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes()); // signed LE
    b[16] = 3; // PCM_CHANNEL_FC
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2, &b)
}

pub fn cmd_asm_run_rx(token: u32) -> Vec<u8> {
    cmd_asm_run_port(ASM_RX_PORT, token)
}

pub fn cmd_asm_write(token: u32, phys_addr: u32, map_handle: u32, len: u32, seq: u32) -> Vec<u8> {
    cmd_asm_write_port(ASM_RX_PORT, token, phys_addr, map_handle, len, seq)
}

pub fn cmd_asm_write_port(
    asm_port: u16,
    token: u32,
    phys_addr: u32,
    map_handle: u32,
    len: u32,
    seq: u32,
) -> Vec<u8> {
    cmd_asm_write_port_flags(asm_port, token, phys_addr, map_handle, len, seq, 0x0000_0010)
}

/// Streaming `ASM_DATA_CMD_WRITE_V2` with `flags = 0` (no `EOF_FLAG`) for continuous gap-free playback.
pub fn cmd_asm_write_port_stream(
    asm_port: u16,
    token: u32,
    phys_addr: u32,
    map_handle: u32,
    len: u32,
    seq: u32,
) -> Vec<u8> {
    cmd_asm_write_port_flags(asm_port, token, phys_addr, map_handle, len, seq, 0)
}

pub fn cmd_asm_write_port_flags(
    asm_port: u16,
    token: u32,
    phys_addr: u32,
    map_handle: u32,
    len: u32,
    seq: u32,
    flags: u32,
) -> Vec<u8> {
    // struct asm_data_cmd_write_v2 (32 bytes): addr_lsw, addr_msw, map_h, len, seq, ts_lsw, ts_msw, flags
    let mut b = [0u8; 32];
    b[0..4].copy_from_slice(&phys_addr.to_le_bytes());
    b[8..12].copy_from_slice(&map_handle.to_le_bytes());
    b[12..16].copy_from_slice(&len.to_le_bytes());
    b[16..20].copy_from_slice(&seq.to_le_bytes());
    b[28..32].copy_from_slice(&flags.to_le_bytes());
    build_apr_cmd(APR_SVC_ASM, asm_port, asm_port, token, ASM_DATA_CMD_WRITE_V2, &b)
}

pub fn cmd_asm_close_rx(token: u32) -> Vec<u8> {
    cmd_asm_close_port(ASM_RX_PORT, token)
}

pub fn cmd_adm_open_rx(token: u32, port: u16, rate: u32) -> Vec<u8> {
    let mut b = [0u8; 28];
    b[2..4].copy_from_slice(&1u16.to_le_bytes()); // ADM_PATH_PLAYBACK = 1
    b[4..6].copy_from_slice(&port.to_le_bytes());
    b[8..12].copy_from_slice(&0x0001_0312u32.to_le_bytes()); // NULL_COPP_TOPOLOGY
    b[12..14].copy_from_slice(&1u16.to_le_bytes()); // 1 channel
    b[14..16].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[16..20].copy_from_slice(&rate.to_le_bytes());
    b[20] = 3; // PCM_CHANNEL_FC
    build_apr_cmd(APR_SVC_ADM, port, port, token, ADM_CMD_DEVICE_OPEN_V5, &b)
}

pub fn cmd_adm_route_rx(token: u32, copp_id: u16) -> Vec<u8> {
    cmd_adm_route_session(0, ASM_RX_PORT >> 8, token, copp_id)
}

pub fn cmd_adm_route_session(matrix_id: u32, session_id: u16, token: u32, copp_id: u16) -> Vec<u8> {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&matrix_id.to_le_bytes()); // 0=AUDIO_RX, 1=AUDIO_TX
    b[4..8].copy_from_slice(&1u32.to_le_bytes()); // num_sessions = 1
    b[8..10].copy_from_slice(&session_id.to_le_bytes());
    b[10..12].copy_from_slice(&1u16.to_le_bytes()); // num_copps = 1
    b[12..14].copy_from_slice(&copp_id.to_le_bytes());
    build_apr_cmd(APR_SVC_ADM, 0, 0, token, ADM_CMD_MATRIX_MAP_ROUTINGS_V5, &b)
}

/// Synthesize a crisp, pleasant 3-note watch chime (C5 523 Hz -> E5 659 Hz -> G5 784 Hz, 480 ms,
/// 16 kHz 16-bit mono LE = 15,360 bytes) using pure integer triangle+envelope synthesis (no floats).
pub fn generate_chime_pcm(out: &mut [u8]) {
    let total_samples = out.len() / 2;
    let seg = (total_samples / 3).max(1);
    let freqs: [u32; 3] = [523, 659, 784];
    for i in 0..total_samples {
        let note = (i / seg).min(2);
        let local = i - note * seg;
        let period = (SAMPLE_RATE / freqs[note]).max(4) as usize;
        let ph = local % period;
        let half = period / 2;
        // Triangle wave in -1000..=1000
        let tri: i32 = if ph < half {
            -1000 + (2000 * ph as i32) / (half as i32)
        } else {
            1000 - (2000 * (ph - half) as i32) / (half as i32)
        };
        // Smooth linear attack (10 ms) & exponential-like decay
        let env: i32 = if local < 160 {
            (local as i32 * 9) / 2
        } else {
            let rem = seg.saturating_sub(local) as i32;
            (rem * 720) / (seg as i32)
        };
        let sample = ((tri * env) / 100).clamp(-10_000, 10_000) as i16;
        out[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
    }
}

pub fn cmd_adm_open_tx(token: u32, port: u16, rate: u32) -> Vec<u8> {
    let mut b = [0u8; 28];
    b[2..4].copy_from_slice(&2u16.to_le_bytes()); // ADM_TX_DIR = 2
    b[4..6].copy_from_slice(&port.to_le_bytes());
    b[8..12].copy_from_slice(&0x0001_0312u32.to_le_bytes()); // ADM_CMD_COPP_OPEN_TOPOLOGY_ID_DEFAULT_AUDIO_RECOVERY
    b[12..14].copy_from_slice(&1u16.to_le_bytes()); // 1 channel
    b[14..16].copy_from_slice(&16u16.to_le_bytes()); // 16-bit
    b[16..20].copy_from_slice(&rate.to_le_bytes());
    b[20] = 3; // PCM_CHANNEL_FC
    build_apr_cmd(APR_SVC_ADM, port, port, token, ADM_CMD_DEVICE_OPEN_V5, &b)
}

pub fn cmd_adm_route_tx(token: u32, copp_id: u16) -> Vec<u8> {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&1u32.to_le_bytes()); // ADM_MATRIX_ID_AUDIO_TX = 1
    b[4..8].copy_from_slice(&1u32.to_le_bytes()); // num_sessions = 1
    b[8..10].copy_from_slice(&(ASM_PORT >> 8).to_le_bytes());
    b[10..12].copy_from_slice(&1u16.to_le_bytes()); // num_copps = 1
    b[12..14].copy_from_slice(&copp_id.to_le_bytes());
    build_apr_cmd(APR_SVC_ADM, 0, 0, token, ADM_CMD_MATRIX_MAP_ROUTINGS_V5, &b)
}

pub fn cmd_adm_close(token: u32, copp_id: u16) -> Vec<u8> {
    build_apr_cmd(APR_SVC_ADM, copp_id, copp_id, token, ADM_CMD_DEVICE_CLOSE_V5, &[])
}

/// Probe ADSP Listen Sound Model (low-power voice wake) session open (`LSM_SESSION_CMD_OPEN_TX`).
pub fn cmd_lsm_open_tx(token: u32, app_id: u16) -> Vec<u8> {
    // struct lsm_cmd_open_tx { u16 app_id; u16 reserved; u32 sampling_rate; }
    let mut b = [0u8; 8];
    b[0..2].copy_from_slice(&app_id.to_le_bytes());
    b[4..8].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    build_apr_cmd(APR_SVC_LSM, LSM_PORT, LSM_PORT, token, LSM_SESSION_CMD_OPEN_TX, &b)
}

/// Probe ADSP Listen Sound Model V2 session open (`LSM_SESSION_CMD_OPEN_TX_V2`).
pub fn cmd_lsm_open_tx_v2(token: u32, topology_id: u32) -> Vec<u8> {
    build_apr_cmd(
        APR_SVC_LSM,
        LSM_PORT,
        LSM_PORT,
        token,
        LSM_SESSION_CMD_OPEN_TX_V2,
        &topology_id.to_le_bytes(),
    )
}

pub fn cmd_lsm_close(token: u32) -> Vec<u8> {
    build_apr_cmd(APR_SVC_LSM, LSM_PORT, LSM_PORT, token, LSM_SESSION_CMD_CLOSE, &[])
}

/// Configure `msm_dig_codec` (`0x0c0f_0000`) for DMIC1 -> DEC1 -> TX I2S at 16 kHz / 16-bit.
/// Bitfields verified against upstream `sound/soc/codecs/msm8916-wcd-digital.c`.
pub fn configure_dig_codec_dmic0<W: FnMut(u64, u32)>(mut write32: W) {
    // Enable MCLK (bit 0)
    write32(CDC_CLK_MCLK_CTL, 0x01);
    // Reset & release TX1 decimator
    write32(CDC_CLK_TX_RESET_B1_CTL, 0x01);
    write32(CDC_CLK_TX_RESET_B1_CTL, 0x00);
    write32(CDC_CLK_OTHR_RESET_B1_CTL, 0x00);
    // Mute TX1 while configuring decimator
    write32(CDC_TX1_VOL_CTL_CFG, 0x01);
    // Select DMIC0 clock = DIV3 (3.2 MHz from 9.6 MHz MCLK) and enable DMIC0_CLK (bit 0)
    write32(CDC_CLK_DMIC_B1_CTL, (0x1 << 1) | 0x01);
    // TX1 DMIC clock divider = DIV3
    write32(CDC_TX1_DMIC_CTL, 0x01);
    // Route DMIC1 into DEC1 MUX (value 4 in CONN_TX_B1_CTL bits [2:0])
    write32(CDC_CONN_TX_B1_CTL, 0x04);
    // CIC1 = DMIC (bit 0), HPF_BP_SEL = 0 (HPF active, NOT bypassed!), cutoff = 75 Hz (1 << 4)
    write32(CDC_TX1_MUX_CTL, 0x11);
    // Sample rate = 16 kHz (FS_CTL = 1 for 16 kHz)
    write32(CDC_TX1_CLK_FS_CTL, 0x01);
    // Enable TX I2S: MODE_16 (bit 5 = 0x20) | TX_I2S_CLK (bit 4 = 0x10) | FS_16_KHZ (0x01) = 0x31
    write32(CDC_CLK_TX_I2S_CTL, 0x31);
    // Enable TX1 decimator clock
    write32(CDC_CLK_TX_CLK_EN_B1_CTL, 0x01);
    // Apply +18 dB digital gain (0x12) and unmute TX1 (quiet room ~ -66 dBFS, speech ~ -30..-12 dBFS)
    write32(CDC_TX1_VOL_CTL_GAIN, 0x12);
    write32(CDC_TX1_VOL_CTL_CFG, 0x00);
}

/// PCM frame metrics + low-power voice-activity wake detector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PcmMetrics {
    pub rms_level: u16,  // 0..32767
    pub peak_level: u16, // 0..32767
    pub dbfs_neg: u8,    // 0 (0 dBFS) .. 96 (-96 dBFS silence)
    pub voice_active: bool,
}

/// Analyze a 16-bit little-endian mono PCM buffer and return RMS, peak, -dBFS, and voice activity.
pub fn analyze_pcm_le16(bytes: &[u8]) -> PcmMetrics {
    let n = bytes.len() / 2;
    if n == 0 {
        return PcmMetrics { rms_level: 0, peak_level: 0, dbfs_neg: 96, voice_active: false };
    }
    let mut sum_sq: u64 = 0;
    let mut peak: u16 = 0;
    let mut zc: u32 = 0;
    let mut prev_neg = false;
    for chunk in bytes.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]);
        let a = s.unsigned_abs();
        if a > peak {
            peak = a;
        }
        sum_sq = sum_sq.saturating_add((a as u64) * (a as u64));
        let neg = s < 0;
        if neg != prev_neg {
            zc += 1;
            prev_neg = neg;
        }
    }
    let mean_sq = sum_sq / (n as u64);
    let rms = isqrt_u64(mean_sq).min(32767) as u16;
    // Approximate -dBFS using integer log2 (6.02 dB per bit from 32768 = 2^15).
    let dbfs_neg = if rms == 0 {
        96
    } else {
        let msb = 15u32.saturating_sub(rms.leading_zeros());
        ((15 - msb) * 6).min(96) as u8
    };
    // Voice energy + speech-band zero-crossing rate (300..3400 Hz in 20 ms -> 12..140 crossings).
    let voice_active = rms >= 420 && (8..=180).contains(&zc);
    PcmMetrics { rms_level: rms, peak_level: peak, dbfs_neg, voice_active }
}

fn isqrt_u64(v: u64) -> u64 {
    if v == 0 {
        return 0;
    }
    let mut x = 1u64 << ((64 - v.leading_zeros() + 1) / 2);
    loop {
        let y = (x + v / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apr_header_and_commands_roundtrip() {
        let pkt = cmd_core_get_state(7);
        let h = AprHeader::parse(&pkt).unwrap();
        assert_eq!(h.src_svc, APR_SVC_CORE);
        assert_eq!(h.dst_svc, APR_SVC_CORE);
        assert_eq!(h.dst_domain, APR_DOMAIN_ADSP);
        assert_eq!(h.token, 7);
        assert_eq!(h.opcode, AVCS_CMD_GET_STATE);

        let lsm = cmd_lsm_open_tx(9, 2);
        let lh = AprHeader::parse(&lsm).unwrap();
        assert_eq!(lh.dst_svc, APR_SVC_LSM);
        assert_eq!(lh.opcode, LSM_SESSION_CMD_OPEN_TX);
        assert_eq!(lh.payload(&lsm).len(), 8);

        let sb = cmd_afe_slimbus_config(11, AFE_PORT_SLIMBUS_7_TX, AFE_SLIMBUS_DEVICE_1, 161, 8_000);
        let sh = AprHeader::parse(&sb).unwrap();
        assert_eq!(sh.dst_svc, APR_SVC_AFE);
        assert_eq!(sh.opcode, AFE_PORT_CMD_SET_PARAM_V2);
        let sp = sh.payload(&sb);
        assert_eq!(sp.len(), 52);
        assert_eq!(u16::from_le_bytes([sp[0], sp[1]]), AFE_PORT_SLIMBUS_7_TX);
        assert_eq!(u32::from_le_bytes(sp[20..24].try_into().unwrap()), AFE_PARAM_ID_SLIMBUS_CONFIG);
        assert_eq!(sp[40], 161);
        assert_eq!(u32::from_le_bytes(sp[48..52].try_into().unwrap()), 8_000);
    }

    #[test]
    fn pcm_meter_distinguishes_silence_and_voice() {
        let silence = [0u8; PERIOD_BYTES];
        let sm = analyze_pcm_le16(&silence);
        assert_eq!(sm.rms_level, 0);
        assert_eq!(sm.dbfs_neg, 96);
        assert!(!sm.voice_active);

        // 500 Hz square wave at amplitude 4000 (~18 dBFS, 20 crossings in 20 ms -> voice_active).
        let mut tone = [0u8; PERIOD_BYTES];
        for i in 0..PERIOD_SAMPLES {
            let v: i16 = if (i / 16) % 2 == 0 { 4000 } else { -4000 };
            tone[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        let tm = analyze_pcm_le16(&tone);
        assert_eq!(tm.rms_level, 4000);
        assert!(tm.dbfs_neg <= 24);
        assert!(tm.voice_active);
    }

    #[test]
    fn asm_write_stream_clears_eof_flag() {
        let oneshot = cmd_asm_write_port(ASM_RX_PORT, 3, 0xbff5_8000, 1, 3200, 7);
        let oh = AprHeader::parse(&oneshot).unwrap();
        let op = oh.payload(&oneshot);
        assert_eq!(op.len(), 32);
        assert_eq!(u32::from_le_bytes(op[28..32].try_into().unwrap()), 0x0000_0010);

        let stream = cmd_asm_write_port_stream(ASM_BT_RX_PORT, 4, 0xbff5_c000, 1, 3200, 8);
        let sh = AprHeader::parse(&stream).unwrap();
        assert_eq!(sh.dst_port, ASM_BT_RX_PORT);
        let sp = sh.payload(&stream);
        assert_eq!(sp.len(), 32);
        assert_eq!(u32::from_le_bytes(sp[28..32].try_into().unwrap()), 0);
    }
}
