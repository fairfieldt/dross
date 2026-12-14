// SPDX-License-Identifier: GPL-2.0-only
//! Pronto v3 WCN36xx DXE (DMA Transfer Engine) rings and V1 TX/RX Buffer
//! Descriptor (BD) headers.
//!
//! Register offsets, descriptor control words, workqueue IDs, and V1 BD
//! bitfields match Linux `drivers/net/wireless/ath/wcn36xx/{dxe.h,dxe.c,txrx.h,txrx.c}`.
//!
//! Key Pronto v3 specifics:
//! - DXE registers live at `wcnss_mmio + 0x20_2000`.
//! - `WCN36XX_CCU_DXE_INT_SELECT_PRONTO` lives at `ccu_base + 0x10dc`
//!   (`wcnss_mmio + 0x20_50dc`).
//! - Pronto v3 TX BMU workqueue ID is `0x6` (non-v3 Pronto/Riva uses `0x17`).
//! - Both `TxBd` (40 bytes = 10 u32s) and `RxBd` (76 bytes = 19 u32s) are
//!   byte-swapped per 32-bit word (`buff_to_be` / big-endian words in DMA RAM)
//!   because the DXE descriptors set `WCN36xx_DXE_CTRL_SWAP`.

extern crate alloc;

use alloc::vec::Vec;
use core::ptr;

use super::{CCU_BASE_OFF, DXE_BASE_OFF};

// ---------------------------------------------------------------------------
// CCU & DXE register offsets (all relative to wcnss_mmio = 0x0a00_0000)
// ---------------------------------------------------------------------------

/// `WCN36XX_CCU_DXE_INT_SELECT_PRONTO` (`0x10dc` inside CCU at `0x20_4000`).
pub const CCU_DXE_INT_SELECT_PRONTO: u64 = 0x10dc;
pub const CCU_DXE_INT_SELECT_OFF: u64 = CCU_BASE_OFF + CCU_DXE_INT_SELECT_PRONTO;
/// Pronto CCU soft-reset register (`0x20_4010`), bit 2 pulses DXE reset.
pub const CCU_SOFT_RESET_OFF: u64 = CCU_BASE_OFF + 0x10;
pub const CCU_SOFT_RESET_DXE_BIT: u32 = 1 << 2;

/// Common DXE register offsets (relative to `DXE_BASE_OFF`).
pub const DXE_REG_CSR_RESET: u64 = 0x00;
pub const DXE_ENCH_ADDR: u64 = 0x04;
pub const DXE_REG_CH_EN: u64 = 0x08;
pub const DXE_REG_CH_DONE: u64 = 0x0c;
pub const DXE_REG_CH_ERR: u64 = 0x10;
pub const DXE_INT_MASK_REG: u64 = 0x18;
pub const DXE_INT_SRC_RAW_REG: u64 = 0x20;
pub const DXE_0_INT_CLR: u64 = 0x30;
pub const DXE_0_INT_ED_CLR: u64 = 0x34;
pub const DXE_0_INT_DONE_CLR: u64 = 0x38;
pub const DXE_0_INT_ERR_CLR: u64 = 0x3c;

/// Pronto v3 `DMA_CSR` enable value (`H2H_SYNC_EN | ECTR_EN | EN`, Qualcomm `prima`
/// `wlan_qct_dxe.c`; Riva's `0x5c89` sets `PAUSED=1` on Pronto v3 and stalls TX/RX).
pub const DXE_DMA_CSR_PRONTO_ENABLE: u32 = 0xa001;
/// Legacy Riva DXE reset constant retained for reference.
pub const DXE_REG_RESET: u32 = 0x5c89;

/// Per-channel register block offsets (relative to `DXE_BASE_OFF`).
pub const DXE_TX_LOW_OFFSET: u64 = 0x400; // DMA channel 0
pub const DXE_RX_LOW_OFFSET: u64 = 0x440; // DMA channel 1
pub const DXE_RX_HIGH_OFFSET: u64 = 0x4c0; // DMA channel 3
pub const DXE_TX_HIGH_OFFSET: u64 = 0x500; // DMA channel 4

/// Sub-register offsets within each channel block.
pub const DXE_CH_CTRL_OFF: u64 = 0x00;
pub const DXE_CH_STATUS_OFF: u64 = 0x04;
pub const DXE_CH_SRC_ADDR_OFF: u64 = 0x0c;
pub const DXE_CH_DEST_ADDR_OFF: u64 = 0x14;
pub const DXE_CH_NEXT_DESC_ADDR_OFF: u64 = 0x1c;

/// Interrupt / enable bitmasks per DMA channel.
pub const DXE_INT_CH0_MASK: u32 = 0x0000_0001; // TX_LOW
pub const DXE_INT_CH1_MASK: u32 = 0x0000_0002; // RX_LOW
pub const DXE_INT_CH3_MASK: u32 = 0x0000_0008; // RX_HIGH
pub const DXE_INT_CH4_MASK: u32 = 0x0000_0010; // TX_HIGH

pub const INT_MASK_CHAN_TX_L: u32 = DXE_INT_CH0_MASK;
pub const INT_MASK_CHAN_RX_L: u32 = DXE_INT_CH1_MASK;
pub const INT_MASK_CHAN_RX_H: u32 = DXE_INT_CH3_MASK;
pub const INT_MASK_CHAN_TX_H: u32 = DXE_INT_CH4_MASK;
pub const INT_MASK_ALL: u32 =
    INT_MASK_CHAN_TX_L | INT_MASK_CHAN_TX_H | INT_MASK_CHAN_RX_L | INT_MASK_CHAN_RX_H;

/// Value written to `CCU_DXE_INT_SELECT_PRONTO` routing RX (ch1, ch3) to the
/// RX IRQ line and TX (ch0, ch4) to the TX IRQ line.
pub const CCU_DXE_INT_SELECT_VAL: u32 =
    ((DXE_INT_CH3_MASK | DXE_INT_CH1_MASK) << 16) | DXE_INT_CH0_MASK | DXE_INT_CH4_MASK;

/// Channel status register interrupt reason bits (`WCN36XX_CH_STAT_INT_*`).
pub const CH_STAT_INT_DONE_MASK: u32 = 0x0000_8000;
pub const CH_STAT_INT_ERR_MASK: u32 = 0x0000_4000;
pub const CH_STAT_INT_ED_MASK: u32 = 0x0000_2000;

/// Pronto v3 BMU workqueue IDs (`WCN36XX_DXE_WQ_*`).
pub const DXE_WQ_TX_L_PRONTO_V3: u32 = 0x06;
pub const DXE_WQ_TX_H_PRONTO_V3: u32 = 0x06;
pub const DXE_WQ_RX_L: u32 = 0x0b;
pub const DXE_WQ_RX_H: u32 = 0x04;

/// SMSM state bits for WLAN TX wake / idle indication (`dxe.h:351-352`).
pub const SMSM_WLAN_TX_ENABLE: u32 = 0x0000_0400;
pub const SMSM_WLAN_TX_RINGS_EMPTY: u32 = 0x0000_0200;

// ---------------------------------------------------------------------------
// Descriptor `ctrl` bit definitions (`dxe.h:36-135`)
// ---------------------------------------------------------------------------

pub const DXE_CTRL_VLD: u32 = 1 << 0;
pub const DXE_XTYPE_H2H: u32 = 0;
pub const DXE_XTYPE_H2B: u32 = 2;
pub const DXE_XTYPE_B2H: u32 = 3;
pub const DXE_CTRL_EOP: u32 = 1 << 3;
pub const DXE_CTRL_BDH: u32 = 1 << 4;
pub const DXE_CTRL_SIQ: u32 = 1 << 5;
pub const DXE_CTRL_DIQ: u32 = 1 << 6;
pub const DXE_CTRL_PIQ: u32 = 1 << 7;
pub const DXE_CTRL_PDU_REL: u32 = 1 << 8;
pub const DXE_CTRL_STOP: u32 = 1 << 16;
pub const DXE_CTRL_INT: u32 = 1 << 17;
pub const DXE_CTRL_SWAP: u32 = 1 << 20;
pub const DXE_CTRL_ENDIANNESS: u32 = 1 << 21;

const fn dxe_ctrl_xtype(x: u32) -> u32 {
    x << 1
}
const fn dxe_ctrl_bthld(x: u32) -> u32 {
    x << 9
}
const fn dxe_ctrl_prio(x: u32) -> u32 {
    x << 13
}

pub const DXE_CTRL_TX_L: u32 = dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(5)
    | dxe_ctrl_prio(4)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

pub const DXE_CTRL_TX_H: u32 = dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(7)
    | dxe_ctrl_prio(6)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

pub const DXE_CTRL_RX_L: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_B2H)
    | DXE_CTRL_EOP
    | DXE_CTRL_SIQ
    | DXE_CTRL_PDU_REL
    | dxe_ctrl_bthld(6)
    | dxe_ctrl_prio(5)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP;

pub const DXE_CTRL_RX_H: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_B2H)
    | DXE_CTRL_EOP
    | DXE_CTRL_SIQ
    | DXE_CTRL_PDU_REL
    | dxe_ctrl_bthld(8)
    | dxe_ctrl_prio(6)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP;

pub const DXE_CTRL_TX_H_BD: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(7)
    | dxe_ctrl_prio(6)
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

pub const DXE_CTRL_TX_H_SKB: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_EOP
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(7)
    | dxe_ctrl_prio(6)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

pub const DXE_CTRL_TX_L_BD: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(5)
    | dxe_ctrl_prio(4)
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

pub const DXE_CTRL_TX_L_SKB: u32 = DXE_CTRL_VLD
    | dxe_ctrl_xtype(DXE_XTYPE_H2B)
    | DXE_CTRL_EOP
    | DXE_CTRL_DIQ
    | dxe_ctrl_bthld(5)
    | dxe_ctrl_prio(4)
    | DXE_CTRL_INT
    | DXE_CTRL_SWAP
    | DXE_CTRL_ENDIANNESS;

