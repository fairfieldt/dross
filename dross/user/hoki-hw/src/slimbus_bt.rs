// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm SDM429W (`hoki`) SLIMbus QMI (`0x0301`) + register-mode NGD transport +
//! WCN3990 (`btfm_slim`) bidirectional Bluetooth eSCO audio driver (`SLIMBUS_7_TX` ch 161
//! & `SLIMBUS_7_RX` ch 157).
//!
//! Derived from Qualcomm's `slim-msm.c`, `slim-msm-ngd.c`, `btfm_slim.c`, and
//! `btfm_slim_wcn3990.{c,h}`:
//! - QMI service `0x0301` (`SLIMBUS_QMI_SVC_ID`, v1, inst 0) over ADSP SMD `"IPCRTR"`:
//!   - `0x0020` `SELECT_INSTANCE_REQ` (`tlv 0x01 = instance: u32`, `tlv 0x10 = mode: u32`)
//!   - `0x0021` `POWER_REQ` (`tlv 0x01 = pm_req: u32`, `2 = ACTIVE`, `1 = INACTIVE`)
//! - Register-mode NGD (`NGD_CFG = 1`, no BAM/DMA needed):
//!   - `SLIM_USR_MC_MASTER_CAPABILITY (0x00)` <-> `SLIM_USR_MC_REPORT_SATELLITE (0x01)`
//!   - `SLIM_USR_MC_ADDR_QUERY (0x0D)` -> `SLIM_USR_MC_ADDR_REPLY (0x0E)`
//!   - `SLIM_MSG_MC_REQUEST_VALUE (0x60)` -> `SLIM_MSG_MC_REPLY_VALUE (0x64)`
//!   - `SLIM_MSG_MC_CHANGE_VALUE (0x68)`
//!   - `SLIM_USR_MC_CONNECT_SRC (0x2C)`, `SLIM_USR_MC_CONNECT_SINK (0x2D)`,
//!     `SLIM_USR_MC_DISCONNECT_PORT (0x2E)`
//!   - `SLIM_USR_MC_DEF_ACT_CHAN (0x21)` + `SLIM_USR_MC_RECONFIG_NOW (0x24)`
//!   - `SLIM_USR_MC_CHAN_CTRL (0x23)` + `SLIM_USR_MC_RECONFIG_NOW (0x24)`

extern crate alloc;

use alloc::vec::Vec;
use qcom_ipc::{
    qrtr::{Address, CONTROL_PORT},
    router::{Announcement, Event as RouterEvent, Router},
};
use wcn3990::qmi::{Builder as QmiBuilder, Kind as QmiKind, Message as QmiMessage, Tlvs as QmiTlvs};

// ---------------------------------------------------------------------------
// QMI SLIMbus service (`SLIMBUS_QMI_SVC_ID = 0x0301`) over ADSP SMD `IPCRTR`
// ---------------------------------------------------------------------------

pub const SLIMBUS_QMI_SVC_ID: u32 = 0x0301;
pub const SLIMBUS_QMI_SELECT_INSTANCE_REQ: u16 = 0x0020;
pub const SLIMBUS_QMI_POWER_REQ: u16 = 0x0021;
pub const SLIMBUS_QMI_CHECK_FRAMER_REQ: u16 = 0x0022;

pub const SLIMBUS_MODE_SATELLITE: u32 = 1;
pub const SLIMBUS_MODE_MASTER: u32 = 2;
pub const SLIMBUS_PM_INACTIVE: u32 = 1;
pub const SLIMBUS_PM_ACTIVE: u32 = 2;

const LEGACY_CONTROL_PORT: u32 = 0xffff;

fn canonicalize_rx_qrtr(pkt: &[u8]) -> (Vec<u8>, bool) {
    let mut out = pkt.to_vec();
    let mut legacy = false;
    if out.first() == Some(&1) && out.len() >= 32 {
        for off in [12usize, 28] {
            if u32::from_le_bytes(out[off..off + 4].try_into().unwrap()) == LEGACY_CONTROL_PORT {
                out[off..off + 4].copy_from_slice(&CONTROL_PORT.to_le_bytes());
                legacy = true;
            }
        }
    } else if out.first() == Some(&3) && out.len() >= 16 && out[3] == 0 {
        for off in [10usize, 14] {
            if u16::from_le_bytes(out[off..off + 2].try_into().unwrap()) == 0xffff {
                out[off..off + 2].copy_from_slice(&0xfffeu16.to_le_bytes());
                legacy = true;
            }
        }
    }
    (out, legacy)
}

fn format_tx_qrtr(mut bytes: Vec<u8>, legacy_control: bool) -> Vec<u8> {
    if legacy_control && bytes.first() == Some(&1) && bytes.len() >= 32 {
        for off in [12usize, 28] {
            if u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) == CONTROL_PORT {
                bytes[off..off + 4].copy_from_slice(&LEGACY_CONTROL_PORT.to_le_bytes());
            }
        }
    }
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlimQmiResp {
    pub msg_id: u16,
    pub txn: u16,
    pub result: u16,
    pub error: u16,
}

