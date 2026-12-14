// SPDX-License-Identifier: GPL-2.0-only
//! Qualcomm SDM429W (`hoki`) SMD `IPCRTR` <-> QRTR <-> QMI LOC (GNSS) + optional RMTFS/RFSA
//! client and fixed-size `GpsSnapshot` IPC wire codec for `oscar-watch`.
//!
//! Reuses the shared Dross Qualcomm protocol crates without duplicating wire codecs:
//! - [`qcom_ipc::router::Router`] & [`qcom_ipc::qrtr`] for multi-service QRTR routing
//! - [`qcom_ipc::smp2p`] for modem `slave-kernel`/`master-kernel` state bits (SMEM 435/428)
//! - [`qcom_loc::session::Client`] for the QMI LOC (service 16) state machine & decoders
//! - [`qcom_rmtfs::service::Service`] for optional `modemst1`/`modemst2`/`fsg`/`fsc` serving
//!
//! SDM429W modem IPC parameters from `sda429-hoki.dts`:
//! - SMD edge `0` (`qcom,smd-edge = <0>`), remote PID `1`, APCS IPC bit `12` (`0x0b01_1008`),
//!   channel `"IPCRTR"`.
//! - SMP2P inbound item `435` (`0x1b3`), outbound item `428` (`0x1ac`), APCS IPC bit `14`.

extern crate alloc;

use alloc::vec::Vec;

use qcom_ipc::{
    Error as IpcError,
    qrtr::{self, Address, BROADCAST_NODE, CONTROL_PORT, Packet, Server},
    router::{Announcement, Event as RouterEvent, Link, Router},
    smp2p,
};
use qcom_loc::{
    Error as LocError, ids as loc_ids,
    messages::{self as loc_messages, Event as LocEvent, PositionReport, SatelliteReport},
    nmea::{self, Sentence, Talker},
    session::{Client as LocClient, Config as LocConfig, Output as LocOutput, Report as LocReport, Step as LocStep},
};
use qcom_rmtfs::{service::Service as RmtfsService, wire as rmtfs_wire};
use wcn3990::file_service::{Memory as RmtfsMemory, RFSA_PORT, RMTFS_PORT, Services as RmtfsServices};

// ---------------------------------------------------------------------------
// SDM429W (`sda429-hoki.dts`) Modem SMD / SMP2P / QRTR constants
// ---------------------------------------------------------------------------

/// Default local APPS QRTR node ID.
pub const LOCAL_NODE: u32 = 1;

/// Modem SMEM remote host PID (`qcom,remote-pid = <0x01>`).
pub const MODEM_SMEM_HOST: u16 = 1;
/// Modem SMD edge (`qcom,smd-edge = <0x00>`).
pub const MODEM_SMD_EDGE: u32 = 0;
/// APCS IPC doorbell bit for modem SMD (`qcom,ipc = <0xec 0x00 0x0c>`).
pub const MODEM_SMD_IPC_BIT: u32 = 1 << 12;
/// SMD channel carrying QRTR frames (`qcom,smd-channels = "IPCRTR"`).
pub const MODEM_SMD_CHANNEL: &str = "IPCRTR";

/// Modem SMP2P SMEM items (`qcom,smem = <0x1b3 0x1ac>`) and IPC bit (`0x0e`).
pub const MODEM_SMP2P_INBOUND_ITEM: u16 = smp2p::INBOUND_ITEM;
pub const MODEM_SMP2P_OUTBOUND_ITEM: u16 = smp2p::OUTBOUND_ITEM;
pub const MODEM_SMP2P_IPC_BIT: u32 = smp2p::IPC_MASK;

/// Legacy Qualcomm IPC Router control port encoding (`0xffff`).
const LEGACY_CONTROL_PORT: u32 = 0xffff;

/// Well-known QMI service IDs discovered on the modem QRTR link.
pub const DMS_SERVICE: u32 = 2;
pub const RMTFS_SERVICE: u32 = rmtfs_wire::RMTFS_SERVICE; // 14
pub const LOC_SERVICE: u32 = loc_ids::SERVICE; // 16
pub const RFSA_SERVICE: u32 = rmtfs_wire::RFSA_SERVICE; // 28
pub const DHMS_SERVICE: u32 = 34;

/// Fixed host listener ports for optional RMTFS/RFSA serving.
pub const HOST_RMTFS_PORT: u32 = RMTFS_PORT; // 68
pub const HOST_RFSA_PORT: u32 = RFSA_PORT; // 69

// ---------------------------------------------------------------------------
// Fixed-size watch IPC wire format (`oscar-watch` <-> `hoki-gnssd`)
// ---------------------------------------------------------------------------

pub const GPS_MAGIC: u32 = 0x4847_5031; // "HGP1"
pub const GPS_SNAPSHOT_BYTES: usize = 40;
pub const GPS_REQ_BYTES: usize = 16;

pub const GPS_STATE_OFF: u8 = 0;
pub const GPS_STATE_BOOTING: u8 = 1;
pub const GPS_STATE_STARTING: u8 = 2;
pub const GPS_STATE_SEARCHING: u8 = 3;
pub const GPS_STATE_FIX: u8 = 4;
pub const GPS_STATE_FAILED: u8 = 5;
pub const GPS_STATE_RESTARTED: u8 = 6;

/// Request from `oscar-watch` to the GNSS daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpsRequest {
    GetSnapshot,
    Start,
    Stop,
    InjectTime { utc_ms: u64, uncertainty_ms: u32 },
}

impl GpsRequest {
    pub fn encode(self) -> [u8; GPS_REQ_BYTES] {
        let mut out = [0u8; GPS_REQ_BYTES];
        out[0..4].copy_from_slice(&GPS_MAGIC.to_le_bytes());
        match self {
            Self::GetSnapshot => {
                out[4] = 1;
            }
            Self::Start => {
                out[4] = 2;
            }
            Self::Stop => {
                out[4] = 3;
            }
            Self::InjectTime { utc_ms, uncertainty_ms } => {
                out[4] = 4;
                // Store 24-bit uncertainty_ms in [5..8] (up to ~16.7M ms) and full utc_ms in [8..16].
                let unc = uncertainty_ms.min(0x00ff_ffff);
                out[5] = (unc & 0xff) as u8;
                out[6] = ((unc >> 8) & 0xff) as u8;
                out[7] = ((unc >> 16) & 0xff) as u8;
                out[8..16].copy_from_slice(&utc_ms.to_le_bytes());
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < GPS_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != GPS_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::GetSnapshot),
            2 => Some(Self::Start),
            3 => Some(Self::Stop),
            4 => {
                let uncertainty_ms =
                    u32::from(bytes[5]) | (u32::from(bytes[6]) << 8) | (u32::from(bytes[7]) << 16);
                let utc_ms = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
                Some(Self::InjectTime { utc_ms, uncertainty_ms })
            }
            _ => None,
        }
    }
}