// ---------------------------------------------------------------------------
// Channel control register defaults (`dxe.h:143-242`)
// ---------------------------------------------------------------------------

pub const DXE_CH_CTRL_EN: u32 = 1 << 0;
pub const DXE_CH_CTRL_EOP: u32 = 1 << 3;
pub const DXE_CH_CTRL_SIQ: u32 = 1 << 5;
pub const DXE_CH_CTRL_DIQ: u32 = 1 << 6;
pub const DXE_CH_CTRL_PDU_REL: u32 = 1 << 8;
pub const DXE_CH_CTRL_STOP: u32 = 1 << 16;
pub const DXE_CH_CTRL_INE_ED: u32 = 1 << 17;
pub const DXE_CH_CTRL_INE_ERR: u32 = 1 << 18;
pub const DXE_CH_CTRL_INE_DONE: u32 = 1 << 19;
pub const DXE_CH_CTRL_EDEN: u32 = 1 << 20;
pub const DXE_CH_CTRL_EDVEN: u32 = 1 << 21;
pub const DXE_CH_CTRL_ENDIANNESS: u32 = 1 << 26;
pub const DXE_CH_CTRL_ABORT: u32 = 1 << 27;
pub const DXE_CH_CTRL_SWAP: u32 = 1 << 31;

const fn ch_xtype(x: u32) -> u32 {
    x << 1
}
const fn ch_bthld(x: u32) -> u32 {
    x << 9
}
const fn ch_prio(x: u32) -> u32 {
    x << 13
}
const fn ch_sel(x: u32) -> u32 {
    x << 22
}

pub const DXE_CH_DEFAULT_CTL_RX_L: u32 = DXE_CH_CTRL_EN
    | ch_xtype(DXE_XTYPE_B2H)
    | DXE_CH_CTRL_EOP
    | DXE_CH_CTRL_SIQ
    | DXE_CH_CTRL_PDU_REL
    | ch_bthld(6)
    | ch_prio(5)
    | DXE_CH_CTRL_INE_ED
    | DXE_CH_CTRL_INE_ERR
    | DXE_CH_CTRL_INE_DONE
    | DXE_CH_CTRL_EDEN
    | DXE_CH_CTRL_EDVEN
    | ch_sel(1)
    | DXE_CH_CTRL_ENDIANNESS
    | DXE_CH_CTRL_SWAP;

pub const DXE_CH_DEFAULT_CTL_RX_H: u32 = DXE_CH_CTRL_EN
    | ch_xtype(DXE_XTYPE_B2H)
    | DXE_CH_CTRL_EOP
    | DXE_CH_CTRL_SIQ
    | DXE_CH_CTRL_PDU_REL
    | ch_bthld(8)
    | ch_prio(6)
    | DXE_CH_CTRL_INE_ED
    | DXE_CH_CTRL_INE_ERR
    | DXE_CH_CTRL_INE_DONE
    | DXE_CH_CTRL_EDEN
    | DXE_CH_CTRL_EDVEN
    | ch_sel(3)
    | DXE_CH_CTRL_ENDIANNESS
    | DXE_CH_CTRL_SWAP;

pub const DXE_CH_DEFAULT_CTL_TX_H: u32 = DXE_CH_CTRL_EN
    | ch_xtype(DXE_XTYPE_H2B)
    | DXE_CH_CTRL_EOP
    | DXE_CH_CTRL_DIQ
    | DXE_CH_CTRL_PDU_REL
    | ch_bthld(7)
    | ch_prio(6)
    | DXE_CH_CTRL_INE_ED
    | DXE_CH_CTRL_INE_ERR
    | DXE_CH_CTRL_INE_DONE
    | DXE_CH_CTRL_EDEN
    | DXE_CH_CTRL_EDVEN
    | ch_sel(4)
    | DXE_CH_CTRL_ENDIANNESS
    | DXE_CH_CTRL_SWAP;

pub const DXE_CH_DEFAULT_CTL_TX_L: u32 = DXE_CH_CTRL_EN
    | ch_xtype(DXE_XTYPE_H2B)
    | DXE_CH_CTRL_EOP
    | DXE_CH_CTRL_DIQ
    | DXE_CH_CTRL_PDU_REL
    | ch_bthld(5)
    | ch_prio(4)
    | DXE_CH_CTRL_INE_ED
    | DXE_CH_CTRL_INE_ERR
    | DXE_CH_CTRL_INE_DONE
    | DXE_CH_CTRL_EDEN
    | DXE_CH_CTRL_EDVEN
    | ch_sel(0)
    | DXE_CH_CTRL_ENDIANNESS
    | DXE_CH_CTRL_SWAP;

// ---------------------------------------------------------------------------
// TX/RX Buffer Descriptor constants (`txrx.h`)
// ---------------------------------------------------------------------------

pub const TX_BD_SIZE: usize = 40;
pub const RX_BD_SIZE: usize = 76;
pub const TX_BD_SIGN: u32 = 0xbdbd_bdbd;
pub const BMU_WQ_TX: u8 = 25;
pub const MGMT_TID: u8 = 7;
pub const TX_B_WQ_ID: u8 = 0x0a;
pub const TX_U_WQ_ID: u8 = 0x09;

pub const BD_RATE_DATA: u8 = 0;
pub const BD_RATE_MGMT: u8 = 2;
pub const BD_RATE_CTRL: u8 = 3;

pub const SSN_FILL_HOST: u8 = 0;
pub const SSN_FILL_DPU_NON_QOS: u8 = 1;
pub const SSN_FILL_DPU_QOS: u8 = 2;

/// `WCN36XX_PKT_SIZE` (`0xF20` = 3872 bytes) — maximum RX DMA buffer fill.
pub const WCN36XX_PKT_SIZE: usize = 0x0f20;

/// 5 GHz 11a channel lookup table indexed by `hwch - 1` (`txrx.c:43-45`).
pub const AB_RX_CH_MAP: [u8; 25] = [
    36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 149,
    153, 157, 161, 165, 144,
];

/// Pure register + SMSM access trait for Pronto DXE.
///
/// `off` is a byte offset relative to `wcnss_mmio` (`0x0a00_0000`), so DXE
/// registers are accessed at `0x20_2000 + reg` and CCU registers at
/// `0x20_4000 + reg` (`CCU_DXE_INT_SELECT_PRONTO` = `0x20_50dc`).
pub trait DxeIo {
    fn read32(&mut self, off: u64) -> u32;
    fn write32(&mut self, off: u64, val: u32);
    fn set_smsm(&mut self, set_mask: u32, clear_mask: u32);
    fn fence(&self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DxeError {
    /// DMA pool is null, too small, or exceeds 32-bit DXE physical address space.
    InvalidPool,
    /// Frame is shorter than a 24-byte 802.11 header or larger than the TX buffer.
    InvalidFrameLen,
    /// TX descriptor ring has no free BD+payload pair available.
    TxRingFull,
    /// Malformed BD buffer or PDU offsets.
    MalformedBd,
}

/// 32-byte hardware DXE descriptor (`struct wcn36xx_dxe_desc`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DxeDesc {
    pub ctrl: u32,
    pub fr_len: u32,
    pub src_addr_l: u32,
    pub dst_addr_l: u32,
    pub phy_next_l: u32,
    pub src_addr_h: u32,
    pub dst_addr_h: u32,
    pub phy_next_h: u32,
}

const _: () = assert!(core::mem::size_of::<DxeDesc>() == 32);

/// Embedded 16-byte PDU metadata (`struct wcn36xx_pdu`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pdu {
    pub dpu_fb: u8,
    pub adu_fb: u8,
    pub pdu_id: u16,
    pub tail_pdu_idx: u16,
    pub head_pdu_idx: u16,
    pub pdu_count: u8,
    pub mpdu_data_off: u16,
    pub mpdu_header_off: u8,
    pub mpdu_header_len: u8,
    pub tid: u8,
    pub bd_ssn: u8,
    pub mpdu_len: u16,
}

impl Pdu {
    pub fn to_words(&self) -> [u32; 4] {
        let w0 = (self.dpu_fb as u32)
            | ((self.adu_fb as u32) << 8)
            | ((self.pdu_id as u32) << 16);
        let w1 = (self.tail_pdu_idx as u32) | ((self.head_pdu_idx as u32) << 16);
        let w2 = ((self.pdu_count as u32) & 0x7f)
            | (((self.mpdu_data_off as u32) & 0x1ff) << 7)
            | ((self.mpdu_header_off as u32) << 16)
            | ((self.mpdu_header_len as u32) << 24);
        let w3 = (((self.tid as u32) & 0x0f) << 8)
            | (((self.bd_ssn as u32) & 0x03) << 12)
            | ((self.mpdu_len as u32) << 16);
        [w0, w1, w2, w3]
    }

    pub fn from_words(w: [u32; 4]) -> Self {
        Self {
            dpu_fb: (w[0] & 0xff) as u8,
            adu_fb: ((w[0] >> 8) & 0xff) as u8,
            pdu_id: ((w[0] >> 16) & 0xffff) as u16,
            tail_pdu_idx: (w[1] & 0xffff) as u16,
            head_pdu_idx: ((w[1] >> 16) & 0xffff) as u16,
            pdu_count: (w[2] & 0x7f) as u8,
            mpdu_data_off: ((w[2] >> 7) & 0x1ff) as u16,
            mpdu_header_off: ((w[2] >> 16) & 0xff) as u8,
            mpdu_header_len: ((w[2] >> 24) & 0xff) as u8,
            tid: ((w[3] >> 8) & 0x0f) as u8,
            bd_ssn: ((w[3] >> 12) & 0x03) as u8,
            mpdu_len: ((w[3] >> 16) & 0xffff) as u16,
        }
    }
}