/// QRTR + QMI client for ADSP's `SLIMBUS_QMI_SVC_ID (0x0301)` service over SMD `IPCRTR`.
pub struct SlimQmiClient {
    router: Router,
    tx_queue: Vec<Vec<u8>>,
    peer_legacy_control: bool,
    client_port: Option<u32>,
    server: Option<Address>,
    discovered: Vec<Announcement>,
    responses: Vec<SlimQmiResp>,
    next_txn: u16,
}

impl SlimQmiClient {
    pub fn new(local_node: u32) -> Option<Self> {
        let router = Router::new(local_node).ok()?;
        Some(Self {
            router,
            tx_queue: Vec::new(),
            peer_legacy_control: false,
            client_port: None,
            server: None,
            discovered: Vec::new(),
            responses: Vec::new(),
            next_txn: 1,
        })
    }

    pub fn begin(&mut self) {
        if let Ok(pkts) = self.router.begin() {
            for p in pkts {
                self.push_tx(p);
            }
        }
    }

    pub fn discovered(&self) -> &[Announcement] {
        &self.discovered
    }

    pub fn slim_server(&self) -> Option<Address> {
        self.server
    }

    pub fn take_tx(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.tx_queue)
    }

    pub fn take_responses(&mut self) -> Vec<SlimQmiResp> {
        core::mem::take(&mut self.responses)
    }

    fn push_tx(&mut self, bytes: Vec<u8>) {
        self.tx_queue.push(format_tx_qrtr(bytes, self.peer_legacy_control));
    }

    pub fn recv_smd_packet(&mut self, pkt: &[u8]) {
        let (canon, legacy) = canonicalize_rx_qrtr(pkt);
        if legacy {
            self.peer_legacy_control = true;
        }
        let Ok(routed) = self.router.route(&canon) else {
            return;
        };
        for tx in routed.transmit {
            self.push_tx(tx);
        }
        match routed.event {
            RouterEvent::Hello { .. } => {
                if let Ok(lookup) = self.router.browse(SLIMBUS_QMI_SVC_ID) {
                    self.push_tx(lookup);
                }
            }
            RouterEvent::Announcement(ann) => {
                self.discovered.push(ann);
                if ann.service == SLIMBUS_QMI_SVC_ID && self.server.is_none() {
                    if let Ok(port) = self.router.open(SLIMBUS_QMI_SVC_ID) {
                        self.client_port = Some(port);
                        self.server = Some(ann.address());
                    }
                }
            }
            RouterEvent::Data { port, .. } if Some(port) == self.client_port => {
                while let Ok(Some((_src, body))) = self.router.receive(port) {
                    if let Some(resp) = decode_qmi_result(&body) {
                        self.responses.push(resp);
                    }
                }
            }
            _ => {}
        }
    }

    fn send_qmi(&mut self, msg_id: u16, tlvs: &[(u8, &[u8])]) -> Option<u16> {
        let _server = self.server?;
        let port = self.client_port?;
        let txn = self.next_txn;
        self.next_txn = self.next_txn.wrapping_add(1).max(1);
        let mut b = QmiBuilder::new(QmiKind::Request, txn, msg_id);
        for &(tag, val) in tlvs {
            b.field(tag, val).ok()?;
        }
        let body = b.finish();
        let pkt = self.router.send(port, &body, false).ok()?;
        self.push_tx(pkt);
        Some(txn)
    }

    /// `SLIMBUS_QMI_SELECT_INSTANCE_REQ_V01 (0x0020)`.
    pub fn send_select_instance(&mut self, instance: u32, adsp_is_master: bool) -> Option<u16> {
        let mode = if adsp_is_master { SLIMBUS_MODE_MASTER } else { SLIMBUS_MODE_SATELLITE };
        self.send_qmi(
            SLIMBUS_QMI_SELECT_INSTANCE_REQ,
            &[(0x01, &instance.to_le_bytes()), (0x10, &mode.to_le_bytes())],
        )
    }

    /// `SLIMBUS_QMI_POWER_REQ_V01 (0x0021)`.
    pub fn send_power_req(&mut self, active: bool) -> Option<u16> {
        let pm = if active { SLIMBUS_PM_ACTIVE } else { SLIMBUS_PM_INACTIVE };
        self.send_qmi(SLIMBUS_QMI_POWER_REQ, &[(0x01, &pm.to_le_bytes())])
    }
}

pub fn decode_qmi_result(body: &[u8]) -> Option<SlimQmiResp> {
    let msg = QmiMessage::parse(body).ok()?;
    let mut result = 0xffffu16;
    let mut error = 0xffffu16;
    for tlv in QmiTlvs::new(msg.body) {
        let (tag, val) = tlv.ok()?;
        if tag == 0x02 && val.len() >= 4 {
            result = u16::from_le_bytes([val[0], val[1]]);
            error = u16::from_le_bytes([val[2], val[3]]);
            break;
        }
    }
    Some(SlimQmiResp { msg_id: msg.id, txn: msg.transaction, result, error })
}

// ---------------------------------------------------------------------------
// Register-mode SLIMbus NGD controller + WCN3990 (`btfm_slim`) SCO TX/RX
// ---------------------------------------------------------------------------

