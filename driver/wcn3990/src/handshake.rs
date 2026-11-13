//! WLFW start-up from service arrival to FW_READY, in ath10k's order (Linux v6.12
//! drivers/net/wireless/ath/ath10k/qmi.c, adc218676eef): server_arrive sends
//! IND_REGISTER, HOST_CAP, MSA_INFO, waits 20 ms, assigns each MSA region, then
//! MSA_READY and CAP. The MSA_READY indication (enchilada has no
//! qcom,no-msa-ready-indicator) starts board data download and the calibration
//! report. After FW_READY, ath10k_core_register reaches ath10k_snoc_hif_power_up:
//! ath10k_hw_power_on (rails and clocks, `Action::PowerUp`), then
//! ath10k_snoc_wlan_enable sends the snoc.c CE/service/shadow WLAN configuration
//! and mission mode (`snoc::configuration`, `Request::Mission`). Mode-on ends
//! here; copy-engine set-up (ath10k_ce_alloc_rri, init_pipes) follows it in Linux.
//!
//! Pure protocol state. The executor publishes the returned request bytes, proves
//! each SCM assignment, supplies the exact verified board data and reports the
//! acknowledged rail votes.
use crate::{
    Error, Result,
    qmi::{Kind, Message},
    qrtr::{Address, Server},
    session::{Session, State as SessionState},
    wlfw::{self, MsaRange, MsaRegion, Request},
};
use alloc::vec::Vec;

/// Local QRTR port of the WLFW client; clear of the TFTP, locator and file ports.
pub const CLIENT_PORT: u32 = 70;
/// ath10k_qmi_event_server_arrive sleeps 20 ms between the MSA info response and
/// the XPU update to keep SDM845 from crashing with a security violation.
pub const MSA_ASSIGN_DELAY_NS: u64 = 20_000_000;
/// Per-request bound. Linux waits 30 s; responses here are a few ms and the whole
/// start-up must fit in the finite watchdog window.
pub const REQUEST_NS: u64 = 2_000_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    Register,
    HostCap,
    MsaInfo,
    MsaAssign,
    MsaReady,
    Capabilities,
    MsaReadyInd,
    BoardData,
    CalReport,
    FwReadyInd,
    PowerUp,
    WlanConfig,
    WlanMode,
    Ready,
}
impl Stage {
    pub const ALL: [Stage; 14] = [
        Stage::Register,
        Stage::HostCap,
        Stage::MsaInfo,
        Stage::MsaAssign,
        Stage::MsaReady,
        Stage::Capabilities,
        Stage::MsaReadyInd,
        Stage::BoardData,
        Stage::CalReport,
        Stage::FwReadyInd,
        Stage::PowerUp,
        Stage::WlanConfig,
        Stage::WlanMode,
        Stage::Ready,
    ];
}

#[derive(Debug, Eq, PartialEq)]
pub enum Action {
    /// Nothing to do until a packet arrives or time passes.
    Wait,
    /// Publish this QRTR packet to the WLFW server. Ownership is already published.
    Send(Vec<u8>),
    /// Assign this region HLOS -> MSS_MSA+WLAN(+WLAN_CE) with SCM, then call `assigned`.
    Assign(MsaRegion),
    /// Supply the exact board data for this capability board ID with `board`.
    Board(u32),
    /// FW_READY received: enable the WLAN rails and clocks, then call `powered`.
    PowerUp,
    /// Mission mode acknowledged.
    Ready,
}

/// WLFW capability identity; Linux defaults absent chip and board IDs to 0xff.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Identity {
    pub chip_id: u32,
    pub chip_family: u32,
    pub board_id: u32,
    pub soc_id: Option<u32>,
    pub fw_version: Option<u32>,
}

/// Cached metadata for compact diagnostics; never request or board bytes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Observed {
    pub stage: Stage,
    pub failure: Option<(Stage, Error)>,
    pub sent: u32,
    pub fw_status: Option<u64>,
    pub host_cap_supported: Option<bool>,
    pub regions: [Option<MsaRegion>; 2],
    pub assigned: usize,
    /// ath10k logs a rejected MSA_READY and continues.
    pub msa_ready_error: Option<Error>,
    pub identity: Option<Identity>,
    pub msa_ready_ind: bool,
    pub fw_ready_ind: bool,
    pub other_indications: u32,
    pub last_indication: Option<u16>,
    pub board_segments: u32,
    pub board_sent: u32,
    /// Error code of a tolerated final BDF_DOWNLOAD result (BDF CRC check).
    pub board_tolerated: Option<u16>,
    /// ath10k ignores the calibration report result.
    pub cal_error: Option<Error>,
    pub started: u64,
    /// FW_READY indication handled (ath10k_snoc_fw_indication).
    pub fw_ready_at: Option<u64>,
    /// Rails and clock acknowledged by the executor.
    pub powered_at: Option<u64>,
    /// WLAN_CFG and WLAN_MODE(mission) acknowledged.
    pub config_at: Option<u64>,
    pub ready_at: Option<u64>,
}