/// Pronto V1 40-byte TX Buffer Descriptor (`struct wcn36xx_tx_bd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxBd {
    pub bdt: u8,
    pub ft: u8,
    pub dpu_ne: u8,
    pub fw_tx_comp: u8,
    pub tx_comp: u8,
    pub ub: u8,
    pub rmf: u8,
    pub dpu_sign: u8,
    pub dpu_rf: u8,
    pub pdu: Pdu,
    pub queue_id: u8,
    pub bd_rate: u8,
    pub ack_policy: u8,
    pub sta_index: u8,
    pub dpu_desc_idx: u8,
    pub tx_bd_sign: u32,
}

impl Default for TxBd {
    fn default() -> Self {
        Self {
            bdt: 0,
            ft: 0,
            dpu_ne: 0,
            fw_tx_comp: 0,
            tx_comp: 0,
            ub: 0,
            rmf: 0,
            dpu_sign: 0,
            dpu_rf: BMU_WQ_TX,
            pdu: Pdu::default(),
            queue_id: 0,
            bd_rate: BD_RATE_DATA,
            ack_policy: 0,
            sta_index: 0,
            dpu_desc_idx: 0,
            tx_bd_sign: TX_BD_SIGN,
        }
    }
}

impl TxBd {
    /// Pack into host-order 32-bit words (before `buff_to_be`).
    pub fn to_words(&self) -> [u32; 10] {
        let w0 = ((self.bdt as u32) & 0x03)
            | (((self.ft as u32) & 0x01) << 2)
            | (((self.dpu_ne as u32) & 0x01) << 3)
            | (((self.fw_tx_comp as u32) & 0x01) << 4)
            | (((self.tx_comp as u32) & 0x01) << 5)
            | (((self.ub as u32) & 0x01) << 7)
            | (((self.rmf as u32) & 0x01) << 8)
            | (((self.dpu_sign as u32) & 0x07) << 21)
            | ((self.dpu_rf as u32) << 24);
        let p = self.pdu.to_words();
        let w5 = (((self.queue_id as u32) & 0x1f) << 7)
            | (((self.bd_rate as u32) & 0x03) << 12)
            | (((self.ack_policy as u32) & 0x03) << 14)
            | ((self.sta_index as u32) << 16)
            | ((self.dpu_desc_idx as u32) << 24);
        [w0, p[0], p[1], p[2], p[3], w5, self.tx_bd_sign, 0, 0, 0]
    }

    /// Serialize to 40 DMA bytes applying `buff_to_be` (big-endian per `u32`
    /// word, matching `txrx.c:695-696`).
    pub fn to_dma_bytes(&self) -> [u8; TX_BD_SIZE] {
        let words = self.to_words();
        let mut out = [0u8; TX_BD_SIZE];
        for (i, w) in words.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    /// Build a TX BD for a management frame (`wcn36xx_set_tx_mgmt`).
    pub fn for_mgmt(
        frame: &[u8],
        self_sta_index: u8,
        self_dpu_desc_idx: u8,
        is_5ghz: bool,
        is_joining: bool,
    ) -> Self {
        let fc0 = frame.first().copied().unwrap_or(0);
        let is_mgmt = (fc0 & 0x0c) == 0x00;
        let is_probe_req = is_mgmt && ((fc0 >> 4) & 0x0f) == 4;
        let mut bcast = frame.get(4).is_some_and(|b| (b & 1) != 0);
        if is_joining && is_probe_req {
            bcast = false;
        }
        let mut bd = Self {
            dpu_ne: 1,
            dpu_rf: BMU_WQ_TX,
            sta_index: self_sta_index,
            dpu_desc_idx: self_dpu_desc_idx,
            bd_rate: if is_mgmt && !is_5ghz {
                BD_RATE_MGMT
            } else {
                BD_RATE_CTRL
            },
            ub: u8::from(bcast),
            ack_policy: u8::from(bcast),
            queue_id: if bcast { TX_B_WQ_ID } else { TX_U_WQ_ID },
            ..Self::default()
        };
        bd.pdu.mpdu_header_len = 24;
        bd.pdu.mpdu_header_off = TX_BD_SIZE as u8;
        bd.pdu.mpdu_data_off = (TX_BD_SIZE + 24) as u16;
        bd.pdu.mpdu_len = frame.len() as u16;
        bd.pdu.tid = MGMT_TID;
        bd.pdu.bd_ssn = SSN_FILL_DPU_NON_QOS;
        bd
    }

    /// Build a TX BD for a data or EAPOL frame (`wcn36xx_set_tx_data`).
    pub fn for_data(
        frame: &[u8],
        bss_sta_index: u8,
        bss_dpu_desc_idx: u8,
        ucast_dpu_sign: u8,
        encrypt: bool,
    ) -> Self {
        let fc0 = frame.first().copied().unwrap_or(0);
        let is_qos = (fc0 & 0x0c) == 0x08 && (fc0 & 0x80) != 0;
        let is_null = (fc0 & 0x0c) == 0x08 && (fc0 & 0x40) != 0;
        let hdr_len: u8 = if is_qos { 26 } else { 24 };
        let tid = if is_qos {
            frame.get(24).copied().unwrap_or(0) & 0x0f
        } else {
            0
        };
        let bcast = frame.get(4).is_some_and(|b| (b & 1) != 0);

        let mut bd = Self {
            dpu_ne: u8::from(!encrypt),
            dpu_sign: ucast_dpu_sign & 0x07,
            dpu_rf: BMU_WQ_TX,
            sta_index: bss_sta_index,
            dpu_desc_idx: bss_dpu_desc_idx,
            bd_rate: if is_null { BD_RATE_CTRL } else { BD_RATE_DATA },
            queue_id: if is_null {
                TX_U_WQ_ID
            } else if is_qos {
                tid
            } else {
                0
            },
            ub: u8::from(bcast),
            ack_policy: u8::from(bcast),
            ..Self::default()
        };
        bd.pdu.mpdu_header_len = hdr_len;
        bd.pdu.mpdu_header_off = TX_BD_SIZE as u8;
        bd.pdu.mpdu_data_off = (TX_BD_SIZE + hdr_len as usize) as u16;
        bd.pdu.mpdu_len = frame.len() as u16;
        bd.pdu.tid = tid;
        bd.pdu.bd_ssn = if is_null && is_qos {
            SSN_FILL_HOST
        } else if is_qos {
            SSN_FILL_DPU_QOS
        } else {
            SSN_FILL_DPU_NON_QOS
        };
        bd
    }
}

/// Pronto V1 76-byte RX Buffer Descriptor (`struct wcn36xx_rx_bd`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxBd {
    pub bdt: u8,
    pub ft: u8,
    pub dpu_ne: u8,
    pub rx_key_id: u8,
    pub ub: u8,
    pub rmf: u8,
    pub reserved0: u8,
    pub scan_learn: bool,
    pub rx_ch: u8,
    pub dpu_sign: u8,
    pub dpu_rf: u8,
    pub pdu: Pdu,
    pub dpu_desc_idx: u8,
    pub rxp_flags: u32,
    pub rate_id: u16,
    pub phy_stat0: u32,
    pub phy_stat1: u32,
    pub rx_times: u32,
    pub rf_band: u8,
    pub fr_type_subtype: u8,
    pub msdu_size: u16,
    pub aef: bool,
    pub lsf: bool,
    pub esf: bool,
    pub asf: bool,
}

impl RxBd {
    /// Parse 76 DMA bytes (each `u32` word is big-endian in memory, matching
    /// `buff_to_be(bd, 19)` in `txrx.c:321`).
    pub fn from_dma_bytes(bytes: &[u8]) -> Result<Self, DxeError> {
        if bytes.len() < RX_BD_SIZE {
            return Err(DxeError::MalformedBd);
        }
        let mut w = [0u32; 19];
        for (i, slot) in w.iter_mut().enumerate() {
            *slot = u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        }
        Ok(Self::from_words(w))
    }

    pub fn from_words(w: [u32; 19]) -> Self {
        Self {
            bdt: (w[0] & 0x03) as u8,
            ft: ((w[0] >> 2) & 0x01) as u8,
            dpu_ne: ((w[0] >> 3) & 0x01) as u8,
            rx_key_id: ((w[0] >> 4) & 0x07) as u8,
            ub: ((w[0] >> 7) & 0x01) as u8,
            rmf: ((w[0] >> 8) & 0x01) as u8,
            reserved0: ((w[0] >> 11) & 0x01) as u8,
            scan_learn: ((w[0] >> 12) & 0x01) != 0,
            rx_ch: ((w[0] >> 13) & 0x0f) as u8,
            dpu_sign: ((w[0] >> 21) & 0x07) as u8,
            dpu_rf: ((w[0] >> 24) & 0xff) as u8,
            pdu: Pdu::from_words([w[1], w[2], w[3], w[4]]),
            dpu_desc_idx: ((w[5] >> 24) & 0xff) as u8,
            rxp_flags: w[6] & 0x007f_ffff,
            rate_id: ((w[6] >> 23) & 0x1ff) as u16,
            phy_stat0: w[7],
            phy_stat1: w[8],
            rx_times: w[9],
            rf_band: ((w[17] >> 24) & 0x03) as u8,
            fr_type_subtype: ((w[17] >> 26) & 0x3f) as u8,
            msdu_size: (w[18] & 0xffff) as u16,
            aef: ((w[18] >> 28) & 1) != 0,
            lsf: ((w[18] >> 29) & 1) != 0,
            esf: ((w[18] >> 30) & 1) != 0,
            asf: ((w[18] >> 31) & 1) != 0,
        }
    }