/// Compact live GNSS telemetry snapshot sent over fixed-size IPC to `oscar-watch`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpsSnapshot {
    /// True when the latest QMI LOC position report has `SUCCESS` and valid coordinates.
    pub fix: bool,
    /// Latitude in degrees * 1e7 (signed, e.g. 377_749_000 = 37.7749 deg N).
    pub lat_e7: i32,
    /// Longitude in degrees * 1e7 (signed, e.g. -1_224_194_000 = 122.4194 deg W).
    pub lon_e7: i32,
    /// Altitude in decimeters (MSL preferred, else ellipsoid; signed).
    pub alt_dm: i32,
    /// Ground speed in cm/s.
    pub speed_cms: u16,
    /// Horizontal uncertainty radius in decimeters.
    pub hor_unc_dm: u16,
    /// Total satellites in view (from binary `SvInfo` or NMEA `GSV`).
    pub sats_in_view: u8,
    /// Satellites used in the current fix.
    pub sats_used: u8,
    /// Strongest observed satellite C/N0 in dB-Hz.
    pub best_cn0: u8,
    /// UTC timestamp in milliseconds since Unix epoch.
    pub utc_ms: u64,
    /// Session state (`GPS_STATE_*`).
    pub state: u8,
    /// Cumulative NMEA sentences observed during this session.
    pub nmea_count: u32,
}

impl GpsSnapshot {
    pub fn encode(self) -> [u8; GPS_SNAPSHOT_BYTES] {
        let mut out = [0u8; GPS_SNAPSHOT_BYTES];
        out[0..4].copy_from_slice(&GPS_MAGIC.to_le_bytes());
        out[4] = u8::from(self.fix);
        out[5] = self.state;
        out[6] = self.sats_in_view;
        out[7] = self.sats_used;
        out[8] = self.best_cn0;
        out[12..16].copy_from_slice(&self.lat_e7.to_le_bytes());
        out[16..20].copy_from_slice(&self.lon_e7.to_le_bytes());
        out[20..24].copy_from_slice(&self.alt_dm.to_le_bytes());
        out[24..26].copy_from_slice(&self.speed_cms.to_le_bytes());
        out[26..28].copy_from_slice(&self.hor_unc_dm.to_le_bytes());
        out[28..32].copy_from_slice(&self.nmea_count.to_le_bytes());
        out[32..40].copy_from_slice(&self.utc_ms.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < GPS_SNAPSHOT_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != GPS_MAGIC {
            return None;
        }
        Some(Self {
            fix: (bytes[4] & 1) != 0,
            state: bytes[5],
            sats_in_view: bytes[6],
            sats_used: bytes[7],
            best_cn0: bytes[8],
            lat_e7: i32::from_le_bytes(bytes[12..16].try_into().ok()?),
            lon_e7: i32::from_le_bytes(bytes[16..20].try_into().ok()?),
            alt_dm: i32::from_le_bytes(bytes[20..24].try_into().ok()?),
            speed_cms: u16::from_le_bytes(bytes[24..26].try_into().ok()?),
            hor_unc_dm: u16::from_le_bytes(bytes[26..28].try_into().ok()?),
            nmea_count: u32::from_le_bytes(bytes[28..32].try_into().ok()?),
            utc_ms: u64::from_le_bytes(bytes[32..40].try_into().ok()?),
        })
    }
}

// ---------------------------------------------------------------------------
// Modem SMP2P edge helper (`qcom_ipc::smp2p`)
// ---------------------------------------------------------------------------

/// Wrapper around [`qcom_ipc::smp2p::Receiver`] for tracking SDM429W modem
/// `slave-kernel` state transitions (`Ready`, `Handover`, `Fatal`, `StopAck`, `ShutdownAck`).
pub struct ModemSmp2p {
    epoch: u64,
    receiver: smp2p::Receiver,
    handover: bool,
    fatal: bool,
}

impl ModemSmp2p {
    /// Complete 340-byte initial outbound SMP2P image for SMEM item 428 (`master-kernel`).
    pub fn outbound_initial_image() -> [u8; smp2p::ITEM_BYTES] {
        smp2p::outbound_image()
    }

    /// Capture the pre-boot baseline of SMEM item 435 before releasing MSS from reset.
    ///
    /// # Safety
    /// Same requirements as [`qcom_ipc::smp2p::Receiver::before_boot`]: `baseline` must be a
    /// real validated snapshot of SMEM item 435 (or proven unallocated) captured after
    /// quiescing any prior modem run and before starting reset epoch `epoch`.
    pub unsafe fn before_boot(epoch: u64, baseline: Option<smp2p::Snapshot>) -> Result<Self, smp2p::Error> {
        // SAFETY: caller upholds the `Receiver::before_boot` contract.
        let receiver = unsafe { smp2p::Receiver::before_boot(epoch, baseline)? };
        Ok(Self { epoch, receiver, handover: false, fatal: false })
    }

    /// Observe a 340-byte snapshot copied from SMEM item 435 (`slave-kernel`).
    pub fn observe_bytes(&mut self, inbound_340b: &[u8], out_flags: u32) -> Result<smp2p::Effects, smp2p::Error> {
        let snap = smp2p::Snapshot::parse(inbound_340b)?;
        let effects = self.receiver.observe(self.epoch, snap, out_flags)?;
        for ev in effects.events().into_iter().flatten() {
            match ev {
                smp2p::Event::Handover => self.handover = true,
                smp2p::Event::Fatal => self.fatal = true,
                _ => {}
            }
        }
        Ok(effects)
    }

    pub fn qualified_ready(&self) -> bool {
        self.receiver.qualified_ready()
    }

    pub fn handover_seen(&self) -> bool {
        self.handover
    }