pub const NGD_CFG: u32 = 0x00;
pub const NGD_STATUS: u32 = 0x04;
pub const NGD_RX_MSGQ_CFG: u32 = 0x08;
pub const NGD_INT_EN: u32 = 0x10;
pub const NGD_INT_STAT: u32 = 0x14;
pub const NGD_INT_CLR: u32 = 0x18;
pub const NGD_TX_MSG: u32 = 0x30;
pub const NGD_RX_MSG: u32 = 0x70;

pub const NGD_CFG_ENABLE: u32 = 1 << 0;
pub const NGD_STATUS_LADDR: u32 = 1 << 1;

pub const NGD_INT_RECFG_DONE: u32 = 1 << 24;
pub const NGD_INT_TX_NACKED_2: u32 = 1 << 25;
pub const NGD_INT_MSG_BUF_CONTE: u32 = 1 << 26;
pub const NGD_INT_MSG_TX_INVAL: u32 = 1 << 27;
pub const NGD_INT_IE_VE_CHG: u32 = 1 << 28;
pub const NGD_INT_DEV_ERR: u32 = 1 << 29;
pub const NGD_INT_RX_MSG_RCVD: u32 = 1 << 30;
pub const NGD_INT_TX_MSG_SENT: u32 = 1 << 31;
pub const NGD_INT_ERRORS: u32 =
    NGD_INT_TX_NACKED_2 | NGD_INT_MSG_BUF_CONTE | NGD_INT_MSG_TX_INVAL | NGD_INT_DEV_ERR;

pub const MT_CORE: u8 = 0x0;
pub const MT_DEST_REFERRED_USER: u8 = 0x2;
pub const MT_SRC_REFERRED_USER: u8 = 0x6;
pub const LA_MANAGER: u8 = 0xff;

pub const USR_MASTER_CAPABILITY: u8 = 0x00;
pub const USR_REPORT_SATELLITE: u8 = 0x01;
pub const USR_ADDR_QUERY: u8 = 0x0d;
pub const USR_ADDR_REPLY: u8 = 0x0e;
pub const USR_DEF_ACT_CHAN: u8 = 0x21;
pub const USR_CHAN_CTRL: u8 = 0x23;
pub const USR_RECONFIG_NOW: u8 = 0x24;
pub const USR_GENERIC_ACK: u8 = 0x25;
pub const USR_CONNECT_SRC: u8 = 0x2c;
pub const USR_CONNECT_SINK: u8 = 0x2d;
pub const USR_DISCONNECT_PORT: u8 = 0x2e;

pub const MC_REQUEST_VALUE: u8 = 0x60;
pub const MC_REPLY_VALUE: u8 = 0x64;
pub const MC_CHANGE_VALUE: u8 = 0x68;

pub const ACK_SUCCESS: u8 = 0x20;
pub const SAT_MAGIC_LSB: u8 = 0xd9;
pub const SAT_MAGIC_MSB: u8 = 0xc5;
pub const SAT_MSG_VER: u8 = 0x01;
pub const SAT_MSG_PROT: u8 = 0x01;

// WCN3990 / Apache SLIMbus constants (`btfm_slim_wcn3990.h`, `sdm845-wcn.c`)
pub const WCN3990_IFD_EA: [u8; 6] = [0x00, 0x00, 0x20, 0x02, 0x17, 0x02];
pub const WCN3990_PGD_EA: [u8; 6] = [0x00, 0x01, 0x20, 0x02, 0x17, 0x02];
pub const WCN3990_SLIM_REG_OFFSET: u16 = 0x0800;

pub const CHRK_SB_SLAVE_HW_REV_MSB: u16 = 0x0001;
pub const CHRK_SB_SLAVE_HW_REV_LSB: u16 = 0x0002;
pub const CHRK_SB_PGD_PORT_RX_CFGN0: u16 = 0x0040;
pub const CHRK_SB_PGD_PORT_TX_CFGN0: u16 = 0x0050;
pub const CHRK_SB_PGD_TX_PORT0_MULTI_CHNL_0: u16 = 0x0100;
pub const CHRK_SB_PGD_RX_PORT0_MULTI_CHNL_0: u16 = 0x0180;
pub const CHRK_SB_PGD_PORT_TX_OR_UR_CFGN0: u16 = 0x01f0;

pub const CHRK_PORT_TX_SCO: u8 = 0;
pub const CHRK_PORT_RX_SCO: u8 = 16;
pub const SCO_RX_SHARED_CHAN: u8 = 157;
pub const SCO_TX_SHARED_CHAN: u8 = 161;

pub const fn ngd_base_offset(ctrl_nr: u8, ver: u16) -> u32 {
    if ver != 0 {
        if ctrl_nr % 2 != 0 { 0x1000 } else { 0x2000 }
    } else if ctrl_nr % 2 != 0 {
        0x0800
    } else {
        0x0a00
    }
}

pub const fn element_control(offset: u16, len: u8) -> u16 {
    let slice: u16 = match len {
        0 | 1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => 0,
    };
    (slice | (1 << 3)) | ((offset & 0x0fff) << 4)
}

pub const fn schedule_for_rate(rate_hz: u32) -> Option<(u8, u8)> {
    match rate_hz {
        8_000 => Some((1, 0x91)),
        16_000 => Some((2, 0x92)),
        _ => None,
    }
}