    /// Encode to 76 DMA bytes (useful for unit tests and simulators).
    pub fn to_dma_bytes(&self) -> [u8; RX_BD_SIZE] {
        let mut w = [0u32; 19];
        w[0] = ((self.bdt as u32) & 0x03)
            | (((self.ft as u32) & 0x01) << 2)
            | (((self.dpu_ne as u32) & 0x01) << 3)
            | (((self.rx_key_id as u32) & 0x07) << 4)
            | (((self.ub as u32) & 0x01) << 7)
            | (((self.rmf as u32) & 0x01) << 8)
            | (((self.reserved0 as u32) & 0x01) << 11)
            | ((u32::from(self.scan_learn)) << 12)
            | (((self.rx_ch as u32) & 0x0f) << 13)
            | (((self.dpu_sign as u32) & 0x07) << 21)
            | ((self.dpu_rf as u32) << 24);
        let p = self.pdu.to_words();
        w[1..5].copy_from_slice(&p);
        w[5] = (self.dpu_desc_idx as u32) << 24;
        w[6] = (self.rxp_flags & 0x007f_ffff) | (((self.rate_id as u32) & 0x1ff) << 23);
        w[7] = self.phy_stat0;
        w[8] = self.phy_stat1;
        w[9] = self.rx_times;
        w[17] = (((self.rf_band as u32) & 0x03) << 24)
            | (((self.fr_type_subtype as u32) & 0x3f) << 26);
        w[18] = (self.msdu_size as u32)
            | (u32::from(self.aef) << 28)
            | (u32::from(self.lsf) << 29)
            | (u32::from(self.esf) << 30)
            | (u32::from(self.asf) << 31);
        let mut out = [0u8; RX_BD_SIZE];
        for (i, word) in w.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    /// Received signal strength in dBm (`-get_rssi0(bd)` from `txrx.c:22-25,354`).
    pub fn rssi_dbm(&self) -> i32 {
        let raw = ((self.phy_stat0 >> 24) & 0xff) as i32;
        raw - 100
    }

    /// Signal-to-noise ratio (`get_snr(bd)` from `txrx.c:27-30`).
    pub fn snr(&self) -> u8 {
        ((self.phy_stat1 >> 24) & 0xff) as u8
    }

    /// Decode `(channel, is_5ghz)` when `scan_learn` is set (`txrx.c:364-377`).
    pub fn scan_channel(&self) -> Option<(u8, bool)> {
        if !self.scan_learn {
            return None;
        }
        let hwch = (self.reserved0 << 4) | (self.rx_ch & 0x0f);
        if self.rf_band != 1 && hwch >= 1 && (hwch as usize) <= AB_RX_CH_MAP.len() {
            Some((AB_RX_CH_MAP[(hwch - 1) as usize], true))
        } else if hwch >= 1 {
            Some((hwch, false))
        } else {
            None
        }
    }
}

/// A received 802.11 MPDU reclaimed from DXE RX_LOW or RX_HIGH with its V1 RX BD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RxPacket {
    pub bd: RxBd,
    pub frame: Vec<u8>,
    pub high_prio: bool,
}

// ---------------------------------------------------------------------------
// DMA pool layout (fits comfortably inside a 1 MiB Normal-NC pool)
// ---------------------------------------------------------------------------

/// TX descriptor counts (must be even: each TX frame uses 2 descriptors: BD + payload).
pub const TX_LOW_DESC_COUNT: usize = 64; // 32 in-flight data frames
pub const TX_HIGH_DESC_COUNT: usize = 16; // 8 in-flight mgmt frames
/// RX descriptor counts.
pub const RX_LOW_DESC_COUNT: usize = 32; // 32 data/beacon buffers
pub const RX_HIGH_DESC_COUNT: usize = 16; // 16 mgmt buffers

/// Stride of each TX BD slot in DMA memory (128 bytes, matching `WCN36XX_BD_CHUNK_SIZE`).
pub const TX_BD_SLOT_SIZE: usize = 128;
/// Maximum TX 802.11 payload buffer size per descriptor pair.
pub const TX_BUF_SIZE: usize = 2048;
/// RX DMA buffer size per descriptor (>= `WCN36XX_PKT_SIZE = 0xF20 = 3872`).
pub const RX_BUF_SIZE: usize = 4096;

const DESC_SIZE: usize = core::mem::size_of::<DxeDesc>();

const fn align64(n: usize) -> usize {
    (n + 63) & !63
}

const TX_L_DESC_OFF: usize = 0;
const TX_H_DESC_OFF: usize = align64(TX_L_DESC_OFF + TX_LOW_DESC_COUNT * DESC_SIZE);
const RX_L_DESC_OFF: usize = align64(TX_H_DESC_OFF + TX_HIGH_DESC_COUNT * DESC_SIZE);
const RX_H_DESC_OFF: usize = align64(RX_L_DESC_OFF + RX_LOW_DESC_COUNT * DESC_SIZE);

const TX_L_BD_OFF: usize = align64(RX_H_DESC_OFF + RX_HIGH_DESC_COUNT * DESC_SIZE);
const TX_H_BD_OFF: usize = align64(TX_L_BD_OFF + (TX_LOW_DESC_COUNT / 2) * TX_BD_SLOT_SIZE);
const TX_L_BUF_OFF: usize = align64(TX_H_BD_OFF + (TX_HIGH_DESC_COUNT / 2) * TX_BD_SLOT_SIZE);
const TX_H_BUF_OFF: usize = align64(TX_L_BUF_OFF + (TX_LOW_DESC_COUNT / 2) * TX_BUF_SIZE);
const RX_L_BUF_OFF: usize = align64(TX_H_BUF_OFF + (TX_HIGH_DESC_COUNT / 2) * TX_BUF_SIZE);
const RX_H_BUF_OFF: usize = align64(RX_L_BUF_OFF + RX_LOW_DESC_COUNT * RX_BUF_SIZE);

/// Total bytes required in the Normal-NC DMA pool (~234 KiB, well under 1 MiB).
pub const REQUIRED_DMA_SIZE: usize = align64(RX_H_BUF_OFF + RX_HIGH_DESC_COUNT * RX_BUF_SIZE);

const _: () = assert!(REQUIRED_DMA_SIZE <= 1024 * 1024);

struct TxRing {
    desc_off: usize,
    bd_off: usize,
    buf_off: usize,
    desc_count: usize,
    /// Producer index (always even: points to next BD descriptor).
    head: usize,
    /// Reclaim consumer index (always even).
    tail: usize,
    /// Number of in-flight frame pairs (0 ..= desc_count / 2).
    in_flight: usize,
    wq: u32,
    ctrl_init: u32,
    ctrl_bd: u32,
    ctrl_skb: u32,
    reg_off: u64,
    def_ctrl: u32,
}

struct RxRing {
    desc_off: usize,
    buf_off: usize,
    desc_count: usize,
    head: usize,
    wq: u32,
    ctrl_valid: u32,
    reg_off: u64,
    def_ctrl: u32,
    int_mask: u32,
    high_prio: bool,
}

/// Pronto v3 DXE ring controller backed by a contiguous Normal-NC DMA buffer.
pub struct DxeDma {
    va: *mut u8,
    phys: u64,
    size: usize,
    tx_low: TxRing,
    tx_high: TxRing,
    rx_low: RxRing,
    rx_high: RxRing,
    amsdu_acc: Vec<u8>,
    amsdu_bd: Option<RxBd>,
    running: bool,
}

// SAFETY: `DxeDma` owns exclusive access to its DMA pool slice (single-owner driver).
unsafe impl Send for DxeDma {}

/// Live hardware DXE register and ring snapshot for diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DxeDiag {
    pub int_src: u32,
    pub ch_en: u32,
    pub ch_done: u32,
    pub ch_err: u32,
    pub tx_l_status: u32,
    pub tx_l_next: u32,
    pub tx_l_in_flight: usize,
    pub tx_l_head: usize,
    pub tx_l_tail: usize,
    pub tx_l_tail_ctrl: u32,
    pub tx_h_in_flight: usize,
    pub rx_l_status: u32,
    pub rx_h_status: u32,
}

impl DxeDma {
    /// Construct a new DXE engine over a Normal-NC DMA pool `(va, phys, size)`.
    ///
    /// # Safety
    /// `va` must point to a valid, writable, non-cacheable (or DMA-coherent)
    /// buffer of at least `size` bytes backed by contiguous physical memory
    /// starting at `phys`, remaining valid for the lifetime of `DxeDma`.
    pub unsafe fn new(va: *mut u8, phys: u64, size: usize) -> Result<Self, DxeError> {
        if va.is_null() || size < REQUIRED_DMA_SIZE {
            return Err(DxeError::InvalidPool);
        }
        let end = phys.checked_add(size as u64).ok_or(DxeError::InvalidPool)?;
        if end > u32::MAX as u64 {
            return Err(DxeError::InvalidPool);
        }
        // SAFETY: caller guarantees `va..va+size` is valid and writable.
        unsafe { ptr::write_bytes(va, 0, REQUIRED_DMA_SIZE) };

        Ok(Self {
            va,
            phys,
            size,
            tx_low: TxRing {
                desc_off: TX_L_DESC_OFF,
                bd_off: TX_L_BD_OFF,
                buf_off: TX_L_BUF_OFF,
                desc_count: TX_LOW_DESC_COUNT,
                head: 0,
                tail: 0,
                in_flight: 0,
                wq: DXE_WQ_TX_L_PRONTO_V3,
                ctrl_init: DXE_CTRL_TX_L,
                ctrl_bd: DXE_CTRL_TX_L_BD,
                ctrl_skb: DXE_CTRL_TX_L_SKB,
                reg_off: DXE_TX_LOW_OFFSET,
                def_ctrl: DXE_CH_DEFAULT_CTL_TX_L,
            },
            tx_high: TxRing {
                desc_off: TX_H_DESC_OFF,
                bd_off: TX_H_BD_OFF,
                buf_off: TX_H_BUF_OFF,
                desc_count: TX_HIGH_DESC_COUNT,
                head: 0,
                tail: 0,
                in_flight: 0,
                wq: DXE_WQ_TX_H_PRONTO_V3,
                ctrl_init: DXE_CTRL_TX_H,
                ctrl_bd: DXE_CTRL_TX_H_BD,
                ctrl_skb: DXE_CTRL_TX_H_SKB,
                reg_off: DXE_TX_HIGH_OFFSET,
                def_ctrl: DXE_CH_DEFAULT_CTL_TX_H,
            },
            rx_low: RxRing {
                desc_off: RX_L_DESC_OFF,
                buf_off: RX_L_BUF_OFF,
                desc_count: RX_LOW_DESC_COUNT,
                head: 0,
                wq: DXE_WQ_RX_L,
                ctrl_valid: DXE_CTRL_RX_L,
                reg_off: DXE_RX_LOW_OFFSET,
                def_ctrl: DXE_CH_DEFAULT_CTL_RX_L,
                int_mask: INT_MASK_CHAN_RX_L,
                high_prio: false,
            },
            rx_high: RxRing {
                desc_off: RX_H_DESC_OFF,
                buf_off: RX_H_BUF_OFF,
                desc_count: RX_HIGH_DESC_COUNT,
                head: 0,
                wq: DXE_WQ_RX_H,
                ctrl_valid: DXE_CTRL_RX_H,
                reg_off: DXE_RX_HIGH_OFFSET,
                def_ctrl: DXE_CH_DEFAULT_CTL_RX_H,
                int_mask: INT_MASK_CHAN_RX_H,
                high_prio: true,
            },
            amsdu_acc: Vec::new(),
            amsdu_bd: None,
            running: false,
        })
    }