    pub fn fatal_seen(&self) -> bool {
        self.fatal
    }
}

// ---------------------------------------------------------------------------
// Service discovery & errors
// ---------------------------------------------------------------------------

/// Well-known modem services detected via QRTR `NEW_SERVER` announcements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiscoveredServices {
    pub loc: Option<Announcement>,
    pub rmtfs: Option<Announcement>,
    pub rfsa: Option<Announcement>,
    pub dms: Option<Announcement>,
    pub dhms: Option<Announcement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GnssError {
    Ipc(IpcError),
    Loc(LocError),
    NotReady,
}

impl From<IpcError> for GnssError {
    fn from(e: IpcError) -> Self {
        Self::Ipc(e)
    }
}

impl From<LocError> for GnssError {
    fn from(e: LocError) -> Self {
        Self::Loc(e)
    }
}

// ---------------------------------------------------------------------------
// `#![no_std]` numeric rounding helpers
// ---------------------------------------------------------------------------

fn round_f64_to_i32(v: f64) -> i32 {
    if v.is_nan() {
        return 0;
    }
    let r = if v >= 0.0 { v + 0.5 } else { v - 0.5 };
    r.clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

fn round_f32_to_i32(v: f32) -> i32 {
    if v.is_nan() {
        return 0;
    }
    let r = if v >= 0.0 { v + 0.5 } else { v - 0.5 };
    r.clamp(i32::MIN as f32, i32::MAX as f32) as i32
}

fn round_f32_to_u16(v: f32) -> u16 {
    if v.is_nan() || v <= 0.0 {
        return 0;
    }
    (v + 0.5).min(u16::MAX as f32) as u16
}

fn round_f32_to_u8(v: f32) -> u8 {
    if v.is_nan() || v <= 0.0 {
        return 0;
    }
    (v + 0.5).min(u8::MAX as f32) as u8
}

fn talker_slot(t: Talker) -> Option<usize> {
    match t {
        Talker::Gp => Some(0),
        Talker::Gl => Some(1),
        Talker::Ga => Some(2),
        Talker::Gb => Some(3),
        _ => None,
    }
}

/// Canonicalize Qualcomm legacy IPC-Router control port `0xffff` -> `CONTROL_PORT`
/// (`0xffff_fffe`) on RX so `qcom_ipc::router::Router` parses both modern QRTR and
/// legacy SDM429W IPCRTR frames seamlessly. Returns `(packet_bytes, saw_legacy_ctrl)`.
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

/// Optionally translate outgoing QRTR v1 `CONTROL_PORT` (`0xffff_fffe`) to legacy `0xffff`
/// when talking to an IPC-Router modem that advertised itself on `0xffff`.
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

fn encode_new_server(local_node: u32, peer_node: u32, service: u32, instance: u32, port: u32) -> Result<Vec<u8>, IpcError> {
    let mut body = Vec::with_capacity(20);
    for w in [4u32, service, instance, local_node, port] {
        body.extend_from_slice(&w.to_le_bytes());
    }
    Packet {
        kind: 4,
        source: Address { node: local_node, port: CONTROL_PORT },
        destination: Address { node: peer_node, port: CONTROL_PORT },
        confirm_rx: false,
        body: &body,
    }
    .encode()
}

// ---------------------------------------------------------------------------
// GnssClient: SMD IPCRTR <-> QRTR Router <-> QMI LOC + optional RMTFS/RFSA
// ---------------------------------------------------------------------------

/// Bridges SMD `IPCRTR` packets into [`qcom_ipc::router::Router`], drives a
/// [`qcom_loc::session::Client`] tracking session, maintains a compact [`GpsSnapshot`],
/// and optionally serves RMTFS/RFSA requests via [`qcom_rmtfs::service::Service`].
pub struct GnssClient {
    local_node: u32,
    router: Router,
    tx_queue: Vec<Vec<u8>>,
    peer_legacy_control: bool,
    discovered: DiscoveredServices,

    loc_config: LocConfig,
    auto_start_loc: bool,
    loc_port: Option<u32>,
    loc_server: Option<Server>,
    loc_client: Option<LocClient>,
    direct_loc: bool,
    direct_tx: u16,

    rmtfs: Option<RmtfsService>,
    rmtfs_advertised: bool,

    snapshot: GpsSnapshot,
    nmea_in_view: [u8; 4],
    saw_binary_sv: bool,
    time_requested: bool,
    last_revision: Option<u32>,
    last_failure: Option<alloc::string::String>,
    loc_rx_count: u32,
    last_loc_msg: (u8, u16),
}

impl GnssClient {
    pub fn new(local_node: u32, loc_config: LocConfig) -> Result<Self, GnssError> {
        let router = Router::new(local_node)?;
        Ok(Self {
            local_node,
            router,
            tx_queue: Vec::new(),
            peer_legacy_control: false,
            discovered: DiscoveredServices::default(),
            loc_config,
            auto_start_loc: true,
            loc_port: None,
            loc_server: None,
            loc_client: None,
            direct_loc: false,
            direct_tx: 100,
            rmtfs: None,
            rmtfs_advertised: false,
            snapshot: GpsSnapshot { state: GPS_STATE_BOOTING, ..GpsSnapshot::default() },
            nmea_in_view: [0; 4],
            saw_binary_sv: false,
            time_requested: false,
            last_revision: None,
            last_failure: None,
            loc_rx_count: 0,
            last_loc_msg: (0, 0),
        })
    }

    pub fn loc_rx_stats(&self) -> (u32, u8, u16) {
        (self.loc_rx_count, self.last_loc_msg.0, self.last_loc_msg.1)
    }

    /// Control whether discovering `LOC_SERVICE` (16) automatically starts a tracking session.
    pub fn set_auto_start_loc(&mut self, enable: bool) {
        self.auto_start_loc = enable;
    }

    /// Force legacy IPC-Router `0xffff` control-port encoding on outgoing QRTR control packets.
    pub fn set_legacy_control(&mut self, enable: bool) {
        self.peer_legacy_control = enable;
    }

    /// Attach an optional [`qcom_rmtfs::service::Service`] to answer modem `modemst1/2/fsg/fsc`
    /// requests arriving on QRTR ports 68 (`RMTFS`) and 69 (`RFSA`).
    /// If QRTR `HELLO` has already completed, binds and advertises RMTFS/RFSA immediately.
    pub fn attach_rmtfs(&mut self, service: RmtfsService) -> Result<(), GnssError> {
        self.rmtfs = Some(service);
        self.rmtfs_advertised = false;
        if let Some(peer_node) = self.router.node() {
            self.bind_and_advertise_rmtfs(peer_node)?;
        }
        Ok(())
    }

    /// Queue the initial QRTR `HELLO` packet to transmit over SMD `IPCRTR`.
    pub fn begin(&mut self) -> Result<(), GnssError> {
        let pkts = self.router.begin()?;
        for pkt in pkts {
            self.push_tx(pkt);
        }
        Ok(())
    }

    /// Drain all queued outbound QRTR packets ready for `SmdChannel::send_packet`.
    pub fn take_tx_smd_packets(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.tx_queue)
    }

    /// Feed one packet received from the modem SMD `IPCRTR` channel into the QRTR router,
    /// optional RMTFS/RFSA host service, and active QMI LOC session.
    pub fn recv_smd_packet(&mut self, pkt: &[u8], now_ms: u64) -> Result<(), GnssError> {
        let (canonical, saw_legacy) = canonicalize_rx_qrtr(pkt);
        if saw_legacy {
            self.peer_legacy_control = true;
        }

        // Intercept DATA packets addressed to our host RMTFS (68) / RFSA (69) listener ports
        // before passing control/client frames to `qcom_ipc::router::Router`.
        if let Ok(parsed) = Packet::parse(&canonical)
            && parsed.kind == 1
            && parsed.destination.node == self.local_node
            && matches!(parsed.destination.port, HOST_RMTFS_PORT | HOST_RFSA_PORT)
        {
            if parsed.confirm_rx {
                let ack = qrtr::resume(parsed.destination, parsed.source)?;
                self.push_tx(ack);
            }
            if let Some(svc) = self.rmtfs.as_mut() {
                svc.receive(parsed.destination.port, parsed.source, parsed.body)?;
            }
            return Ok(());
        }

        let routed = self.router.route(&canonical)?;
        let event = routed.event;
        for tx in routed.transmit {
            self.push_tx(tx);
        }

        match event {
            RouterEvent::None => {}
            RouterEvent::Hello { node } => {
                // Ask the modem nameservice for LOC (16), DMS (2), and DHMS (34).
                for svc_id in [LOC_SERVICE, DMS_SERVICE, DHMS_SERVICE] {
                    if let Ok(lookup) = self.router.browse(svc_id) {
                        self.push_tx(lookup);
                    }
                }
                if self.rmtfs.is_some() && !self.rmtfs_advertised {
                    self.bind_and_advertise_rmtfs(node)?;
                }
            }
            RouterEvent::Announcement(ann) => {
                self.record_announcement(ann);
                if ann.service == LOC_SERVICE && self.auto_start_loc && self.loc_client.is_none() {
                    self.start_loc_session(now_ms)?;
                }
            }
            RouterEvent::Withdrawal(ann) => {
                self.record_withdrawal(ann);
                let loc_lost = ann.service == 0 || ann.service == LOC_SERVICE;
                if loc_lost && let Some(mut client) = self.loc_client.take() {
                    if let Ok(out) = client.note_server_gone(now_ms) {
                        self.apply_loc_output_no_port(out);
                    }
                    if let Some(port) = self.loc_port.take() {
                        let _ = self.router.close(port);
                    }
                    self.loc_server = None;
                }
            }
            RouterEvent::Data { port, .. } => {
                if Some(port) == self.loc_port {
                    self.drain_loc_port(now_ms)?;
                }
            }
        }
        Ok(())
    }

    /// Open a QRTR port to `LOC_SERVICE` (16) and start the QMI LOC tracking session.
    pub fn start_loc_session(&mut self, now_ms: u64) -> Result<(), GnssError> {
        let ann = self.discovered.loc.ok_or(GnssError::NotReady)?;
        if let Some(old_port) = self.loc_port.take() {
            let _ = self.router.close(old_port);
        }
        let port = self.router.open(LOC_SERVICE)?;
        let server = Server {
            service: loc_ids::SERVICE,
            instance: u32::from(loc_ids::VERSION),
            address: ann.address(),
        };
        let local = Address { node: self.local_node, port };
        let mut client = LocClient::new(local, server, self.loc_config)?;
        let out = client.begin(now_ms)?;
        self.loc_port = Some(port);
        self.loc_server = Some(server);
        self.loc_client = Some(client);
        self.direct_loc = false;
        self.handle_loc_output(port, out)?;
        Ok(())
    }

    /// Direct QMI_LOC fallback for SDM429W modems where `SET_ENGINE_LOCK` returns a non-standard
    /// status: skips engine-lock and directly sends `REG_EVENTS` + `START` on a fresh QRTR port.
    fn start_direct_loc(&mut self) -> Result<(), GnssError> {
        let Some(ann) = self.discovered.loc else {
            return Ok(());
        };
        if let Some(old_port) = self.loc_port.take() {
            let _ = self.router.close(old_port);
        }
        let port = self.router.open(LOC_SERVICE)?;
        let server = Server {
            service: loc_ids::SERVICE,
            instance: u32::from(loc_ids::VERSION),
            address: ann.address(),
        };
        self.loc_port = Some(port);
        self.loc_server = Some(server);
        self.loc_client = None;
        self.direct_loc = true;
        self.last_failure = None;
        self.snapshot.state = GPS_STATE_SEARCHING;

        self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
        let nmea_cfg = loc_messages::set_nmea_types(self.direct_tx, loc_ids::nmea_mask::SESSION)?;
        let wire_nmea = self.router.send(port, &nmea_cfg, false)?;
        self.tx_queue.push(wire_nmea);

        self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
        let op_mode = loc_messages::set_operation_mode(
            self.direct_tx,
            loc_ids::operation_mode::STANDALONE,
        )?;
        let wire_mode = self.router.send(port, &op_mode, false)?;
        self.tx_queue.push(wire_mode);

        self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
        let reg = loc_messages::register_events(self.direct_tx, loc_ids::event::SESSION)?;
        let wire_reg = self.router.send(port, &reg, false)?;
        self.tx_queue.push(wire_reg);

        self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
        let start = loc_messages::start(
            self.direct_tx,
            loc_messages::Start {
                session: self.loc_config.session,
                recurrence: loc_ids::recurrence::PERIODIC,
                accuracy: loc_ids::accuracy::HIGH,
                intermediate: loc_ids::intermediate::ON,
                interval_ms: self.loc_config.interval_ms,
            },
        )?;
        let wire_start = self.router.send(port, &start, false)?;
        self.tx_queue.push(wire_start);
        Ok(())
    }

    /// Stop the active QMI LOC session cleanly.
    pub fn stop_loc_session(&mut self, now_ms: u64) -> Result<(), GnssError> {
        let Some(port) = self.loc_port else {
            return Ok(());
        };
        if self.direct_loc {
            self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
            let stop = loc_messages::stop(self.direct_tx, self.loc_config.session)?;
            let wire = self.router.send(port, &stop, false)?;
            self.tx_queue.push(wire);
            self.direct_loc = false;
            self.snapshot.state = GPS_STATE_OFF;
            return Ok(());
        }
        let Some(client) = self.loc_client.as_mut() else {
            return Ok(());
        };
        let out = client.stop(now_ms)?;
        self.handle_loc_output(port, out)?;
        Ok(())
    }

    /// Inject UTC time (e.g. from PM660 hardware RTC) into the running QMI LOC session.
    pub fn inject_time(&mut self, utc_ms: u64, uncertainty_ms: u32, now_ms: u64) -> Result<(), GnssError> {
        let port = self.loc_port.ok_or(GnssError::NotReady)?;
        if self.direct_loc {
            self.direct_tx = self.direct_tx.wrapping_add(1).max(1);
            let inj = loc_messages::inject_utc_time(self.direct_tx, utc_ms, uncertainty_ms)?;
            let wire = self.router.send(port, &inj, false)?;
            self.tx_queue.push(wire);
            self.time_requested = false;
            return Ok(());
        }
        let client = self.loc_client.as_mut().ok_or(GnssError::NotReady)?;
        let out = client.inject_time(utc_ms, uncertainty_ms, now_ms)?;
        self.time_requested = false;
        self.handle_loc_output(port, out)?;
        Ok(())
    }

    /// Advance request/answer timeouts on the active QMI LOC session.
    pub fn tick(&mut self, now_ms: u64) -> Result<(), GnssError> {
        let Some(port) = self.loc_port else {
            return Ok(());
        };
        let Some(client) = self.loc_client.as_mut() else {
            return Ok(());
        };
        let out = client.tick(now_ms)?;
        self.handle_loc_output(port, out)?;
        Ok(())
    }

    /// Poll the optional attached [`qcom_rmtfs::service::Service`], commit shared-buffer
    /// I/O through `memory`, and enqueue any QRTR DATA responses onto the SMD TX queue.
    /// Returns the number of RMTFS/RFSA replies queued.
    pub fn poll_rmtfs(&mut self, memory: &mut impl RmtfsMemory) -> Result<usize, GnssError> {
        let Some(svc) = self.rmtfs.as_mut() else {
            return Ok(0);
        };
        let mut count = 0usize;
        while let Some(reply) = svc.poll(memory)? {
            let pkt = Packet {
                kind: 1,
                source: Address { node: self.local_node, port: reply.local },
                destination: reply.peer,
                confirm_rx: false,
                body: &reply.bytes,
            }
            .encode()?;
            self.tx_queue.push(pkt);
            svc.sent(reply.ticket)?;
            count += 1;
        }
        Ok(count)
    }

    pub fn snapshot(&self) -> GpsSnapshot {
        self.snapshot
    }

    pub fn discovered(&self) -> DiscoveredServices {
        self.discovered
    }

    pub fn loc_step(&self) -> Option<LocStep> {
        self.loc_client.as_ref().map(LocClient::step)
    }

    pub fn link_state(&self) -> Link {
        self.router.link()
    }

    pub fn time_requested(&self) -> bool {
        self.time_requested
    }

    pub fn clear_time_requested(&mut self) {
        self.time_requested = false;
    }

    pub fn last_revision(&self) -> Option<u32> {
        self.last_revision
    }

    pub fn last_failure(&self) -> Option<&str> {
        self.last_failure.as_deref()
    }

    pub fn router(&self) -> &Router {
        &self.router
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    fn push_tx(&mut self, pkt: Vec<u8>) {
        self.tx_queue.push(format_tx_qrtr(pkt, self.peer_legacy_control));
    }

    fn bind_and_advertise_rmtfs(&mut self, peer_node: u32) -> Result<(), GnssError> {
        if let Some(svc) = self.rmtfs.as_mut() {
            svc.bind(peer_node)?;
            let rmtfs_adv = encode_new_server(
                self.local_node,
                peer_node,
                RMTFS_SERVICE,
                rmtfs_wire::RMTFS_RAW_INSTANCE,
                HOST_RMTFS_PORT,
            )?;
            let rfsa_adv = encode_new_server(
                self.local_node,
                peer_node,
                RFSA_SERVICE,
                rmtfs_wire::RFSA_RAW_INSTANCE,
                HOST_RFSA_PORT,
            )?;
            self.push_tx(rmtfs_adv);
            self.push_tx(rfsa_adv);
            self.rmtfs_advertised = true;
        }
        Ok(())
    }

    fn record_announcement(&mut self, ann: Announcement) {
        match ann.service {
            LOC_SERVICE => self.discovered.loc = Some(ann),
            RMTFS_SERVICE => self.discovered.rmtfs = Some(ann),
            RFSA_SERVICE => self.discovered.rfsa = Some(ann),
            DMS_SERVICE => self.discovered.dms = Some(ann),
            DHMS_SERVICE => self.discovered.dhms = Some(ann),
            _ => {}
        }
    }

    fn record_withdrawal(&mut self, ann: Announcement) {
        if ann.service == 0 {
            self.discovered = DiscoveredServices::default();
            return;
        }
        match ann.service {
            LOC_SERVICE => self.discovered.loc = None,
            RMTFS_SERVICE => self.discovered.rmtfs = None,
            RFSA_SERVICE => self.discovered.rfsa = None,
            DMS_SERVICE => self.discovered.dms = None,
            DHMS_SERVICE => self.discovered.dhms = None,
            _ => {}
        }
    }

    fn drain_loc_port(&mut self, now_ms: u64) -> Result<(), GnssError> {
        let Some(port) = self.loc_port else {
            return Ok(());
        };
        let Some(server) = self.loc_server else {
            return Ok(());
        };
        let local = Address { node: self.local_node, port };
        while let Some((_from, body)) = self.router.receive(port)? {
            if self.direct_loc {
                self.loc_rx_count = self.loc_rx_count.saturating_add(1);
                if body.len() >= 5 {
                    self.last_loc_msg = (body[0], u16::from_le_bytes([body[3], body[4]]));
                }
                if let Ok(decoded) = loc_messages::decode(&body) {
                    match decoded.event {
                        LocEvent::Position(pos) => self.apply_position(&pos),
                        LocEvent::Satellites(sv) => self.apply_satellites(&sv),
                        LocEvent::Nmea(text) => self.apply_nmea(text),
                        LocEvent::TimeRequest(_) => {
                            self.time_requested = true;
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let wrapped = Packet {
                kind: 1,
                source: server.address,
                destination: local,
                confirm_rx: false,
                body: &body,
            }
            .encode()?;
            let out = {
                let Some(client) = self.loc_client.as_mut() else {
                    break;
                };
                client.receive(&wrapped, now_ms)?
            };
            self.handle_loc_output(port, out)?;
        }
        Ok(())
    }

    fn handle_loc_output(&mut self, port: u32, out: LocOutput<'_>) -> Result<(), GnssError> {
        for pkt in &out.transmit {
            if let Ok(parsed) = Packet::parse(pkt) {
                if parsed.kind == 1 {
                    let wire = self.router.send(port, parsed.body, false)?;
                    self.tx_queue.push(wire);
                } else if parsed.kind == 6 {
                    // Forward DEL_CLIENT when LOC closes cleanly.
                    let ctrl = Packet {
                        kind: parsed.kind,
                        source: Address { node: self.local_node, port },
                        destination: Address { node: BROADCAST_NODE, port: CONTROL_PORT },
                        confirm_rx: false,
                        body: parsed.body,
                    }
                    .encode()?;
                    self.push_tx(ctrl);
                }
            }
        }
        let mut fallback_lock = false;
        for report in &out.reports {
            if let LocReport::Failed { step: LocStep::GetLock | LocStep::SetLock, .. } = report {
                fallback_lock = true;
            }
        }
        self.apply_reports(out.reports);
        if fallback_lock {
            self.start_direct_loc()?;
        }
        Ok(())
    }

    fn apply_loc_output_no_port(&mut self, out: LocOutput<'_>) {
        self.apply_reports(out.reports);
    }

    fn apply_reports(&mut self, reports: Vec<LocReport<'_>>) {
        for report in reports {
            match report {
                LocReport::Entered(step) => {
                    self.snapshot.state = match step {
                        LocStep::Idle | LocStep::Stop | LocStep::Closed => GPS_STATE_OFF,
                        LocStep::Revision
                        | LocStep::GetLock
                        | LocStep::SetLock
                        | LocStep::GetNmea
                        | LocStep::SetNmea
                        | LocStep::Register
                        | LocStep::Start => GPS_STATE_STARTING,
                        LocStep::Running => {
                            if self.snapshot.fix {
                                GPS_STATE_FIX
                            } else {
                                GPS_STATE_SEARCHING
                            }
                        }
                        LocStep::Failed => GPS_STATE_FAILED,
                        LocStep::Restarted => GPS_STATE_RESTARTED,
                    };
                }
                LocReport::Revision(rev) => {
                    self.last_revision = Some(rev);
                }
                LocReport::Failed { step, cause } => {
                    self.snapshot.fix = false;
                    self.snapshot.state = GPS_STATE_FAILED;
                    self.last_failure = Some(alloc::format!("{step:?}: {cause:?}"));
                }
                LocReport::Restarted => {
                    self.snapshot.fix = false;
                    self.snapshot.state = GPS_STATE_RESTARTED;
                }
                LocReport::Event(decoded) => match decoded.event {
                    LocEvent::Position(pos) => self.apply_position(&pos),
                    LocEvent::Satellites(sv) => self.apply_satellites(&sv),
                    LocEvent::Nmea(text) => self.apply_nmea(text),
                    LocEvent::TimeRequest(_) => {
                        self.time_requested = true;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn apply_position(&mut self, pos: &PositionReport) {
        let has_fix = pos.status == loc_ids::session_status::SUCCESS
            && pos.latitude.is_some()
            && pos.longitude.is_some();
        self.snapshot.fix = has_fix;
        if has_fix {
            self.snapshot.state = GPS_STATE_FIX;
        } else if self.snapshot.state == GPS_STATE_FIX {
            self.snapshot.state = GPS_STATE_SEARCHING;
        }
        if let Some(lat) = pos.latitude {
            self.snapshot.lat_e7 = round_f64_to_i32(lat * 1e7);
        }
        if let Some(lon) = pos.longitude {
            self.snapshot.lon_e7 = round_f64_to_i32(lon * 1e7);
        }
        if let Some(alt_m) = pos.altitude_msl_m.or(pos.altitude_ellipsoid_m) {
            self.snapshot.alt_dm = round_f32_to_i32(alt_m * 10.0);
        }
        if let Some(speed_mps) = pos.speed_mps {
            self.snapshot.speed_cms = round_f32_to_u16(speed_mps * 100.0);
        }
        if let Some(hor_unc_m) = pos.horizontal_uncertainty_m {
            self.snapshot.hor_unc_dm = round_f32_to_u16(hor_unc_m * 10.0);
        }
        if let Some(utc_ms) = pos.utc_ms {
            self.snapshot.utc_ms = utc_ms;
        }
        if let Some(sats) = &pos.satellites_used {
            self.snapshot.sats_used = sats.len().min(255) as u8;
        }
    }

    fn apply_satellites(&mut self, report: &SatelliteReport) {
        self.saw_binary_sv = true;
        self.snapshot.sats_in_view = report.satellites.len().min(255) as u8;
        let mut best = 0u8;
        for sat in &report.satellites {
            if sat.has(loc_ids::sv_valid::SNR) {
                best = best.max(round_f32_to_u8(sat.snr_dbhz));
            }
        }
        self.snapshot.best_cn0 = best;
    }

    fn apply_nmea(&mut self, text: &str) {
        for line in nmea::lines(text) {
            self.snapshot.nmea_count = self.snapshot.nmea_count.saturating_add(1);
            let Ok(sentence) = nmea::parse(line) else {
                continue;
            };
            match sentence {
                Sentence::Gsv(talker, gsv) => {
                    if let Some(slot) = talker_slot(talker) {
                        self.nmea_in_view[slot] = gsv.in_view;
                    }
                    if !self.saw_binary_sv {
                        self.snapshot.sats_in_view =
                            self.nmea_in_view.iter().fold(0u8, |a, b| a.saturating_add(*b));
                    }
                    for sat in &gsv.satellites[..usize::from(gsv.count).min(4)] {
                        if let Some(snr) = sat.snr_dbhz
                            && snr > self.snapshot.best_cn0
                        {
                            self.snapshot.best_cn0 = snr;
                        }
                    }
                }
                Sentence::Gga(_, gga) => {
                    if let Some(sats) = gga.satellites
                        && self.snapshot.sats_used == 0
                    {
                        self.snapshot.sats_used = sats;
                    }
                    if let Some(alt_m) = gga.altitude_m
                        && self.snapshot.alt_dm == 0
                    {
                        self.snapshot.alt_dm = round_f32_to_i32(alt_m * 10.0);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use qcom_ipc::qmi::{Builder as QmiBuilder, Kind as QmiKind, Message as QmiMessage};
    use qcom_loc::messages::Satellite;
    use qcom_rmtfs::{image::Images, plan::Geometry};

    fn make_ctrl_pkt(kind: u32, src_node: u32, dst_node: u32, words: [u32; 5], legacy_ctrl: bool) -> Vec<u8> {
        let mut body = Vec::with_capacity(20);
        for w in words {
            body.extend_from_slice(&w.to_le_bytes());
        }
        let mut pkt = Packet {
            kind,
            source: Address { node: src_node, port: CONTROL_PORT },
            destination: Address { node: dst_node, port: CONTROL_PORT },
            confirm_rx: false,
            body: &body,
        }
        .encode()
        .unwrap();
        if legacy_ctrl {
            pkt[12..16].copy_from_slice(&LEGACY_CONTROL_PORT.to_le_bytes());
            pkt[28..32].copy_from_slice(&LEGACY_CONTROL_PORT.to_le_bytes());
        }
        pkt
    }

    fn make_data_pkt(src: Address, dst: Address, qmi_body: &[u8]) -> Vec<u8> {
        Packet { kind: 1, source: src, destination: dst, confirm_rx: false, body: qmi_body }
            .encode()
            .unwrap()
    }

    fn qmi_ok_response(tx: u16, msg_id: u16) -> Vec<u8> {
        let mut b = QmiBuilder::new(QmiKind::Response, tx, msg_id);
        b.field(loc_ids::tlv::RESULT, &[0, 0, 0, 0]).unwrap();
        b.finish()
    }

    fn qmi_answer_ind(tx: u16, msg_id: u16, extra: Option<(u8, &[u8])>) -> Vec<u8> {
        let mut b = QmiBuilder::new(QmiKind::Indication, tx, msg_id);
        b.field(loc_ids::tlv::STATUS, &loc_ids::status::SUCCESS.to_le_bytes()).unwrap();
        if let Some((tag, val)) = extra {
            b.field(tag, val).unwrap();
        }
        b.finish()
    }

    /// Drive `qcom_loc::session::Client` handshake packets from `GnssClient` to `Step::Running`.
    fn drive_loc_handshake_to_running(gnss: &mut GnssClient, modem_loc: Address, now_ms: &mut u64) {
        let local_port = gnss.loc_port.expect("LOC port opened");
        let local = Address { node: LOCAL_NODE, port: local_port };

        for _ in 0..16 {
            let tx_pkts = gnss.take_tx_smd_packets();
            if tx_pkts.is_empty() {
                break;
            }
            for raw in tx_pkts {
                let p = Packet::parse(&raw).unwrap();
                if p.kind != 1 || p.destination != modem_loc {
                    continue;
                }
                let q = QmiMessage::parse(p.body).unwrap();
                *now_ms += 10;
                // 1. Immediate QMI Response
                let resp = qmi_ok_response(q.transaction, q.id);
                gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &resp), *now_ms).unwrap();

                // 2. Two-stage Answer Indication if applicable
                if loc_ids::msg::two_stage(q.id) {
                    let extra = match q.id {
                        loc_ids::msg::GET_SERVICE_REVISION => {
                            Some((loc_ids::tlv::REVISION, 0x0002_0034u32.to_le_bytes()))
                        }
                        loc_ids::msg::GET_ENGINE_LOCK => {
                            Some((loc_ids::tlv::GET_VALUE, loc_ids::lock::NONE.to_le_bytes()))
                        }
                        loc_ids::msg::GET_NMEA_TYPES => {
                            Some((loc_ids::tlv::GET_VALUE, loc_ids::nmea_mask::SESSION.to_le_bytes()))
                        }
                        _ => None,
                    };
                    let ind = match extra {
                        Some((tag, val)) => qmi_answer_ind(q.transaction, q.id, Some((tag, &val))),
                        None => qmi_answer_ind(q.transaction, q.id, None),
                    };
                    *now_ms += 10;
                    gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &ind), *now_ms).unwrap();
                }
            }
            if gnss.loc_step() == Some(LocStep::Running) {
                break;
            }
        }
        assert_eq!(gnss.loc_step(), Some(LocStep::Running));
    }

    #[test]
    fn smd_qrtr_bridging_service_discovery_and_loc_position_decoding() {
        let mut gnss = GnssClient::new(LOCAL_NODE, LocConfig::default()).unwrap();
        gnss.begin().unwrap();
        let initial = gnss.take_tx_smd_packets();
        assert_eq!(initial.len(), 1);
        assert_eq!(Packet::parse(&initial[0]).unwrap().kind, 2); // HELLO

        let mut now = 100u64;
        // Modem node 0 sends HELLO using legacy 0xffff control port.
        let modem_hello = make_ctrl_pkt(2, 0, BROADCAST_NODE, [2, 0, 0, 0, 0], true);
        gnss.recv_smd_packet(&modem_hello, now).unwrap();
        assert_eq!(gnss.link_state(), Link::Live);
        let after_hello = gnss.take_tx_smd_packets();
        assert!(after_hello.len() >= 4); // HELLO reply + WLFW lookup + LOC/DMS/DHMS browse

        // Modem announces DMS(2), DHMS(34), and LOC(16, v2) at node 0 port 70.
        let dms_adv = make_ctrl_pkt(4, 0, LOCAL_NODE, [4, DMS_SERVICE, 1, 0, 12], true);
        let dhms_adv = make_ctrl_pkt(4, 0, LOCAL_NODE, [4, DHMS_SERVICE, 1, 0, 34], true);
        let loc_adv = make_ctrl_pkt(4, 0, LOCAL_NODE, [4, LOC_SERVICE, 2, 0, 70], true);
        gnss.recv_smd_packet(&dms_adv, now).unwrap();
        gnss.recv_smd_packet(&dhms_adv, now).unwrap();
        gnss.recv_smd_packet(&loc_adv, now).unwrap();

        let disc = gnss.discovered();
        assert_eq!(disc.dms.map(|a| a.port), Some(12));
        assert_eq!(disc.dhms.map(|a| a.port), Some(34));
        assert_eq!(disc.loc.map(|a| a.port), Some(70));

        // Drive QMI LOC startup to Running.
        let modem_loc = Address { node: 0, port: 70 };
        drive_loc_handshake_to_running(&mut gnss, modem_loc, &mut now);
        assert_eq!(gnss.last_revision(), Some(0x0002_0034));
        assert_eq!(gnss.snapshot().state, GPS_STATE_SEARCHING);

        // Inject PM660 RTC time and complete two-stage response + answer.
        let local = Address { node: LOCAL_NODE, port: gnss.loc_port.unwrap() };
        gnss.inject_time(1_765_550_400_000, 500, now).unwrap();
        let tx_time = gnss.take_tx_smd_packets();
        assert_eq!(tx_time.len(), 1);
        let time_qmi = QmiMessage::parse(Packet::parse(&tx_time[0]).unwrap().body).unwrap();
        assert_eq!(time_qmi.id, loc_ids::msg::INJECT_UTC_TIME);
        gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &qmi_ok_response(time_qmi.transaction, time_qmi.id)), now + 5).unwrap();
        gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &qmi_answer_ind(time_qmi.transaction, time_qmi.id, None)), now + 10).unwrap();

        // Feed binary SV_INFO indication (2 satellites, best C/N0 = 38.4 -> 38).
        let sat1 = Satellite {
            valid: loc_ids::sv_valid::SYSTEM | loc_ids::sv_valid::ID | loc_ids::sv_valid::SNR,
            system: loc_ids::sv_system::GPS,
            id: 7,
            snr_dbhz: 31.2,
            ..Satellite::default()
        };
        let sat2 = Satellite {
            valid: loc_ids::sv_valid::SYSTEM | loc_ids::sv_valid::ID | loc_ids::sv_valid::SNR,
            system: loc_ids::sv_system::GLONASS,
            id: 71,
            snr_dbhz: 38.4,
            ..Satellite::default()
        };
        let mut sv_list = vec![2u8];
        sv_list.extend_from_slice(&sat1.encode());
        sv_list.extend_from_slice(&sat2.encode());
        let mut sv_b = QmiBuilder::new(QmiKind::Indication, 0, loc_ids::msg::SV_INFO);
        sv_b.field(loc_ids::tlv::SV_ALTITUDE_ASSUMED, &[0]).unwrap();
        sv_b.field(loc_ids::tlv::SV_LIST, &sv_list).unwrap();
        gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &sv_b.finish()), now + 20).unwrap();

        // Feed NMEA indication.
        let mut nmea_b = QmiBuilder::new(QmiKind::Indication, 0, loc_ids::msg::NMEA);
        nmea_b.field(loc_ids::tlv::NMEA_STRING, b"$GPGSV,1,1,05,07,45,180,31*7B\r\n").unwrap();
        gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &nmea_b.finish()), now + 30).unwrap();

        // Feed QMI_LOC POSITION_REPORT indication.
        let mut pos_b = QmiBuilder::new(QmiKind::Indication, 0, loc_ids::msg::POSITION_REPORT);
        pos_b.field(loc_ids::tlv::POS_STATUS, &loc_ids::session_status::SUCCESS.to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_SESSION, &[1u8]).unwrap();
        pos_b.field(loc_ids::tlv::POS_LATITUDE, &37.7749295f64.to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_LONGITUDE, &(-122.4194155f64).to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_ALT_MSL, &42.6f32.to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_SPEED, &1.45f32.to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_HOR_UNC, &3.2f32.to_le_bytes()).unwrap();
        pos_b.field(loc_ids::tlv::POS_UTC, &1_765_550_401_234u64.to_le_bytes()).unwrap();
        // 4 satellites used: count=4 followed by 4 u16 PRNs
        let mut sats_used = vec![4u8];
        for prn in [7u16, 11, 18, 71] {
            sats_used.extend_from_slice(&prn.to_le_bytes());
        }
        pos_b.field(loc_ids::tlv::POS_SATS_USED, &sats_used).unwrap();
        gnss.recv_smd_packet(&make_data_pkt(modem_loc, local, &pos_b.finish()), now + 40).unwrap();

        let snap = gnss.snapshot();
        assert!(snap.fix);
        assert_eq!(snap.state, GPS_STATE_FIX);
        assert_eq!(snap.lat_e7, 377_749_295);
        assert_eq!(snap.lon_e7, -1_224_194_155);
        assert_eq!(snap.alt_dm, 426);
        assert_eq!(snap.speed_cms, 145);
        assert_eq!(snap.hor_unc_dm, 32);
        assert_eq!(snap.sats_in_view, 2);
        assert_eq!(snap.sats_used, 4);
        assert_eq!(snap.best_cn0, 38);
        assert_eq!(snap.utc_ms, 1_765_550_401_234);
        assert_eq!(snap.nmea_count, 1);
    }

    #[test]
    fn gps_snapshot_and_request_ipc_roundtrip() {
        let snap = GpsSnapshot {
            fix: true,
            lat_e7: 377_749_295,
            lon_e7: -1_224_194_155,
            alt_dm: -150,
            speed_cms: 275,
            hor_unc_dm: 48,
            sats_in_view: 12,
            sats_used: 8,
            best_cn0: 41,
            utc_ms: 1_765_550_401_234,
            state: GPS_STATE_FIX,
            nmea_count: 19,
        };
        let enc = snap.encode();
        assert_eq!(enc.len(), GPS_SNAPSHOT_BYTES);
        assert_eq!(GpsSnapshot::decode(&enc), Some(snap));
        assert_eq!(GpsSnapshot::decode(&[0u8; 8]), None);

        for req in [
            GpsRequest::GetSnapshot,
            GpsRequest::Start,
            GpsRequest::Stop,
            GpsRequest::InjectTime { utc_ms: 1_765_550_400_000, uncertainty_ms: 1_000 },
        ] {
            let enc = req.encode();
            assert_eq!(GpsRequest::decode(&enc), Some(req));
        }
    }

    #[test]
    fn optional_rmtfs_hook_advertises_and_answers_open_request() {
        struct FakeMem(Vec<u8>);
        impl RmtfsMemory for FakeMem {
            fn begin(&mut self) -> qcom_ipc::Result<()> { Ok(()) }
            fn read(&mut self, offset: usize, out: &mut [u8]) -> qcom_ipc::Result<()> {
                out.copy_from_slice(&self.0[offset..offset + out.len()]);
                Ok(())
            }
            fn write(&mut self, offset: usize, bytes: &[u8]) -> qcom_ipc::Result<()> {
                self.0[offset..offset + bytes.len()].copy_from_slice(bytes);
                Ok(())
            }
            fn end(&mut self) -> qcom_ipc::Result<()> { Ok(()) }
        }

        let geom = Geometry::new(0x8800_0000).unwrap();
        let imgs = Images::new(core::array::from_fn(|_| vec![0u8; 512])).unwrap();
        let svc = RmtfsService::new(geom, imgs).unwrap();

        let mut gnss = GnssClient::new(LOCAL_NODE, LocConfig::default()).unwrap();
        gnss.set_auto_start_loc(false);
        gnss.attach_rmtfs(svc).unwrap();
        gnss.begin().unwrap();
        let _ = gnss.take_tx_smd_packets();

        // Modem HELLO triggers host RMTFS/RFSA NEW_SERVER advertisements.
        let modem_hello = make_ctrl_pkt(2, 0, BROADCAST_NODE, [2, 0, 0, 0, 0], false);
        gnss.recv_smd_packet(&modem_hello, 10).unwrap();
        let tx = gnss.take_tx_smd_packets();
        let advs: Vec<u32> = tx
            .iter()
            .filter_map(|b| Packet::parse(b).ok())
            .filter(|p| p.kind == 4)
            .map(|p| u32::from_le_bytes(p.body[4..8].try_into().unwrap()))
            .collect();
        assert!(advs.contains(&RMTFS_SERVICE));
        assert!(advs.contains(&RFSA_SERVICE));

        // Modem sends RMTFS OPEN("/boot/modem_fs1") to port 68.
        let mut open_qmi = QmiBuilder::new(QmiKind::Request, 1, 1);
        open_qmi.field(1, b"/boot/modem_fs1").unwrap();
        let open_pkt = make_data_pkt(
            Address { node: 0, port: 44 },
            Address { node: LOCAL_NODE, port: HOST_RMTFS_PORT },
            &open_qmi.finish(),
        );
        gnss.recv_smd_packet(&open_pkt, 20).unwrap();

        let mut mem = FakeMem(vec![0u8; qcom_rmtfs::plan::BUFFER_BYTES]);
        assert_eq!(gnss.poll_rmtfs(&mut mem).unwrap(), 1);
        let replies = gnss.take_tx_smd_packets();
        assert_eq!(replies.len(), 1);
        let reply_pkt = Packet::parse(&replies[0]).unwrap();
        assert_eq!(reply_pkt.source, Address { node: LOCAL_NODE, port: HOST_RMTFS_PORT });
        assert_eq!(reply_pkt.destination, Address { node: 0, port: 44 });
        let qmi_resp = QmiMessage::parse(reply_pkt.body).unwrap();
        assert_eq!(qmi_resp.kind, QmiKind::Response);
        assert_eq!(qmi_resp.id, 1);
        qmi_resp.status().unwrap();
    }

    #[test]
    fn modem_smp2p_tracks_ready_handover_and_fatal() {
        let out_img = ModemSmp2p::outbound_initial_image();
        assert_eq!(&out_img[0..4], &smp2p::MAGIC.to_le_bytes());

        // SAFETY: test-only synthetic fresh reset epoch with no prior published item.
        let mut smp = unsafe { ModemSmp2p::before_boot(1, None).unwrap() };
        assert!(!smp.qualified_ready());

        // Construct inbound SMEM item 435 with "slave-kernel" entry: Ready (bit 1) + Handover (bit 2).
        let mut inbound = [0u8; smp2p::ITEM_BYTES];
        inbound[0..4].copy_from_slice(&smp2p::MAGIC.to_le_bytes());
        inbound[4..8].copy_from_slice(&0x101u32.to_le_bytes()); // version=1, features=SSR_ACK
        inbound[8..10].copy_from_slice(&1u16.to_le_bytes()); // local_pid = modem (1)
        inbound[10..12].copy_from_slice(&0u16.to_le_bytes()); // remote_pid = apps (0)
        inbound[12..14].copy_from_slice(&16u16.to_le_bytes()); // total_entries = 16
        inbound[14..16].copy_from_slice(&1u16.to_le_bytes()); // valid_entries = 1
        inbound[20..32].copy_from_slice(b"slave-kernel");
        inbound[36..40].copy_from_slice(&(0b110u32).to_le_bytes()); // Ready (1<<1) | Handover (1<<2)

        let eff = smp.observe_bytes(&inbound, 0).unwrap();
        assert!(eff.qualified);
        assert!(smp.qualified_ready());
        assert!(smp.handover_seen());
        assert!(!smp.fatal_seen());

        // Now raise Fatal (bit 0).
        inbound[36..40].copy_from_slice(&(0b111u32).to_le_bytes());
        let _ = smp.observe_bytes(&inbound, 0).unwrap();
        assert!(smp.fatal_seen());
        assert!(!smp.qualified_ready());
    }
}