pub fn pack_message(mt: u8, mc: u8, la: u8, payload: &[u8]) -> Vec<u32> {
    let total = 3 + payload.len();
    let hdr = (total as u32) | ((mt as u32) << 5) | ((mc as u32) << 8) | ((la as u32) << 16);
    let mut bytes = Vec::with_capacity((total + 3) & !3);
    bytes.extend_from_slice(&hdr.to_le_bytes()[..3]);
    bytes.extend_from_slice(payload);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
        .collect()
}

pub trait SlimBank {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlimErr {
    Timeout,
    NotFound,
    Nack(u8),
    IrqError(u32),
    UnsupportedRate(u32),
    Malformed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NgdInfo {
    pub ver: u16,
    pub ngd_base: u32,
    pub status: u32,
    pub cap_exchanged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wcn3990SlimInfo {
    pub ifd_la: u8,
    pub pgd_la: u8,
    pub hw_rev_msb: u8,
    pub hw_rev_lsb: u8,
}

pub struct SlimNgd<B: SlimBank> {
    bank: B,
    ngd_base: u32,
    tid: u8,
}

impl<B: SlimBank> SlimNgd<B> {
    pub fn new(bank: B) -> Self {
        Self { bank, ngd_base: 0x1000, tid: 0 }
    }

    pub fn bank(&mut self) -> &mut B {
        &mut self.bank
    }

    pub fn ngd_base(&self) -> u32 {
        self.ngd_base
    }

    fn next_tid(&mut self) -> u8 {
        self.tid = if self.tid == u8::MAX { 1 } else { self.tid + 1 };
        self.tid
    }

    fn read_ngd(&mut self, reg: u32) -> u32 {
        self.bank.read32(self.ngd_base + reg)
    }

    fn write_ngd(&mut self, reg: u32, val: u32) {
        self.bank.write32(self.ngd_base + reg, val);
    }

    fn drain_rx_if_pending(&mut self) -> Option<Vec<u8>> {
        let st = self.read_ngd(NGD_INT_STAT);
        if (st & NGD_INT_RX_MSG_RCVD) == 0 {
            return None;
        }
        let w0 = self.read_ngd(NGD_RX_MSG);
        let len = (w0 & 0x1f) as usize;
        let words = ((len + 3) / 4).clamp(1, 10);
        let mut out = Vec::with_capacity(words * 4);
        out.extend_from_slice(&w0.to_le_bytes());
        for i in 1..words {
            let w = self.read_ngd(NGD_RX_MSG + (i as u32) * 4);
            out.extend_from_slice(&w.to_le_bytes());
        }
        self.write_ngd(NGD_INT_CLR, NGD_INT_RX_MSG_RCVD);
        Some(out)
    }

    fn write_tx_and_wait_sent(&mut self, words: &[u32]) -> Result<(), SlimErr> {
        let stale = self.read_ngd(NGD_INT_STAT);
        if (stale & (NGD_INT_TX_MSG_SENT | NGD_INT_ERRORS | NGD_INT_RECFG_DONE | NGD_INT_IE_VE_CHG)) != 0 {
            self.write_ngd(
                NGD_INT_CLR,
                stale & (NGD_INT_TX_MSG_SENT | NGD_INT_ERRORS | NGD_INT_RECFG_DONE | NGD_INT_IE_VE_CHG),
            );
        }
        for (i, &w) in words.iter().enumerate() {
            self.write_ngd(NGD_TX_MSG + (i as u32) * 4, w);
        }
        for _ in 0..2_000 {
            let st = self.read_ngd(NGD_INT_STAT);
            if (st & NGD_INT_ERRORS) != 0 {
                self.write_ngd(NGD_INT_CLR, st & NGD_INT_ERRORS);
                return Err(SlimErr::IrqError(st));
            }
            if (st & NGD_INT_TX_MSG_SENT) != 0 {
                self.write_ngd(NGD_INT_CLR, NGD_INT_TX_MSG_SENT);
                return Ok(());
            }
            self.bank.delay_us(100);
        }
        Err(SlimErr::Timeout)
    }

    fn wait_rx_frame(&mut self, timeout_ms: u32) -> Result<Vec<u8>, SlimErr> {
        let iters = timeout_ms.saturating_mul(10).max(1);
        for _ in 0..iters {
            if let Some(frame) = self.drain_rx_if_pending() {
                return Ok(frame);
            }
            let st = self.read_ngd(NGD_INT_STAT);
            if (st & NGD_INT_ERRORS) != 0 {
                self.write_ngd(NGD_INT_CLR, st & NGD_INT_ERRORS);
                return Err(SlimErr::IrqError(st));
            }
            self.bank.delay_us(100);
        }
        Err(SlimErr::Timeout)
    }

    fn send_manager_ack(&mut self, mc: u8, tid: u8, payload: &[u8]) -> Result<(), SlimErr> {
        let _ = self.drain_rx_if_pending();
        let words = pack_message(MT_DEST_REFERRED_USER, mc, LA_MANAGER, payload);
        self.write_tx_and_wait_sent(&words)?;
        for _ in 0..8 {
            let rx = self.wait_rx_frame(200)?;
            if rx.len() >= 5 {
                let mt = rx[0] >> 5;
                let rmc = rx[1];
                if mt == MT_SRC_REFERRED_USER && rmc == USR_GENERIC_ACK && rx[3] == tid {
                    if (rx[4] & ACK_SUCCESS) != 0 {
                        return Ok(());
                    }
                    return Err(SlimErr::Nack(rx[4]));
                }
            }
        }
        Err(SlimErr::Timeout)
    }

    /// Initialize NGD in register mode (no BAM/DMA) and perform the satellite capability handshake
    /// with ADSP master framer (`MASTER_CAPABILITY` <-> `REPORT_SATELLITE`).
    pub fn init_satellite(&mut self, ctrl_nr: u8) -> Result<NgdInfo, SlimErr> {
        let ver = (self.bank.read32(0) >> 16) as u16;
        self.ngd_base = ngd_base_offset(ctrl_nr, ver);
        let int_mask = NGD_INT_TX_NACKED_2
            | NGD_INT_MSG_BUF_CONTE
            | NGD_INT_MSG_TX_INVAL
            | NGD_INT_IE_VE_CHG
            | NGD_INT_DEV_ERR
            | NGD_INT_RX_MSG_RCVD
            | NGD_INT_TX_MSG_SENT;

        let st0 = self.read_ngd(NGD_STATUS);
        self.write_ngd(NGD_INT_CLR, 0xffff_ffff);
        self.write_ngd(NGD_INT_EN, int_mask);
        let rx_cfg = self.read_ngd(NGD_RX_MSGQ_CFG);
        self.write_ngd(NGD_RX_MSGQ_CFG, rx_cfg | 0x0001_0000);
        // Enable register mode only (bit 0 = NGD_CFG_ENABLE, bits 1..2 = 0 no BAM).
        self.write_ngd(NGD_CFG, NGD_CFG_ENABLE);

        if (st0 & NGD_STATUS_LADDR) != 0 {
            return Ok(NgdInfo { ver, ngd_base: self.ngd_base, status: st0, cap_exchanged: false });
        }

        // Wait for ADSP master capability message (`mt=6, mc=0`), then reply `REPORT_SATELLITE`.
        let mut saw_cap = false;
        for _ in 0..15 {
            match self.wait_rx_frame(100) {
                Ok(rx) if rx.len() >= 2 => {
                    let mt = rx[0] >> 5;
                    let mc = rx[1];
                    if mt == MT_SRC_REFERRED_USER && mc == USR_MASTER_CAPABILITY {
                        saw_cap = true;
                        break;
                    }
                }
                _ => {
                    if (self.read_ngd(NGD_STATUS) & NGD_STATUS_LADDR) != 0 {
                        break;
                    }
                }
            }
        }
        let mut cap_exchanged = false;
        if saw_cap {
            let sat = pack_message(
                MT_SRC_REFERRED_USER,
                USR_REPORT_SATELLITE,
                LA_MANAGER,
                &[SAT_MAGIC_LSB, SAT_MAGIC_MSB, SAT_MSG_VER, SAT_MSG_PROT],
            );
            for _ in 0..3 {
                if self.write_tx_and_wait_sent(&sat).is_ok() {
                    cap_exchanged = true;
                    break;
                }
                self.bank.delay_us(10_000);
            }
        }
        let status = self.read_ngd(NGD_STATUS);
        if !cap_exchanged && (status & NGD_STATUS_LADDR) == 0 {
            return Err(SlimErr::Timeout);
        }
        Ok(NgdInfo { ver, ngd_base: self.ngd_base, status, cap_exchanged })
    }

    /// Query a SLIMbus slave's logical address by 6-byte Elemental Address (`SLIM_USR_MC_ADDR_QUERY`).
    pub fn addr_query(&mut self, ea: [u8; 6]) -> Result<u8, SlimErr> {
        let _ = self.drain_rx_if_pending();
        let tid = self.next_tid();
        let mut pay = [0u8; 7];
        pay[0] = tid;
        pay[1..7].copy_from_slice(&ea);
        let words = pack_message(MT_DEST_REFERRED_USER, USR_ADDR_QUERY, LA_MANAGER, &pay);
        self.write_tx_and_wait_sent(&words)?;
        for _ in 0..8 {
            let rx = self.wait_rx_frame(200)?;
            if rx.len() >= 11 {
                let mt = rx[0] >> 5;
                let mc = rx[1];
                if mt == MT_SRC_REFERRED_USER && mc == USR_ADDR_REPLY && rx[3] == tid {
                    if rx[4..10] == [0u8; 6] || rx[10] == 0xff {
                        return Err(SlimErr::NotFound);
                    }
                    return Ok(rx[10]);
                }
            }
        }
        Err(SlimErr::Timeout)
    }

    /// Read one 8-bit register from a SLIMbus device (`SLIM_MSG_MC_REQUEST_VALUE`).
    pub fn read_reg(&mut self, la: u8, offset: u16) -> Result<u8, SlimErr> {
        let _ = self.drain_rx_if_pending();
        let tid = self.next_tid();
        let ec = element_control(offset, 1);
        let pay = [tid, (ec & 0xff) as u8, (ec >> 8) as u8];
        let words = pack_message(MT_CORE, MC_REQUEST_VALUE, la, &pay);
        self.write_tx_and_wait_sent(&words)?;
        for _ in 0..8 {
            let rx = self.wait_rx_frame(200)?;
            if rx.len() >= 5 {
                let mt = rx[0] >> 5;
                let mc = rx[1];
                if mt == MT_CORE && mc == MC_REPLY_VALUE && rx[3] == tid {
                    return Ok(rx[4]);
                }
            }
        }
        Err(SlimErr::Timeout)
    }

    /// Write one 8-bit register to a SLIMbus device (`SLIM_MSG_MC_CHANGE_VALUE`).
    pub fn write_reg(&mut self, la: u8, offset: u16, val: u8) -> Result<(), SlimErr> {
        let ec = element_control(offset, 1);
        let pay = [(ec & 0xff) as u8, (ec >> 8) as u8, val];
        let words = pack_message(MT_CORE, MC_CHANGE_VALUE, la, &pay);
        self.write_tx_and_wait_sent(&words)
    }

    pub fn connect_src(&mut self, pgd_la: u8, port: u8, channel: u8) -> Result<(), SlimErr> {
        let tid = self.next_tid();
        self.send_manager_ack(USR_CONNECT_SRC, tid, &[pgd_la, port, channel, tid])
    }

    pub fn connect_sink(&mut self, pgd_la: u8, port: u8, channel: u8) -> Result<(), SlimErr> {
        let tid = self.next_tid();
        self.send_manager_ack(USR_CONNECT_SINK, tid, &[pgd_la, port, channel, tid])
    }

    pub fn disconnect_port(&mut self, pgd_la: u8, port: u8) -> Result<(), SlimErr> {
        let tid = self.next_tid();
        self.send_manager_ack(USR_DISCONNECT_PORT, tid, &[pgd_la, port, tid])
    }

    pub fn define_activate(&mut self, pgd_la: u8, channel: u8, rate_hz: u32) -> Result<(), SlimErr> {
        let (rootexp, prrate) = schedule_for_rate(rate_hz).ok_or(SlimErr::UnsupportedRate(rate_hz))?;
        let tid1 = self.next_tid();
        let def_pay = [
            (1u8 << 5) | (pgd_la & 0x1f), // DATAF_LPCM_AUDIO=1 | client la
            16u8 >> 2,                    // 16-bit samples, coeff=1, auxf=0
            (rootexp << 4) | 1u8,         // rootexp | PROT_AUTO_ISO=1
            prrate,
            tid1,
            channel,
        ];
        self.send_manager_ack(USR_DEF_ACT_CHAN, tid1, &def_pay)?;
        let tid2 = self.next_tid();
        self.send_manager_ack(USR_RECONFIG_NOW, tid2, &[tid2, pgd_la])
    }

    pub fn remove_channel(&mut self, pgd_la: u8, channel: u8) -> Result<(), SlimErr> {
        let tid1 = self.next_tid();
        let rm_pay = [(2u8 << 6) | (pgd_la & 0x1f), tid1, channel]; // SLIM_CH_REMOVE = 2
        self.send_manager_ack(USR_CHAN_CTRL, tid1, &rm_pay)?;
        let tid2 = self.next_tid();
        self.send_manager_ack(USR_RECONFIG_NOW, tid2, &[tid2, pgd_la])
    }

    /// Discover WCN3990 IFD + PGD logical addresses and read `HW_REV_MSB`/`LSB` over SLIMbus.
    pub fn probe_wcn3990(&mut self) -> Result<Wcn3990SlimInfo, SlimErr> {
        let ifd_la = self.addr_query(WCN3990_IFD_EA)?;
        let pgd_la = self.addr_query(WCN3990_PGD_EA)?;
        let hw_rev_msb = self.read_reg(ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_SLAVE_HW_REV_MSB)?;
        let hw_rev_lsb = self.read_reg(ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_SLAVE_HW_REV_LSB)?;
        Ok(Wcn3990SlimInfo { ifd_la, pgd_la, hw_rev_msb, hw_rev_lsb })
    }

    /// Enable WCN3990 SCO TX port 0 and connect it as source of shared channel 161
    /// (leaving channel activation to ADSP Q6AFE `DEVICE_START` on single-controller SDM429W).
    pub fn connect_sco_tx_port(&mut self, info: Wcn3990SlimInfo) -> Result<(), SlimErr> {
        self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_TX_PORT0_MULTI_CHNL_0, 0x01)?;
        self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_PORT_TX_OR_UR_CFGN0, 0x03)?;
        self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_PORT_TX_CFGN0, 0x03)?;
        self.connect_src(info.pgd_la, CHRK_PORT_TX_SCO, SCO_TX_SHARED_CHAN)
    }