    pub fn pool_size(&self) -> usize {
        self.size
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    #[inline]
    fn phys_of(&self, off: usize) -> u32 {
        (self.phys + off as u64) as u32
    }

    #[inline]
    fn desc_ptr(&self, ring_off: usize, idx: usize) -> *mut DxeDesc {
        // SAFETY: all ring offsets and counts are checked within `REQUIRED_DMA_SIZE <= size`.
        unsafe { self.va.add(ring_off + idx * DESC_SIZE).cast::<DxeDesc>() }
    }

    #[inline]
    fn buf_ptr(&self, off: usize) -> *mut u8 {
        // SAFETY: offsets are within `REQUIRED_DMA_SIZE <= size`.
        unsafe { self.va.add(off) }
    }

    #[inline]
    fn dxe_read<I: DxeIo>(io: &mut I, reg: u64) -> u32 {
        io.read32(DXE_BASE_OFF + reg)
    }

    #[inline]
    fn dxe_write<I: DxeIo>(io: &mut I, reg: u64, val: u32) {
        io.write32(DXE_BASE_OFF + reg, val);
    }

    fn init_tx_ring<I: DxeIo>(&mut self, io: &mut I, high: bool) {
        let (desc_off, desc_count, wq, ctrl_init, reg_off) = {
            let r = if high { &mut self.tx_high } else { &mut self.tx_low };
            r.head = 0;
            r.tail = 0;
            r.in_flight = 0;
            (r.desc_off, r.desc_count, r.wq, r.ctrl_init, r.reg_off)
        };

        for i in 0..desc_count {
            let next_idx = (i + 1) % desc_count;
            let next_phys = self.phys_of(desc_off + next_idx * DESC_SIZE);
            let d = DxeDesc {
                ctrl: ctrl_init,
                fr_len: 0,
                src_addr_l: 0,
                dst_addr_l: wq,
                phy_next_l: next_phys,
                src_addr_h: 0,
                dst_addr_h: 0,
                phy_next_h: 0,
            };
            // SAFETY: descriptor slot is inside DMA pool and 4-byte aligned.
            unsafe { ptr::write_volatile(self.desc_ptr(desc_off, i), d) };
        }
        io.fence();

        let head_phys = self.phys_of(desc_off);
        Self::dxe_write(io, reg_off + DXE_CH_NEXT_DESC_ADDR_OFF, head_phys);
        Self::dxe_write(io, reg_off + DXE_CH_DEST_ADDR_OFF, wq);
        let _ = Self::dxe_read(io, DXE_REG_CH_EN);
    }

    fn init_rx_ring<I: DxeIo>(&mut self, io: &mut I, high: bool) {
        let (desc_off, buf_off, desc_count, wq, ctrl_valid, reg_off, def_ctrl) = {
            let r = if high { &mut self.rx_high } else { &mut self.rx_low };
            r.head = 0;
            (
                r.desc_off,
                r.buf_off,
                r.desc_count,
                r.wq,
                r.ctrl_valid,
                r.reg_off,
                r.def_ctrl,
            )
        };

        for i in 0..desc_count {
            let next_idx = (i + 1) % desc_count;
            let next_phys = self.phys_of(desc_off + next_idx * DESC_SIZE);
            let slot_buf_phys = self.phys_of(buf_off + i * RX_BUF_SIZE);
            let d = DxeDesc {
                ctrl: ctrl_valid,
                fr_len: 0,
                src_addr_l: wq,
                dst_addr_l: slot_buf_phys,
                phy_next_l: next_phys,
                src_addr_h: 0,
                dst_addr_h: 0,
                phy_next_h: 0,
            };
            // SAFETY: descriptor slot is inside DMA pool and 4-byte aligned.
            unsafe { ptr::write_volatile(self.desc_ptr(desc_off, i), d) };
        }
        io.fence();

        let head_phys = self.phys_of(desc_off);
        let second_phys = self.phys_of(desc_off + DESC_SIZE);
        Self::dxe_write(io, reg_off + DXE_CH_NEXT_DESC_ADDR_OFF, head_phys);
        Self::dxe_write(io, reg_off + DXE_CH_SRC_ADDR_OFF, wq);
        // Matches `dxe.c:980-982, 1011-1013` (`head->desc->phy_next_l`).
        Self::dxe_write(io, reg_off + DXE_CH_DEST_ADDR_OFF, second_phys);
        Self::dxe_write(io, reg_off + DXE_CH_CTRL_OFF, def_ctrl);
    }

    /// Initialize Pronto v3 DXE hardware, all 4 descriptor rings, CCU IRQ
    /// routing, and channel interrupt masks (`wcn36xx_dxe_init`).
    pub fn init<I: DxeIo>(&mut self, io: &mut I) {
        // Initialize SMSM state (`dxe.c:901-904`): TX_RINGS_EMPTY=1, TX_ENABLE=0.
        io.set_smsm(SMSM_WLAN_TX_RINGS_EMPTY, SMSM_WLAN_TX_ENABLE);

        // Pronto v3 DXE soft-reset via CCU (0x20_4010 bit 2) + enable DMA_CSR (0xa001).
        let sr = io.read32(CCU_SOFT_RESET_OFF);
        io.write32(CCU_SOFT_RESET_OFF, sr | CCU_SOFT_RESET_DXE_BIT);
        io.fence();
        io.write32(CCU_SOFT_RESET_OFF, sr & !CCU_SOFT_RESET_DXE_BIT);
        io.fence();
        Self::dxe_write(io, DXE_REG_CSR_RESET, DXE_DMA_CSR_PRONTO_ENABLE);
        io.fence();

        // Route ch1/ch3 to RX IRQ and ch0/ch4 to TX IRQ in Pronto CCU (`dxe.c:908-911`).
        io.write32(CCU_DXE_INT_SELECT_OFF, CCU_DXE_INT_SELECT_VAL);
        io.fence();

        self.init_tx_ring(io, false);
        self.init_tx_ring(io, true);
        self.init_rx_ring(io, false);
        self.init_rx_ring(io, true);

        // Enable channel interrupts for RX_L, RX_H, TX_L, TX_H (`dxe.c:949-968`).
        let mask = Self::dxe_read(io, DXE_INT_MASK_REG) | INT_MASK_ALL;
        Self::dxe_write(io, DXE_INT_MASK_REG, mask);
        io.fence();

        self.amsdu_acc.clear();
        self.amsdu_bd = None;
        self.running = true;
    }

    /// Quiesce and stop all 4 DXE channels, disable interrupts, and reset DXE
    /// before releasing hardware grants (`wcn36xx_dxe_deinit`).
    pub fn stop<I: DxeIo>(&mut self, io: &mut I) {
        // 1. Mask all 4 channel interrupts.
        let mask = Self::dxe_read(io, DXE_INT_MASK_REG) & !INT_MASK_ALL;
        Self::dxe_write(io, DXE_INT_MASK_REG, mask);

        // 2. Stop all 4 DMA channels explicitly before reset.
        for ch_off in [
            DXE_RX_HIGH_OFFSET,
            DXE_RX_LOW_OFFSET,
            DXE_TX_HIGH_OFFSET,
            DXE_TX_LOW_OFFSET,
        ] {
            Self::dxe_write(io, ch_off + DXE_CH_CTRL_OFF, DXE_CH_CTRL_STOP);
        }

        // 3. Clear any pending interrupt status bits.
        Self::dxe_write(io, DXE_0_INT_CLR, INT_MASK_ALL);
        Self::dxe_write(io, DXE_0_INT_ED_CLR, INT_MASK_ALL);
        Self::dxe_write(io, DXE_0_INT_DONE_CLR, INT_MASK_ALL);
        Self::dxe_write(io, DXE_0_INT_ERR_CLR, INT_MASK_ALL);
        io.fence();

        // 4. Disable DMA_CSR and pulse Pronto CCU DXE soft-reset to quiesce DMA cleanly.
        Self::dxe_write(io, DXE_REG_CSR_RESET, 0);
        let sr = io.read32(CCU_SOFT_RESET_OFF);
        io.write32(CCU_SOFT_RESET_OFF, sr | CCU_SOFT_RESET_DXE_BIT);
        io.fence();
        io.write32(CCU_SOFT_RESET_OFF, sr & !CCU_SOFT_RESET_DXE_BIT);
        io.fence();

        // 5. Mark TX rings empty in SMSM.
        io.set_smsm(SMSM_WLAN_TX_RINGS_EMPTY, SMSM_WLAN_TX_ENABLE);
        io.fence();

        self.amsdu_acc.clear();
        self.amsdu_bd = None;
        self.tx_low.in_flight = 0;
        self.tx_high.in_flight = 0;
        self.running = false;
    }

    /// Enqueue a raw 802.11 frame with a prepared [`TxBd`] onto TX_LOW or TX_HIGH.
    pub fn tx_raw<I: DxeIo>(
        &mut self,
        io: &mut I,
        low_prio: bool,
        bd: &TxBd,
        frame: &[u8],
    ) -> Result<(), DxeError> {
        if frame.len() < 24 || frame.len() > TX_BUF_SIZE {
            return Err(DxeError::InvalidFrameLen);
        }
        // Reclaim completed TX slots first so back-to-back TX works in polling mode.
        self.reap_tx_ring(io, !low_prio);

        let (desc_off, bd_off, buf_off, desc_count, head, wq, ctrl_bd, ctrl_skb, reg_off, def_ctrl) = {
            let r = if low_prio { &self.tx_low } else { &self.tx_high };
            if r.in_flight >= r.desc_count / 2 {
                return Err(DxeError::TxRingFull);
            }
            (
                r.desc_off,
                r.bd_off,
                r.buf_off,
                r.desc_count,
                r.head,
                r.wq,
                r.ctrl_bd,
                r.ctrl_skb,
                r.reg_off,
                r.def_ctrl,
            )
        };

        let pair_idx = head / 2;
        let bd_slot_off = bd_off + pair_idx * TX_BD_SLOT_SIZE;
        let pkt_slot_off = buf_off + pair_idx * TX_BUF_SIZE;

        // Write big-endian-word TX BD bytes and 802.11 MPDU bytes into DMA memory.
        let bd_bytes = bd.to_dma_bytes();
        // SAFETY: `bd_slot_off + TX_BD_SIZE` and `pkt_slot_off + frame.len()` are in-bounds.
        unsafe {
            ptr::copy_nonoverlapping(bd_bytes.as_ptr(), self.buf_ptr(bd_slot_off), TX_BD_SIZE);
            ptr::copy_nonoverlapping(frame.as_ptr(), self.buf_ptr(pkt_slot_off), frame.len());
        }

        let bd_phys = self.phys_of(bd_slot_off);
        let pkt_phys = self.phys_of(pkt_slot_off);
        let desc_bd_ptr = self.desc_ptr(desc_off, head);
        let desc_skb_ptr = self.desc_ptr(desc_off, (head + 1) % desc_count);

        // SAFETY: descriptor addresses are aligned and inside our DMA pool.
        unsafe {
            ptr::write_volatile(&mut (*desc_bd_ptr).src_addr_l, bd_phys);
            ptr::write_volatile(&mut (*desc_bd_ptr).dst_addr_l, wq);
            ptr::write_volatile(&mut (*desc_bd_ptr).fr_len, TX_BD_SIZE as u32);

            ptr::write_volatile(&mut (*desc_skb_ptr).src_addr_l, pkt_phys);
            ptr::write_volatile(&mut (*desc_skb_ptr).dst_addr_l, wq);
            ptr::write_volatile(&mut (*desc_skb_ptr).fr_len, frame.len() as u32);

            // Commit payload & address writes, then arm desc_skb VALID before desc_bd VALID
            // (`dxe.c:825-828`).
            io.fence();
            ptr::write_volatile(&mut (*desc_skb_ptr).ctrl, ctrl_skb);
            io.fence();
            ptr::write_volatile(&mut (*desc_bd_ptr).ctrl, ctrl_bd);
            io.fence();
        }

        let r = if low_prio {
            &mut self.tx_low
        } else {
            &mut self.tx_high
        };
        r.head = (head + 2) % desc_count;
        r.in_flight += 1;

        // Kick DXE channel control register (`dxe.c:843-844`).
        Self::dxe_write(io, reg_off + DXE_CH_CTRL_OFF, def_ctrl);
        io.fence();
        Ok(())
    }

    /// Transmit an 802.11 management frame (Probe Req, Auth, Assoc Req, Deauth)
    /// on TX_HIGH (channel 4).
    pub fn tx_frame_mgmt<I: DxeIo>(
        &mut self,
        io: &mut I,
        frame: &[u8],
        self_sta_index: u8,
        self_dpu_desc_idx: u8,
        is_5ghz: bool,
        is_joining: bool,
    ) -> Result<(), DxeError> {
        let bd = TxBd::for_mgmt(frame, self_sta_index, self_dpu_desc_idx, is_5ghz, is_joining);
        self.tx_raw(io, false, &bd, frame)
    }

    /// Transmit an 802.11 EAPOL data frame on TX_LOW (channel 0).
    /// Pass `encrypt = false` during the initial 4-way handshake and `true`
    /// once the pairwise key is active (e.g., GTK rekeying).
    pub fn tx_frame_eapol<I: DxeIo>(
        &mut self,
        io: &mut I,
        frame: &[u8],
        bss_sta_index: u8,
        bss_dpu_desc_idx: u8,
        ucast_dpu_sign: u8,
        encrypt: bool,
    ) -> Result<(), DxeError> {
        let bd = TxBd::for_data(frame, bss_sta_index, bss_dpu_desc_idx, ucast_dpu_sign, encrypt);
        self.tx_raw(io, true, &bd, frame)
    }

    /// Transmit an 802.11 data frame on TX_LOW (channel 0).
    pub fn tx_frame_data<I: DxeIo>(
        &mut self,
        io: &mut I,
        frame: &[u8],
        bss_sta_index: u8,
        bss_dpu_desc_idx: u8,
        ucast_dpu_sign: u8,
        encrypt: bool,
    ) -> Result<(), DxeError> {
        let bd = TxBd::for_data(frame, bss_sta_index, bss_dpu_desc_idx, ucast_dpu_sign, encrypt);
        self.tx_raw(io, true, &bd, frame)
    }

    /// Acknowledge TX channel interrupts and reclaim completed TX descriptor
    /// pairs on both TX_LOW and TX_HIGH. Returns the number of reclaimed frames.
    pub fn reap_tx<I: DxeIo>(&mut self, io: &mut I) -> usize {
        let int_src = Self::dxe_read(io, DXE_INT_SRC_RAW_REG);
        if (int_src & INT_MASK_CHAN_TX_H) != 0 {
            self.ack_ch_irq(io, DXE_TX_HIGH_OFFSET, INT_MASK_CHAN_TX_H);
        }
        if (int_src & INT_MASK_CHAN_TX_L) != 0 {
            self.ack_ch_irq(io, DXE_TX_LOW_OFFSET, INT_MASK_CHAN_TX_L);
        }
        self.reap_tx_ring(io, false) + self.reap_tx_ring(io, true)
    }

    fn reap_tx_ring<I: DxeIo>(&mut self, io: &mut I, high: bool) -> usize {
        let (desc_off, desc_count, mut tail, mut in_flight) = {
            let r = if high { &self.tx_high } else { &self.tx_low };
            (r.desc_off, r.desc_count, r.tail, r.in_flight)
        };
        let mut reaped = 0;
        while in_flight > 0 {
            // Wait until BOTH BD and SKB descriptors have CTRL_VLD cleared by HW.
            // SAFETY: descriptor slots are in-bounds and aligned.
            let c0 = unsafe { ptr::read_volatile(&(*self.desc_ptr(desc_off, tail)).ctrl) };
            let c1 = unsafe {
                ptr::read_volatile(&(*self.desc_ptr(desc_off, (tail + 1) % desc_count)).ctrl)
            };
            if (c0 & DXE_CTRL_VLD) != 0 || (c1 & DXE_CTRL_VLD) != 0 {
                break;
            }
            tail = (tail + 2) % desc_count;
            in_flight -= 1;
            reaped += 1;
        }
        io.fence();
        let r = if high {
            &mut self.tx_high
        } else {
            &mut self.tx_low
        };
        r.tail = tail;
        r.in_flight = in_flight;
        reaped
    }

    pub fn tx_in_flight(&self) -> (usize, usize) {
        (self.tx_low.in_flight, self.tx_high.in_flight)
    }

    pub fn diag<I: DxeIo>(&self, io: &mut I) -> DxeDiag {
        let tx_l_tail_ctrl = unsafe {
            ptr::read_volatile(&(*self.desc_ptr(self.tx_low.desc_off, self.tx_low.tail)).ctrl)
        };
        DxeDiag {
            int_src: Self::dxe_read(io, DXE_INT_SRC_RAW_REG),
            ch_en: Self::dxe_read(io, DXE_REG_CH_EN),
            ch_done: Self::dxe_read(io, DXE_REG_CH_DONE),
            ch_err: Self::dxe_read(io, DXE_REG_CH_ERR),
            tx_l_status: Self::dxe_read(io, DXE_TX_LOW_OFFSET + DXE_CH_STATUS_OFF),
            tx_l_next: Self::dxe_read(io, DXE_TX_LOW_OFFSET + DXE_CH_NEXT_DESC_ADDR_OFF),
            tx_l_in_flight: self.tx_low.in_flight,
            tx_l_head: self.tx_low.head,
            tx_l_tail: self.tx_low.tail,
            tx_l_tail_ctrl,
            tx_h_in_flight: self.tx_high.in_flight,
            rx_l_status: Self::dxe_read(io, DXE_RX_LOW_OFFSET + DXE_CH_STATUS_OFF),
            rx_h_status: Self::dxe_read(io, DXE_RX_HIGH_OFFSET + DXE_CH_STATUS_OFF),
        }
    }

    fn ack_ch_irq<I: DxeIo>(&self, io: &mut I, reg_off: u64, int_mask: u32) -> u32 {
        let reason = Self::dxe_read(io, reg_off + DXE_CH_STATUS_OFF);
        Self::dxe_write(io, DXE_0_INT_CLR, int_mask);
        if (reason & CH_STAT_INT_ERR_MASK) != 0 {
            Self::dxe_write(io, DXE_0_INT_ERR_CLR, int_mask);
        }
        if (reason & CH_STAT_INT_DONE_MASK) != 0 {
            Self::dxe_write(io, DXE_0_INT_DONE_CLR, int_mask);
        }
        if (reason & CH_STAT_INT_ED_MASK) != 0 {
            Self::dxe_write(io, DXE_0_INT_ED_CLR, int_mask);
        }
        reason
    }

    /// Poll both RX_HIGH (management) and RX_LOW (data/beacons) descriptor
    /// rings, stripping the 76-byte V1 RX BD header and re-arming descriptors.
    pub fn poll_rx<I: DxeIo>(&mut self, io: &mut I) -> Vec<RxPacket> {
        let int_src = Self::dxe_read(io, DXE_INT_SRC_RAW_REG);
        if (int_src & INT_MASK_CHAN_RX_H) != 0 {
            self.ack_ch_irq(io, DXE_RX_HIGH_OFFSET, INT_MASK_CHAN_RX_H);
        }
        if (int_src & INT_MASK_CHAN_RX_L) != 0 {
            self.ack_ch_irq(io, DXE_RX_LOW_OFFSET, INT_MASK_CHAN_RX_L);
        }

        let mut out = Vec::new();
        self.drain_rx_ring(io, true, &mut out);
        self.drain_rx_ring(io, false, &mut out);
        out
    }

    fn drain_rx_ring<I: DxeIo>(&mut self, io: &mut I, high: bool, out: &mut Vec<RxPacket>) {
        let (desc_off, buf_off, desc_count, mut head, wq, ctrl_valid, int_mask, high_prio) = {
            let r = if high { &self.rx_high } else { &self.rx_low };
            (
                r.desc_off,
                r.buf_off,
                r.desc_count,
                r.head,
                r.wq,
                r.ctrl_valid,
                r.int_mask,
                r.high_prio,
            )
        };

        let mut drained = 0usize;
        while drained < desc_count {
            let dptr = self.desc_ptr(desc_off, head);
            // SAFETY: descriptor pointer is aligned and inside DMA pool.
            let ctrl = unsafe { ptr::read_volatile(&(*dptr).ctrl) };
            if (ctrl & DXE_CTRL_VLD) != 0 {
                break;
            }
            // Do not read RX buffer before observing CTRL_VLD cleared (`dma_rmb`).
            io.fence();

            let slot_off = buf_off + head * RX_BUF_SIZE;
            // SAFETY: RX buffer slot is inside DMA pool and owned by host while CTRL_VLD == 0.
            let slot_slice = unsafe { core::slice::from_raw_parts(self.buf_ptr(slot_off), RX_BUF_SIZE) };
            if let Ok(bd) = RxBd::from_dma_bytes(slot_slice) {
                self.handle_rx_bd(bd, slot_slice, high_prio, out);
            }

            // Re-arm the descriptor for hardware reuse (`dxe.c:644-646`).
            let slot_phys = self.phys_of(slot_off);
            // SAFETY: descriptor pointer is valid and aligned.
            unsafe {
                ptr::write_volatile(&mut (*dptr).src_addr_l, wq);
                ptr::write_volatile(&mut (*dptr).dst_addr_l, slot_phys);
                io.fence();
                ptr::write_volatile(&mut (*dptr).ctrl, ctrl_valid);
            }

            head = (head + 1) % desc_count;
            drained += 1;
        }

        if drained > 0 {
            io.fence();
            Self::dxe_write(io, DXE_ENCH_ADDR, int_mask);
            let r = if high {
                &mut self.rx_high
            } else {
                &mut self.rx_low
            };
            r.head = head;
        }
    }

    fn handle_rx_bd(
        &mut self,
        bd: RxBd,
        slot: &[u8],
        high_prio: bool,
        out: &mut Vec<RxPacket>,
    ) {
        let hdr_off = bd.pdu.mpdu_header_off as usize;
        let data_off = bd.pdu.mpdu_data_off as usize;
        let hdr_len = bd.pdu.mpdu_header_len as usize;
        let mpdu_len = bd.pdu.mpdu_len as usize;

        if data_off <= hdr_off || mpdu_len < hdr_len {
            self.amsdu_acc.clear();
            self.amsdu_bd = None;
            return;
        }

        // Chained A-MSDU continuation chunk (`txrx.c:330-340`).
        if bd.asf && !bd.esf {
            if data_off + mpdu_len > slot.len() {
                self.amsdu_acc.clear();
                self.amsdu_bd = None;
                return;
            }
            self.amsdu_acc.extend_from_slice(&slot[data_off..data_off + mpdu_len]);
            if bd.lsf {
                if let Some(first_bd) = self.amsdu_bd.take() {
                    let frame = core::mem::take(&mut self.amsdu_acc);
                    out.push(RxPacket {
                        bd: first_bd,
                        frame,
                        high_prio,
                    });
                } else {
                    self.amsdu_acc.clear();
                }
            }
            return;
        }

        // Standard single-BD MPDU (or first chunk of chained A-MSDU).
        if hdr_off < RX_BD_SIZE || hdr_off + mpdu_len > slot.len() {
            self.amsdu_acc.clear();
            self.amsdu_bd = None;
            return;
        }

        let slice = &slot[hdr_off..hdr_off + mpdu_len];
        if bd.asf && !(bd.lsf && bd.esf) {
            self.amsdu_acc.clear();
            self.amsdu_acc.extend_from_slice(slice);
            self.amsdu_bd = Some(bd);
            return;
        }

        out.push(RxPacket {
            bd,
            frame: slice.to_vec(),
            high_prio,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[derive(Default)]
    struct MockDxeIo {
        writes: Vec<(u64, u32)>,
        smsm: Vec<(u32, u32)>,
        int_src_raw: u32,
        int_mask: u32,
        ch_status: u32,
    }

    impl DxeIo for MockDxeIo {
        fn read32(&mut self, off: u64) -> u32 {
            match off.checked_sub(DXE_BASE_OFF) {
                Some(DXE_INT_SRC_RAW_REG) => self.int_src_raw,
                Some(DXE_INT_MASK_REG) => self.int_mask,
                Some(r)
                    if r == DXE_TX_LOW_OFFSET + DXE_CH_STATUS_OFF
                        || r == DXE_TX_HIGH_OFFSET + DXE_CH_STATUS_OFF
                        || r == DXE_RX_LOW_OFFSET + DXE_CH_STATUS_OFF
                        || r == DXE_RX_HIGH_OFFSET + DXE_CH_STATUS_OFF =>
                {
                    self.ch_status
                }
                _ => 0,
            }
        }

        fn write32(&mut self, off: u64, val: u32) {
            if off == DXE_BASE_OFF + DXE_INT_MASK_REG {
                self.int_mask = val;
            }
            self.writes.push((off, val));
        }

        fn set_smsm(&mut self, set_mask: u32, clear_mask: u32) {
            self.smsm.push((set_mask, clear_mask));
        }

        fn fence(&self) {}
    }

    fn alloc_pool() -> Vec<u8> {
        // 64-byte extra slack for alignment; simulate physical base 0x8b00_0000.
        vec![0u8; REQUIRED_DMA_SIZE + 64]
    }

    fn aligned_ptr(buf: &mut [u8]) -> *mut u8 {
        let p = buf.as_mut_ptr() as usize;
        let aligned = (p + 63) & !63;
        aligned as *mut u8
    }

    #[test]
    fn tx_bd_matches_linux_c_bitfields_and_big_endian_swap() {
        // Golden vector verified directly against Linux `txrx.h` compiled with cc:
        // dpu_ne=1, ub=1, dpu_sign=5, dpu_rf=25, mpdu_header_len=24, mpdu_header_off=40,
        // mpdu_data_off=64, tid=7, bd_ssn=1, mpdu_len=100, queue_id=9, bd_rate=2,
        // ack_policy=1, sta_index=3, dpu_desc_idx=4, tx_bd_sign=0xbdbdbdbd.
        let mut bd = TxBd::default();
        bd.dpu_ne = 1;
        bd.ub = 1;
        bd.dpu_sign = 5;
        bd.dpu_rf = BMU_WQ_TX;
        bd.pdu.mpdu_header_len = 24;
        bd.pdu.mpdu_header_off = 40;
        bd.pdu.mpdu_data_off = 64;
        bd.pdu.tid = 7;
        bd.pdu.bd_ssn = 1;
        bd.pdu.mpdu_len = 100;
        bd.queue_id = 9;
        bd.bd_rate = 2;
        bd.ack_policy = 1;
        bd.sta_index = 3;
        bd.dpu_desc_idx = 4;

        let w = bd.to_words();
        assert_eq!(w[0], 0x19a0_0088);
        assert_eq!(w[1], 0x0000_0000);
        assert_eq!(w[2], 0x0000_0000);
        assert_eq!(w[3], 0x1828_2000);
        assert_eq!(w[4], 0x0064_1700);
        assert_eq!(w[5], 0x0403_6480);
        assert_eq!(w[6], 0xbdbd_bdbd);

        let raw = bd.to_dma_bytes();
        assert_eq!(raw.len(), 40);
        assert_eq!(&raw[0..4], &[0x19, 0xa0, 0x00, 0x88]);
        assert_eq!(&raw[12..16], &[0x18, 0x28, 0x20, 0x00]);
        assert_eq!(&raw[16..20], &[0x00, 0x64, 0x17, 0x00]);
        assert_eq!(&raw[20..24], &[0x04, 0x03, 0x64, 0x80]);
        assert_eq!(&raw[24..28], &[0xbd, 0xbd, 0xbd, 0xbd]);
    }

    #[test]
    fn rx_bd_roundtrip_and_channel_rssi_decode() {
        let mut bd = RxBd::default();
        bd.dpu_ne = 0;
        bd.rx_key_id = 2;
        bd.scan_learn = true;
        bd.reserved0 = 1; // hwch = (1 << 4) | 4 = 20 -> AB_RX_CH_MAP[19] = 149
        bd.rx_ch = 4;
        bd.rf_band = 2; // 5 GHz (rf_band != 1)
        bd.dpu_sign = 3;
        bd.dpu_desc_idx = 11;
        bd.pdu.mpdu_header_off = RX_BD_SIZE as u8;
        bd.pdu.mpdu_header_len = 24;
        bd.pdu.mpdu_data_off = (RX_BD_SIZE + 24) as u16;
        bd.pdu.mpdu_len = 128;
        bd.phy_stat0 = 38u32 << 24; // RSSI = 38 - 100 = -62 dBm
        bd.phy_stat1 = 29u32 << 24; // SNR = 29
        bd.rate_id = 12;

        let bytes = bd.to_dma_bytes();
        assert_eq!(bytes.len(), RX_BD_SIZE);
        let parsed = RxBd::from_dma_bytes(&bytes).unwrap();
        assert_eq!(parsed, bd);
        assert_eq!(parsed.rssi_dbm(), -62);
        assert_eq!(parsed.snr(), 29);
        assert_eq!(parsed.scan_channel(), Some((149, true)));

        // 2.4 GHz channel 6 (rf_band == 1)
        let mut bd24 = bd;
        bd24.rf_band = 1;
        bd24.reserved0 = 0;
        bd24.rx_ch = 6;
        assert_eq!(bd24.scan_channel(), Some((6, false)));
    }

    #[test]
    fn dxe_init_programs_pronto_v3_regs_and_circular_rings() {
        let mut pool = alloc_pool();
        let va = aligned_ptr(&mut pool);
        let phys = 0x8b00_0000u64;
        let mut dxe = unsafe { DxeDma::new(va, phys, REQUIRED_DMA_SIZE).unwrap() };
        let mut io = MockDxeIo::default();

        dxe.init(&mut io);
        assert!(dxe.is_running());

        // SMSM initialized with TX_RINGS_EMPTY set, TX_ENABLE cleared.
        assert_eq!(io.smsm[0], (SMSM_WLAN_TX_RINGS_EMPTY, SMSM_WLAN_TX_ENABLE));
        // Pronto v3 CCU soft-reset + DMA_CSR enable written at 0x20_4010 / 0x20_2000.
        assert!(io.writes.contains(&(CCU_SOFT_RESET_OFF, CCU_SOFT_RESET_DXE_BIT)));
        assert!(io.writes.contains(&(CCU_SOFT_RESET_OFF, 0)));
        assert!(io.writes.contains(&(DXE_BASE_OFF + DXE_REG_CSR_RESET, DXE_DMA_CSR_PRONTO_ENABLE)));
        // CCU interrupt select written at 0x20_50dc with 0x000a_0011.
        assert!(io.writes.contains(&(CCU_DXE_INT_SELECT_OFF, 0x000a_0011)));
        // Pronto v3 TX workqueue 0x06 programmed on TX_L and TX_H.
        assert!(io
            .writes
            .contains(&(DXE_BASE_OFF + DXE_TX_LOW_OFFSET + DXE_CH_DEST_ADDR_OFF, 0x06)));
        assert!(io
            .writes
            .contains(&(DXE_BASE_OFF + DXE_TX_HIGH_OFFSET + DXE_CH_DEST_ADDR_OFF, 0x06)));
        // All 4 interrupts enabled.
        assert_eq!(io.int_mask & INT_MASK_ALL, INT_MASK_ALL);

        // Verify TX_LOW circular descriptor links wrap back to descriptor 0.
        let last = unsafe { ptr::read_volatile(dxe.desc_ptr(TX_L_DESC_OFF, TX_LOW_DESC_COUNT - 1)) };
        assert_eq!(last.phy_next_l, (phys + TX_L_DESC_OFF as u64) as u32);
        assert_eq!(last.dst_addr_l, DXE_WQ_TX_L_PRONTO_V3);

        // Verify RX_LOW descriptors are pre-armed VALID and circularly linked.
        let rx0 = unsafe { ptr::read_volatile(dxe.desc_ptr(RX_L_DESC_OFF, 0)) };
        assert_ne!(rx0.ctrl & DXE_CTRL_VLD, 0);
        assert_eq!(rx0.src_addr_l, DXE_WQ_RX_L);
        assert_eq!(rx0.dst_addr_l, (phys + RX_L_BUF_OFF as u64) as u32);

        // Stop quiesces all 4 channels and resets DXE.
        io.writes.clear();
        dxe.stop(&mut io);
        assert!(!dxe.is_running());
        assert_eq!(io.int_mask & INT_MASK_ALL, 0);
        assert!(io
            .writes
            .contains(&(DXE_BASE_OFF + DXE_RX_LOW_OFFSET + DXE_CH_CTRL_OFF, DXE_CH_CTRL_STOP)));
        assert!(io
            .writes
            .contains(&(DXE_BASE_OFF + DXE_REG_CSR_RESET, 0)));
        assert!(io.writes.contains(&(CCU_SOFT_RESET_OFF, CCU_SOFT_RESET_DXE_BIT)));
    }

    #[test]
    fn tx_and_rx_ring_wraparound_with_reclaim() {
        let mut pool = alloc_pool();
        let va = aligned_ptr(&mut pool);
        let phys = 0x8b00_0000u64;
        let mut dxe = unsafe { DxeDma::new(va, phys, REQUIRED_DMA_SIZE).unwrap() };
        let mut io = MockDxeIo::default();
        dxe.init(&mut io);

        // Fill TX_LOW completely (32 frame pairs = 64 descriptors), verify next returns TxRingFull.
        let frame = [0x08u8; 40];
        for _ in 0..(TX_LOW_DESC_COUNT / 2) {
            dxe.tx_frame_data(&mut io, &frame, 2, 3, 5, true).unwrap();
        }
        assert_eq!(dxe.tx_frame_data(&mut io, &frame, 2, 3, 5, true), Err(DxeError::TxRingFull));
        let diag = dxe.diag(&mut io);
        assert_eq!(diag.tx_l_in_flight, TX_LOW_DESC_COUNT / 2);
        assert_eq!(diag.tx_l_head, 0);
        assert_eq!(diag.tx_l_tail, 0);
        assert_ne!(diag.tx_l_tail_ctrl & DXE_CTRL_VLD, 0);

        // Simulate HW completing all TX_LOW descriptors by clearing CTRL_VLD, then send 12 more
        // frames to exercise ring wraparound past index 16.
        for _ in 0..12 {
            let tail = dxe.tx_low.tail;
            unsafe {
                let d0 = dxe.desc_ptr(TX_L_DESC_OFF, tail);
                let d1 = dxe.desc_ptr(TX_L_DESC_OFF, (tail + 1) % TX_LOW_DESC_COUNT);
                (*d0).ctrl &= !DXE_CTRL_VLD;
                (*d1).ctrl &= !DXE_CTRL_VLD;
            }
            assert_eq!(dxe.reap_tx(&mut io), 1);
            dxe.tx_frame_data(&mut io, &frame, 2, 3, 5, true).unwrap();
        }

        // Exercise RX_HIGH wraparound across 2.5x ring size (40 packets on a 16-slot ring).
        for seq in 0u8..40 {
            let idx = (seq as usize) % RX_HIGH_DESC_COUNT;
            let slot_off = RX_H_BUF_OFF + idx * RX_BUF_SIZE;
            let mut rx_bd = RxBd::default();
            rx_bd.pdu.mpdu_header_off = RX_BD_SIZE as u8;
            rx_bd.pdu.mpdu_header_len = 24;
            rx_bd.pdu.mpdu_data_off = (RX_BD_SIZE + 24) as u16;
            rx_bd.pdu.mpdu_len = 32;
            rx_bd.phy_stat0 = 45u32 << 24;
            let bd_bytes = rx_bd.to_dma_bytes();
            let mut mpdu = [0u8; 32];
            mpdu[0] = 0x80; // beacon
            mpdu[31] = seq;
            unsafe {
                ptr::copy_nonoverlapping(bd_bytes.as_ptr(), dxe.buf_ptr(slot_off), RX_BD_SIZE);
                ptr::copy_nonoverlapping(
                    mpdu.as_ptr(),
                    dxe.buf_ptr(slot_off + RX_BD_SIZE),
                    mpdu.len(),
                );
                (*dxe.desc_ptr(RX_H_DESC_OFF, idx)).ctrl &= !DXE_CTRL_VLD;
            }
            io.int_src_raw = INT_MASK_CHAN_RX_H;
            io.ch_status = CH_STAT_INT_DONE_MASK;
            let pkts = dxe.poll_rx(&mut io);
            assert_eq!(pkts.len(), 1);
            assert!(pkts[0].high_prio);
            assert_eq!(pkts[0].frame.len(), 32);
            assert_eq!(pkts[0].frame[31], seq);
            assert_eq!(pkts[0].bd.rssi_dbm(), -55);
            // Descriptor must be re-armed VALID after reclaim.
            let armed = unsafe { ptr::read_volatile(&(*dxe.desc_ptr(RX_H_DESC_OFF, idx)).ctrl) };
            assert_ne!(armed & DXE_CTRL_VLD, 0);
        }
    }
}