pub struct Handshake {
    session: Session,
    grant: MsaRange,
    stage: Stage,
    regions: Vec<MsaRegion>,
    assign_after: Option<u64>,
    board: Option<Vec<u8>>,
    segment: u32,
    deadline: u64,
    observed: Observed,
}

impl Handshake {
    pub fn new(local: Address, server: Server, grant: MsaRange, now: u64, deadline: u64) -> Result<Self> {
        if deadline <= now {
            return Err(Error::Range);
        }
        Ok(Self {
            session: Session::new(local, server)?,
            grant,
            stage: Stage::Register,
            regions: Vec::new(),
            assign_after: None,
            board: None,
            segment: 0,
            deadline,
            observed: Observed { started: now, ..Observed::default() },
        })
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn observed(&self) -> Observed {
        let mut o = self.observed;
        o.stage = self.stage;
        o
    }
    pub fn failed(&self) -> bool {
        self.observed.failure.is_some()
    }
    fn fail<T>(&mut self, error: Error) -> Result<T> {
        if self.observed.failure.is_none() {
            self.observed.failure = Some((self.stage, error));
        }
        Err(error)
    }
    fn send(&mut self, request: Request<'_>, now: u64) -> Result<Action> {
        let deadline = now.saturating_add(REQUEST_NS).min(self.deadline);
        let bytes = match self.session.prepare(request, now, deadline) {
            Ok(bytes) => bytes,
            Err(e) => return self.fail(e),
        };
        // Ownership is published before the executor can expose any byte.
        if let Err(e) = self.session.publish() {
            return self.fail(e);
        }
        self.observed.sent = self.observed.sent.saturating_add(1);
        Ok(Action::Send(bytes))
    }
    /// Next step at `now`. At most one request is ever outstanding.
    pub fn next(&mut self, now: u64) -> Result<Action> {
        if let Some((_, e)) = self.observed.failure {
            return Err(e);
        }
        if self.stage == Stage::Ready {
            return Ok(Action::Ready);
        }
        if now >= self.deadline {
            return self.fail(Error::Uncertain);
        }
        match self.session.state() {
            SessionState::Idle => {}
            SessionState::Published | SessionState::Uncertain => {
                if self.session.expire(now) {
                    return self.fail(Error::Uncertain);
                }
                return Ok(Action::Wait);
            }
            SessionState::Prepared | SessionState::Exhausted => return self.fail(Error::Correlation),
        }
        match self.stage {
            Stage::Register => self.send(Request::Indications, now),
            Stage::HostCap => self.send(Request::HostCapabilities, now),
            Stage::MsaInfo => self.send(Request::MsaInfo(self.grant), now),
            Stage::MsaAssign => {
                let after = *self.assign_after.get_or_insert(now.saturating_add(MSA_ASSIGN_DELAY_NS));
                if now < after {
                    return Ok(Action::Wait);
                }
                if let Some(region) = self.regions.get(self.observed.assigned) {
                    return Ok(Action::Assign(*region));
                }
                self.stage = Stage::MsaReady;
                self.send(Request::MsaReady, now)
            }
            Stage::MsaReady => self.send(Request::MsaReady, now),
            Stage::Capabilities => self.send(Request::Capabilities, now),
            Stage::MsaReadyInd => {
                if !self.observed.msa_ready_ind {
                    return Ok(Action::Wait);
                }
                self.stage = Stage::BoardData;
                self.next(now)
            }
            Stage::BoardData => {
                let Some(board) = self.board.take() else {
                    let id = self.observed.identity.map_or(0xff, |i| i.board_id);
                    return Ok(Action::Board(id));
                };
                let result = self.send(Request::BoardChunk { board: &board, segment: self.segment }, now);
                self.board = Some(board);
                result
            }
            Stage::CalReport => self.send(Request::CalReport, now),
            Stage::FwReadyInd => {
                if !self.observed.fw_ready_ind {
                    return Ok(Action::Wait);
                }
                self.stage = Stage::PowerUp;
                self.observed.fw_ready_at = Some(now);
                Ok(Action::PowerUp)
            }
            Stage::PowerUp => Ok(Action::PowerUp),
            Stage::WlanConfig => self.send(Request::Configuration(crate::snoc::configuration()), now),
            Stage::WlanMode => self.send(Request::Mission, now),
            Stage::Ready => Ok(Action::Ready),
        }
    }
    /// The executor's definitive SCM success for the region last returned by `next`.
    pub fn assigned(&mut self, region: MsaRegion) -> Result<()> {
        if self.stage != Stage::MsaAssign || self.regions.get(self.observed.assigned) != Some(&region) {
            return self.fail(Error::Correlation);
        }
        self.observed.assigned += 1;
        Ok(())
    }
    /// The executor's acknowledged rail and clock votes for `Action::PowerUp`.
    pub fn powered(&mut self, now: u64) -> Result<()> {
        if self.stage != Stage::PowerUp {
            return self.fail(Error::Correlation);
        }
        self.observed.powered_at = Some(now);
        self.stage = Stage::WlanConfig;
        Ok(())
    }
    /// Exact board data for the board ID requested by `next`.
    pub fn board(&mut self, data: Vec<u8>) -> Result<()> {
        if self.stage != Stage::BoardData || self.board.is_some() {
            return self.fail(Error::Correlation);
        }
        self.observed.board_segments = match wlfw::board_segments(data.len()) {
            Ok(n) => n,
            Err(e) => return self.fail(e),
        };
        self.board = Some(data);
        Ok(())
    }
    /// One QRTR DATA packet addressed to the client port. Failures are recorded
    /// and returned by the next `next` call; the transport itself stays usable.
    pub fn receive(&mut self, bytes: &[u8], now: u64) {
        if self.failed() {
            return;
        }
        if let Err(e) = self.receive_inner(bytes, now) {
            let _ = self.fail::<()>(e);
        }
    }
    fn receive_inner(&mut self, bytes: &[u8], now: u64) -> Result<()> {
        let message = self.session.accept(bytes)?;
        if message.kind == Kind::Indication {
            match message.id {
                wlfw::MSA_READY_IND => self.observed.msa_ready_ind = true,
                wlfw::FW_READY => self.observed.fw_ready_ind = true,
                id => {
                    // Linux has no handler for other indications and drops them.
                    self.observed.other_indications = self.observed.other_indications.saturating_add(1);
                    self.observed.last_indication = Some(id);
                }
            }
            return Ok(());
        }
        self.response(message, now)
    }
    fn response(&mut self, message: Message<'_>, now: u64) -> Result<()> {
        match self.stage {
            Stage::Register => {
                let status = wlfw::registered_status(message)?;
                self.observed.fw_status = status;
                // ath10k_qmi_event_server_arrive: an already ready firmware skips set-up
                // and goes straight to the FW_READY handling (power-up, mode-on).
                if status.is_some_and(|s| s & wlfw::FW_STATUS_READY != 0) {
                    self.stage = Stage::PowerUp;
                    self.observed.fw_ready_at = Some(now);
                } else {
                    self.stage = Stage::HostCap;
                }
            }
            Stage::HostCap => {
                self.observed.host_cap_supported = Some(wlfw::host_capabilities_status(message)?);
                self.stage = Stage::MsaInfo;
            }
            Stage::MsaInfo => {
                self.regions = wlfw::msa_regions(message, self.grant)?;
                for (slot, region) in self.observed.regions.iter_mut().zip(&self.regions) {
                    *slot = Some(*region);
                }
                self.stage = Stage::MsaAssign;
            }
            Stage::MsaReady => {
                if message.id != wlfw::MSA_READY {
                    return Err(Error::Correlation);
                }
                // ath10k_qmi_msa_ready_send_sync_msg logs a rejection and returns 0.
                self.observed.msa_ready_error = message.status().err();
                self.stage = Stage::Capabilities;
            }
            Stage::Capabilities => {
                let caps = wlfw::capabilities(message)?;
                let (chip_id, chip_family) = caps.chip.unwrap_or((0xff, 0));
                let fw_version = message
                    .field(0x13)?
                    .and_then(|b| b.get(..4))
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                self.observed.identity = Some(Identity {
                    chip_id,
                    chip_family,
                    board_id: caps.board.unwrap_or(0xff),
                    soc_id: caps.soc,
                    fw_version,
                });
                self.stage = Stage::MsaReadyInd;
            }
            Stage::BoardData => {
                let end = self.segment + 1 == self.observed.board_segments;
                if let Some(error) = wlfw::board_status(message, end)? {
                    self.observed.board_tolerated = Some(error);
                }
                self.segment += 1;
                self.observed.board_sent = self.segment;
                if end {
                    self.board = None;
                    self.stage = Stage::CalReport;
                }
            }
            Stage::CalReport => {
                if message.id != wlfw::CAL_REPORT {
                    return Err(Error::Correlation);
                }
                // ath10k_qmi_event_msa_ready ignores the report's result.
                self.observed.cal_error = message.status().err();
                self.stage = Stage::FwReadyInd;
            }
            // ath10k_qmi_cfg_send_sync_msg and ath10k_qmi_mode_send_sync_msg: any
            // failure result fails hif_power_up.
            Stage::WlanConfig => {
                if message.id != wlfw::WLAN_CONFIG {
                    return Err(Error::Correlation);
                }
                message.status()?;
                self.observed.config_at = Some(now);
                self.stage = Stage::WlanMode;
            }
            Stage::WlanMode => {
                if message.id != wlfw::WLAN_MODE {
                    return Err(Error::Correlation);
                }
                message.status()?;
                self.observed.ready_at = Some(now);
                self.stage = Stage::Ready;
            }
            _ => return Err(Error::Correlation),
        }
        Ok(())
    }
}