    /// Open WCN3990 SCO TX (headset mic -> ADSP `SLIMBUS_7_TX`, port 0, shared ch 161) including
    /// satellite-side channel definition/activation.
    pub fn open_sco_tx(&mut self, info: Wcn3990SlimInfo, rate_hz: u32) -> Result<(), SlimErr> {
        self.connect_sco_tx_port(info)?;
        self.define_activate(info.pgd_la, SCO_TX_SHARED_CHAN, rate_hz)
    }

    /// Disconnect WCN3990 SCO TX port 0 and disable it (symmetric to [`Self::connect_sco_tx_port`],
    /// called after ADSP Q6AFE `DEVICE_STOP` removes the shared channel).
    pub fn disconnect_sco_tx_port(&mut self, info: Wcn3990SlimInfo) {
        let _ = self.disconnect_port(info.pgd_la, CHRK_PORT_TX_SCO);
        let _ = self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_PORT_TX_CFGN0, 0x00);
    }

    /// Close WCN3990 SCO TX (port 0, shared ch 161) including satellite channel removal.
    pub fn close_sco_tx(&mut self, info: Wcn3990SlimInfo) {
        let _ = self.remove_channel(info.pgd_la, SCO_TX_SHARED_CHAN);
        self.disconnect_sco_tx_port(info);
    }

    /// Enable WCN3990 SCO RX port 16 and connect it as sink of shared channel 157
    /// (leaving channel activation to ADSP Q6AFE `DEVICE_START` on single-controller SDM429W).
    pub fn connect_sco_rx_port(&mut self, info: Wcn3990SlimInfo) -> Result<(), SlimErr> {
        self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_RX_PORT0_MULTI_CHNL_0, 0x01)?;
        // CHRK_SB_PGD_PORT_ENABLE (0x1) | CHRK_SB_PGD_PORT_WM_LB (0xB << 1 = 0x16) = 0x17
        self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_PORT_RX_CFGN0, 0x17)?;
        self.connect_sink(info.pgd_la, CHRK_PORT_RX_SCO, SCO_RX_SHARED_CHAN)
    }

    /// Open WCN3990 SCO RX (ADSP `SLIMBUS_7_RX` -> headset earbuds, port 16, shared ch 157)
    /// including satellite-side channel definition/activation.
    pub fn open_sco_rx(&mut self, info: Wcn3990SlimInfo, rate_hz: u32) -> Result<(), SlimErr> {
        self.connect_sco_rx_port(info)?;
        self.define_activate(info.pgd_la, SCO_RX_SHARED_CHAN, rate_hz)
    }

    /// Disconnect WCN3990 SCO RX port 16 and disable it (symmetric to [`Self::connect_sco_rx_port`],
    /// called after ADSP Q6AFE `DEVICE_STOP` removes the shared channel).
    pub fn disconnect_sco_rx_port(&mut self, info: Wcn3990SlimInfo) {
        let _ = self.disconnect_port(info.pgd_la, CHRK_PORT_RX_SCO);
        let _ = self.write_reg(info.ifd_la, WCN3990_SLIM_REG_OFFSET + CHRK_SB_PGD_PORT_RX_CFGN0, 0x00);
    }

    /// Close WCN3990 SCO RX (port 16, shared ch 157) including satellite channel removal.
    pub fn close_sco_rx(&mut self, info: Wcn3990SlimInfo) {
        let _ = self.remove_channel(info.pgd_la, SCO_RX_SHARED_CHAN);
        self.disconnect_sco_rx_port(info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockSlimBank {
        ver: u32,
        status: u32,
        int_stat: u32,
        rx_words: [u32; 4],
        tx_cur: Vec<u8>,
        tx_frames: Vec<Vec<u8>>,
        sent_cap: bool,
    }

    impl MockSlimBank {
        fn new() -> Self {
            Self {
                ver: 0x0002_0000,
                status: 0,
                int_stat: 0,
                rx_words: [0; 4],
                tx_cur: Vec::new(),
                tx_frames: Vec::new(),
                sent_cap: false,
            }
        }
    }

    impl SlimBank for MockSlimBank {
        fn read32(&mut self, offset: u32) -> u32 {
            if offset == 0 {
                return self.ver;
            }
            let r = offset - 0x1000;
            match r {
                NGD_STATUS => self.status,
                NGD_INT_STAT => self.int_stat,
                NGD_RX_MSG => self.rx_words[0],
                0x74 => self.rx_words[1],
                0x78 => self.rx_words[2],
                0x7c => self.rx_words[3],
                _ => 0,
            }
        }

        fn write32(&mut self, offset: u32, value: u32) {
            let r = offset - 0x1000;
            match r {
                NGD_CFG if (value & NGD_CFG_ENABLE) != 0 && !self.sent_cap => {
                    self.sent_cap = true;
                    // Deliver MASTER_CAPABILITY (mt=6, mc=0, la=0xff, len=5)
                    self.rx_words[0] = u32::from_le_bytes([0xc5, USR_MASTER_CAPABILITY, 0xff, 0]);
                    self.int_stat |= NGD_INT_RX_MSG_RCVD;
                }
                NGD_INT_CLR => {
                    self.int_stat &= !value;
                }
                o if (NGD_TX_MSG..NGD_TX_MSG + 40).contains(&o) => {
                    let idx = ((o - NGD_TX_MSG) / 4) as usize;
                    if idx == 0 {
                        self.tx_cur.clear();
                    }
                    self.tx_cur.extend_from_slice(&value.to_le_bytes());
                    let len = (self.tx_cur[0] & 0x1f) as usize;
                    if self.tx_cur.len() >= len {
                        let frame = self.tx_cur[..len].to_vec();
                        self.tx_frames.push(frame.clone());
                        self.int_stat |= NGD_INT_TX_MSG_SENT;
                        let mt = frame[0] >> 5;
                        let mc = frame[1];
                        if mt == MT_SRC_REFERRED_USER && mc == USR_REPORT_SATELLITE {
                            self.status |= NGD_STATUS_LADDR;
                        } else if mt == MT_DEST_REFERRED_USER && mc == USR_ADDR_QUERY {
                            let tid = frame[3];
                            let la = if frame[4..10] == WCN3990_IFD_EA { 0x0a } else { 0x0b };
                            let mut rep = [0u8; 16];
                            rep[0] = (MT_SRC_REFERRED_USER << 5) | 11;
                            rep[1] = USR_ADDR_REPLY;
                            rep[2] = LA_MANAGER;
                            rep[3] = tid;
                            rep[4..10].copy_from_slice(&frame[4..10]);
                            rep[10] = la;
                            for i in 0..3 {
                                self.rx_words[i] = u32::from_le_bytes(rep[i * 4..i * 4 + 4].try_into().unwrap());
                            }
                            self.int_stat |= NGD_INT_RX_MSG_RCVD;
                        } else if mt == MT_CORE && mc == MC_REQUEST_VALUE {
                            let tid = frame[3];
                            let ec = u16::from_le_bytes([frame[4], frame[5]]);
                            let reg = (ec >> 4) & 0x0fff;
                            let val = if reg == 0x801 { 0x21 } else { 0x04 };
                            self.rx_words[0] = u32::from_le_bytes([5, MC_REPLY_VALUE, frame[2], tid]);
                            self.rx_words[1] = val as u32;
                            self.int_stat |= NGD_INT_RX_MSG_RCVD;
                        } else if mt == MT_DEST_REFERRED_USER {
                            let tid = match mc {
                                USR_DEF_ACT_CHAN => frame[7],
                                USR_CHAN_CTRL => frame[4],
                                USR_RECONFIG_NOW => frame[3],
                                USR_CONNECT_SRC | USR_CONNECT_SINK => frame[6],
                                USR_DISCONNECT_PORT => frame[5],
                                _ => 0,
                            };
                            self.rx_words[0] = u32::from_le_bytes([0xc5, USR_GENERIC_ACK, LA_MANAGER, tid]);
                            self.rx_words[1] = ACK_SUCCESS as u32;
                            self.int_stat |= NGD_INT_RX_MSG_RCVD;
                        }
                        self.tx_cur.clear();
                    }
                }
                _ => {}
            }
        }

        fn delay_us(&mut self, _us: u32) {}
    }

    #[test]
    fn ngd_init_probe_and_bidirectional_sco_roundtrip() {
        let mut ngd = SlimNgd::new(MockSlimBank::new());
        let init = ngd.init_satellite(1).unwrap();
        assert_eq!(init.ver, 2);
        assert_eq!(init.ngd_base, 0x1000);
        assert!(init.cap_exchanged);
        assert_ne!(init.status & NGD_STATUS_LADDR, 0);

        let wcn = ngd.probe_wcn3990().unwrap();
        assert_eq!(wcn.ifd_la, 0x0a);
        assert_eq!(wcn.pgd_la, 0x0b);
        assert_eq!((wcn.hw_rev_msb, wcn.hw_rev_lsb), (0x21, 0x04));

        ngd.open_sco_tx(wcn, 8_000).unwrap();
        ngd.open_sco_rx(wcn, 8_000).unwrap();
        ngd.close_sco_rx(wcn);
        ngd.close_sco_tx(wcn);

        // Also test AFE-owned channel path (connect/disconnect without satellite define_activate).
        ngd.connect_sco_tx_port(wcn).unwrap();
        ngd.connect_sco_rx_port(wcn).unwrap();
        ngd.disconnect_sco_rx_port(wcn);
        ngd.disconnect_sco_tx_port(wcn);

        // Verify key frames: CONNECT_SRC ch 161, CONNECT_SINK ch 157, and IFD register writes.
        assert!(ngd.bank().tx_frames.iter().any(|f| f[1] == USR_CONNECT_SRC && f[4] == 0 && f[5] == 161));
        assert!(ngd.bank().tx_frames.iter().any(|f| f[1] == USR_CONNECT_SINK && f[4] == 16 && f[5] == 157));
        assert!(ngd.bank().tx_frames.iter().any(|f| f[1] == MC_CHANGE_VALUE && f[5] == 0x17));
    }

    #[test]
    fn qmi_select_instance_and_power_encode_decode() {
        let mut b = QmiBuilder::new(QmiKind::Response, 3, SLIMBUS_QMI_POWER_REQ);
        b.field(0x02, &[0, 0, 0, 0]).unwrap();
        let r = decode_qmi_result(&b.finish()).unwrap();
        assert_eq!(r, SlimQmiResp { msg_id: SLIMBUS_QMI_POWER_REQ, txn: 3, result: 0, error: 0 });
        assert_eq!(schedule_for_rate(8_000), Some((1, 0x91)));
        assert_eq!(schedule_for_rate(16_000), Some((2, 0x92)));
        assert_eq!(schedule_for_rate(48_000), None);
    }
}
