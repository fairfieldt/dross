//! The host: an event-driven state machine over the HCI codec.
//!
//! The caller owns time and I/O. Every call that can start a timer takes `now`, a monotonic
//! millisecond count; [`Host::next_deadline`] says when [`Host::tick`] must next run. Every wait is
//! bounded: a command by [`Config::command_timeout_ms`], a scan by its duration, a connection by
//! [`ConnectConfig::timeout_ms`] and then the cancel, an ATT request by [`Config::att_timeout_ms`],
//! a disconnect by [`Config::disconnect_timeout_ms`].
//!
//! Flow control (Vol 4 Part E §4.4, §4.1): commands go out while the controller's
//! Num_HCI_Command_Packets allows, one at a time, starting from one after power-on or reset. ACL
//! packets go out while buffers from LE_Read_Buffer_Size remain; Number_Of_Completed_Packets
//! returns them, and a disconnect returns all of that connection's.

use alloc::vec::Vec;

use crate::Error;
use crate::addr::{Address, AddressKind, Peer};
use crate::att::{self, AttributeData, ErrorResponse, Uuid};
use crate::discovery::{Device, RssiHistogram, Table};
use crate::hci::{
    self, BufferSize, Command, ConnectionParameters, Event, LeBufferSize, LeConnectionComplete, LocalVersion,
    PacketType, ScanParameters, status,
};
use crate::l2cap::{self, Reassembler};
use crate::smp::{self, Bond};
use crate::scan::ScanStats;
pub use crate::scan::{Rssi, ScanSummary};

/// Monotonic time in milliseconds, from the caller.
pub type Millis = u64;

/// Upper bound for every timeout and scan duration: the ATT transaction timeout (Vol 3 Part F
/// §3.3.3).
pub const MAX_TIMEOUT_MS: u32 = 30_000;
/// The most devices [`Host::connect_any`] waits for: what small controllers' Filter Accept Lists hold.
pub const MAX_ACCEPTED: usize = 8;

/// Smallest LE ACL buffer a controller may report (Vol 4 Part E §7.8.2: 0x001B).
pub const MIN_LE_ACL_LENGTH: u16 = 27;

/// BR/EDR devices a discovery asks names of ([`DiscoveryConfig::names`]).
pub const MAX_NAMES: usize = 6;
/// From Remote_Name_Request's Command Status to its Remote Name Request Complete: the default
/// Page_Timeout (5.12 s, §7.3.16) and a margin.
pub const NAME_TIMEOUT_MS: u32 = 6000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// From queueing a command to its Command Complete or Command Status.
    pub command_timeout_ms: u32,
    /// From an ATT request to its response; on expiry the link is disconnected.
    pub att_timeout_ms: u32,
    /// From Disconnect's Command Status to Disconnection Complete.
    pub disconnect_timeout_ms: u32,
    /// The ATT_MTU this host offers, 23 to 517.
    pub att_mtu: u16,
}

impl Default for Config {
    fn default() -> Self {
        Config { command_timeout_ms: 1000, att_timeout_ms: 3000, disconnect_timeout_ms: 3000, att_mtu: 247 }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), Error> {
        let t = 1..=MAX_TIMEOUT_MS;
        let ok = t.contains(&self.command_timeout_ms)
            && t.contains(&self.att_timeout_ms)
            && t.contains(&self.disconnect_timeout_ms)
            && (att::DEFAULT_MTU..=att::MAX_MTU).contains(&self.att_mtu);
        if ok { Ok(()) } else { Err(Error::InvalidParameter) }
    }
}

/// A passive scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanConfig {
    /// LE_Scan_Interval and LE_Scan_Window, 0.625 ms units (Vol 4 Part E §7.8.10).
    pub interval: u16,
    pub window: u16,
    /// From scan enable complete to scan disable, 1 to [`MAX_TIMEOUT_MS`].
    pub duration_ms: u32,
    /// The known peer to look for, if any.
    pub peer: Option<Peer>,
    /// Fresh random bytes keying the distinct-advertiser digest; use new ones for every scan.
    pub key: [u8; 16],
}

impl ScanConfig {
    /// 30 ms of every 60 ms.
    pub fn new(duration_ms: u32, peer: Option<Peer>, key: [u8; 16]) -> Self {
        ScanConfig { interval: 0x0060, window: 0x0030, duration_ms, peer, key }
    }
}

/// Device discovery: an active LE scan, then a BR/EDR inquiry. Either part may be left out; a
/// controller without LE runs only the inquiry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveryConfig {
    /// LE_Scan_Interval and LE_Scan_Window, 0.625 ms units.
    pub interval: u16,
    pub window: u16,
    /// Length of the LE scan, up to [`MAX_TIMEOUT_MS`]; 0 for none.
    pub le_ms: u32,
    /// Send scan requests, so names in scan responses are seen. Uses the random address if one is
    /// set, else the public one.
    pub active: bool,
    /// Inquiry_Length in 1.28 s units, up to 0x30; 0 for no inquiry.
    pub inquiry_length: u8,
    /// After the inquiry, ask BR/EDR devices that sent no name for theirs (Remote_Name_Request),
    /// input devices first, up to [`MAX_NAMES`], each bounded by [`NAME_TIMEOUT_MS`]. Controllers
    /// before 2.1 send no extended inquiry response, so this is the only way to their names.
    pub names: bool,
}

impl DiscoveryConfig {
    /// 5 s of active LE scanning, then a 5.12 s inquiry, no name requests.
    pub fn new() -> Self {
        DiscoveryConfig { interval: 0x0060, window: 0x0030, le_ms: 5000, active: true, inquiry_length: 4, names: false }
    }
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// A connection as central to one peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectConfig {
    pub peer: Peer,
    pub params: ConnectionParameters,
    /// From the call to LE Connection Complete; then the attempt is cancelled.
    pub timeout_ms: u32,
}

impl ConnectConfig {
    pub fn new(peer: Peer) -> Self {
        ConnectConfig { peer, params: ConnectionParameters::default(), timeout_ms: 5000 }
    }
}

/// The step a procedure was at, for "first failing step" reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Idle,
    Reset,
    ReadLocalVersion,
    ReadBdAddr,
    ReadBufferSize,
    /// Read_Local_Supported_Features, on a controller without LE.
    ReadLocalFeatures,
    LeReadBufferSize,
    SetEventMask,
    LeSetEventMask,
    SetRandomAddress,
    ScanParameters,
    ScanEnable,
    Scanning,
    ScanDisable,
    CreateConnection,
    ConnectionComplete,
    CreateConnectionCancel,
    Connected,
    ExchangeMtu,
    ReadByType,
    FindInformation,
    /// Filling the controller's Filter Accept List or resolving list for [`Host::connect_any`].
    AcceptList,
    Read,
    Disconnect,
    DisconnectionComplete,
    DiscoveryEventMask,
    DiscoveryScanParameters,
    DiscoveryScanEnable,
    DiscoveryScanning,
    DiscoveryScanDisable,
    InquiryMode,
    Inquiry,
    Inquiring,
    InquiryCancel,
    /// Remote_Name_Request and its Remote Name Request Complete.
    RemoteName,
    RemoteNameCancel,
    SecurityEventMask,
    Pairing,
    EnableEncryption,
    Write,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    /// The step's bound passed without an answer.
    Timeout,
    /// The controller answered with this HCI error code (Vol 1 Part F).
    Status(u8),
    /// The answer did not match its layout or its request.
    Malformed,
    /// Hardware_Error event with this code.
    HardwareError(u8),
    /// The link went down with this reason during the step.
    Disconnected(u8),
    /// The connection completed with a different peer or role; it is disconnected.
    UnexpectedPeer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failure {
    pub step: Step,
    pub kind: FailureKind,
}

/// What start-up read from the controller. Holds no address ([`Host::public_address`] has it).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControllerInfo {
    pub version: LocalVersion,
    pub buffer: BufferSize,
    /// Zero without LE.
    pub le_buffer: LeBufferSize,
    /// The ACL buffer length and count in use: LE's own, or the shared ones if LE has none, or
    /// the BR/EDR ones on a controller without LE.
    pub acl_length: u16,
    pub acl_packets: u16,
    pub shared_buffers: bool,
    /// Read_BD_ADDR returned a non-zero address.
    pub public_address_set: bool,
    /// The controller does LE. False for one before 4.0 or one that refused LE_Read_Buffer_Size
    /// as an unknown command: start-up then reads its features and sends no LE command and no
    /// Set_Event_Mask, and only BR/EDR procedures run.
    pub le: bool,
    /// The LMP feature mask (page 0), read only on a controller without LE.
    pub features: Option<[u8; 8]>,
}

/// The connection to the known peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Connection {
    pub handle: u16,
    /// The device: the one asked for, or the one from the accept list that connected.
    pub peer: Peer,
    /// 1.25 ms units.
    pub interval: u16,
    pub latency: u16,
    /// 10 ms units.
    pub supervision_timeout: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostEvent {
    /// Start-up finished.
    Ready(ControllerInfo),
    RandomAddressSet,
    ScanComplete(ScanSummary),
    /// Device discovery ended. `dropped` counts devices beyond [`crate::discovery::MAX_DEVICES`]. A
    /// part the controller refused is reported by a [`HostEvent::Failed`] before this.
    DiscoveryComplete {
        devices: Vec<Device>,
        dropped: u32,
        /// LE advertising reports taken (scan enable to disable), dropped devices' included.
        reports: u32,
        /// RSSI over those reports that carried one.
        rssi: RssiHistogram,
        /// Those reports whose RSSI was 127 (not available) or out of range.
        rssi_unavailable: u32,
    },
    Connected(Connection),
    /// The ATT_MTU now in use.
    MtuExchanged {
        mtu: u16,
    },
    ReadByType(Vec<AttributeData>),
    /// A Find Information Response: handles and their attribute types.
    Information(Vec<(u16, Uuid)>),
    ReadValue {
        handle: u16,
        value: Vec<u8>,
    },
    /// The server refused a request.
    AttError(ErrorResponse),
    /// Disconnection Complete for the link (Vol 4 Part E §7.7.5).
    Disconnected {
        reason: u8,
    },
    Failed(Failure),
    /// A vendor-specific event's parameters (event code 0xFF).
    Vendor(Vec<u8>),
    /// Pairing by passkey entry: show this six-digit number; the user types it on the peer.
    Passkey(u32),
    /// Pairing finished: store this to encrypt with the peer again ([`Host::encrypt`]).
    Paired(Bond),
    /// Pairing ended without a bond, with this reason (Vol 3 Part H §3.5.5), ours or the peer's.
    PairingFailed(u8),
    /// The peer asked to be paired or to have the link encrypted (SMP Security Request).
    SecurityRequested,
    /// Encryption Change (Vol 4 Part E §7.7.8) or a key refresh: the link's encryption is now on
    /// or off.
    Encrypted { enabled: bool },
    /// The server accepted a Write Request.
    Written { handle: u16 },
    /// A Handle Value Notification or Indication from the server.
    Notification { handle: u16, value: Vec<u8> },
}

/// A packet to send, without transport framing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transmit {
    pub kind: PacketType,
    pub bytes: Vec<u8>,
}

/// Counters for the result lines; none should move in a clean run except the first four.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub events: u32,
    pub commands_sent: u32,
    pub acl_sent: u32,
    pub acl_received: u32,
    pub malformed_events: u32,
    /// Well-formed events nothing was waiting for.
    pub unexpected_events: u32,
    /// ACL packets or L2CAP frames dropped: malformed, wrong handle, unknown channel, abandoned.
    pub acl_dropped: u32,
    /// Number_Of_Completed_Packets returned more buffers than were in use.
    pub credit_overflow: u32,
    /// ATT responses with no request outstanding.
    pub att_unexpected: u32,
}

/// The host's state as the caller sees it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Not started.
    Off,
    /// Start-up running.
    Starting,
    /// Idle and ready for a procedure.
    Ready,
    /// A procedure is running.
    Busy,
    /// Connected and idle or with an ATT request outstanding.
    Connected,
    /// A command timed out or the controller reported a hardware error; call [`Host::start`].
    Broken,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Off,
    Init,
    Ready,
    SetAddress,
    Scan(ScanPhase),
    Discover(DiscoverPhase),
    Connect(ConnectPhase),
    Connected,
    /// `None` until Disconnect's Command Status, then the deadline for Disconnection Complete.
    Disconnecting(Option<Millis>),
    Broken,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScanPhase {
    Params,
    Enable,
    Running { until: Millis },
    Disable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DiscoverPhase {
    /// A command of the sequence is outstanding.
    Command,
    LeRunning { until: Millis },
    /// Inquiry accepted; Inquiry Complete or the deadline ends it.
    Inquiring { deadline: Millis },
    /// Remote_Name_Request accepted for `peer`; its Remote Name Request Complete or the deadline
    /// ends it.
    Naming { deadline: Millis, peer: Address },
}

struct DiscoverRun {
    config: DiscoveryConfig,
    table: Table,
    /// Reports are taken from LE scan enable to disable, and from Inquiry to its end.
    listening: bool,
    /// Devices a name was asked of.
    asked: Vec<Address>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConnectPhase {
    Create,
    Waiting,
    Cancel,
    CancelWaiting { deadline: Millis },
}

struct PendingCmd {
    step: Step,
    opcode: u16,
    by_status: bool,
    bytes: Vec<u8>,
    /// When it became the head of the queue.
    since: Millis,
    sent: bool,
}

#[derive(Clone, Copy)]
struct AttPending {
    step: Step,
    request: u8,
    handle: u16,
    deadline: Millis,
}

struct Link {
    handle: u16,
    peer: Peer,
    /// The address this host connected with, which pairing binds the peer's keys to.
    own: (AddressKind, Address),
    encrypted: bool,
    mtu: u16,
    mtu_exchanged: bool,
    att: Option<AttPending>,
    rx: Reassembler,
}

struct ScanRun {
    stats: ScanStats,
    duration_ms: u32,
    started: Millis,
}

struct ConnectRun {
    /// None: any device on the Filter Accept List.
    peer: Option<Peer>,
    own: (AddressKind, Address),
    deadline: Millis,
}

#[derive(Default)]
struct InitInfo {
    version: LocalVersion,
    buffer: BufferSize,
    public_address_set: bool,
    public_address: Option<Address>,
}

pub struct Host {
    config: Config,
    phase: Phase,
    cmd_credits: u8,
    cmds: Vec<PendingCmd>,
    init: InitInfo,
    info: Option<ControllerInfo>,
    acl_credits: u16,
    random_address: Option<Address>,
    pending_address: Option<Address>,
    scan: Option<ScanRun>,
    discover: Option<DiscoverRun>,
    connect: Option<ConnectRun>,
    link: Option<Link>,
    /// The pairing on the link, with the deadline for its next step (Vol 3 Part H §3.4).
    pairing: Option<(smp::Pairing, Millis)>,
    acl_out: Vec<Vec<u8>>,
    events: Vec<HostEvent>,
    counters: Counters,
}

impl Host {
    pub fn new(config: Config) -> Result<Self, Error> {
        config.validate()?;
        Ok(Host {
            config,
            phase: Phase::Off,
            cmd_credits: 1,
            cmds: Vec::new(),
            init: InitInfo::default(),
            info: None,
            acl_credits: 0,
            random_address: None,
            pending_address: None,
            scan: None,
            discover: None,
            connect: None,
            link: None,
            pairing: None,
            acl_out: Vec::new(),
            events: Vec::new(),
            counters: Counters::default(),
        })
    }

    pub fn state(&self) -> State {
        match self.phase {
            Phase::Off => State::Off,
            Phase::Init => State::Starting,
            Phase::Ready => State::Ready,
            Phase::Connected => State::Connected,
            Phase::Broken => State::Broken,
            _ => State::Busy,
        }
    }

    pub fn controller(&self) -> Option<&ControllerInfo> {
        self.info.as_ref()
    }

    /// The controller's public address once start-up has finished, if it has one. A BR/EDR peer
    /// knows this host by it; callers log it only as present or absent and its OUI.
    pub fn public_address(&self) -> Option<Address> {
        self.info.as_ref().and(self.init.public_address)
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    /// Controller ACL buffers this host may still fill.
    pub fn acl_credits(&self) -> u16 {
        self.acl_credits
    }

    /// Share command flow control with the classic profile without interrupting an HCI transaction.
    /// A caller must send exactly one command returned by its profile after this reservation.
    pub fn classic_command(&mut self, command: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        if self.cmd_credits == 0 || !self.cmds.is_empty() || self.info.is_none_or(|i| i.le) {
            return None;
        }
        let p = command()?;
        self.cmd_credits -= 1;
        Some(p)
    }

    /// Commands the controller will accept now (Num_HCI_Command_Packets).
    pub fn command_credits(&self) -> u8 {
        self.cmd_credits
    }

    /// The ATT_MTU of the connection.
    pub fn att_mtu(&self) -> Option<u16> {
        self.link.as_ref().map(|l| l.mtu)
    }

    pub fn poll_event(&mut self) -> Option<HostEvent> {
        (!self.events.is_empty()).then(|| self.events.remove(0))
    }

    /// Resets the controller and reads what the host needs: HCI_Reset, Read_Local_Version_
    /// Information, Read_BD_ADDR, Read_Buffer_Size, LE_Read_Buffer_Size, Set_Event_Mask,
    /// LE_Set_Event_Mask. Before 4.0, or after LE_Read_Buffer_Size is refused as an unknown
    /// command, Read_Local_Supported_Features instead of the LE commands and the event masks (see
    /// [`ControllerInfo::le`]). Ends in [`HostEvent::Ready`]. Allowed when off, ready or broken.
    pub fn start(&mut self, now: Millis) -> Result<(), Error> {
        if !matches!(self.phase, Phase::Off | Phase::Ready | Phase::Broken) {
            return Err(Error::Busy);
        }
        self.clear();
        self.cmd_credits = 1;
        self.info = None;
        self.init = InitInfo::default();
        self.acl_credits = 0;
        self.random_address = None;
        self.phase = Phase::Init;
        self.queue(now, Step::Reset, Command::Reset);
        Ok(())
    }

    /// Sets the random static address used as own address when connecting (LE_Set_Random_Address).
    pub fn set_random_address(&mut self, now: Millis, address: Address) -> Result<(), Error> {
        self.require_ready()?;
        self.require_le()?;
        if !address.is_random_static() {
            return Err(Error::InvalidParameter);
        }
        self.pending_address = Some(address);
        self.phase = Phase::SetAddress;
        self.queue(now, Step::SetRandomAddress, Command::LeSetRandomAddress(address));
        Ok(())
    }

    /// Runs a passive scan (type 0, duplicates not filtered) for `duration_ms`, then disables it.
    /// Ends in [`HostEvent::ScanComplete`].
    pub fn start_scan(&mut self, now: Millis, config: ScanConfig) -> Result<(), Error> {
        self.require_ready()?;
        self.require_le()?;
        if !(1..=MAX_TIMEOUT_MS).contains(&config.duration_ms) {
            return Err(Error::InvalidParameter);
        }
        // Own address type only matters for scan requests, which a passive scan never sends.
        let own_address = if self.random_address.is_some() { AddressKind::Random } else { AddressKind::Public };
        let cmd = Command::LeSetScanParameters(ScanParameters {
            interval: config.interval,
            window: config.window,
            own_address,
        });
        cmd.validate()?;
        self.scan = Some(ScanRun {
            stats: ScanStats::new(config.key, config.peer),
            duration_ms: config.duration_ms,
            started: now,
        });
        self.phase = Phase::Scan(ScanPhase::Params);
        self.queue(now, Step::ScanParameters, cmd);
        Ok(())
    }

    /// Finds nearby devices: an LE scan for [`DiscoveryConfig::le_ms`], then an inquiry. Ends in
    /// [`HostEvent::DiscoveryComplete`]. Connects to nothing.
    pub fn start_discovery(&mut self, now: Millis, config: DiscoveryConfig) -> Result<(), Error> {
        self.require_ready()?;
        if config.le_ms > MAX_TIMEOUT_MS || config.inquiry_length > 0x30 || (config.le_ms == 0 && config.inquiry_length == 0)
        {
            return Err(Error::InvalidParameter);
        }
        let le = self.info.is_some_and(|i| i.le);
        // Without LE only the inquiry can run, with the reset default event mask.
        if !le && config.inquiry_length == 0 {
            return Err(Error::InvalidParameter);
        }
        let config = if le { config } else { DiscoveryConfig { le_ms: 0, ..config } };
        if config.le_ms != 0 {
            self.discovery_scan_parameters(&config).validate()?;
        }
        self.discover = Some(DiscoverRun { config, table: Table::default(), listening: false, asked: Vec::new() });
        self.phase = Phase::Discover(DiscoverPhase::Command);
        if le {
            self.queue(now, Step::DiscoveryEventMask, Command::SetEventMask(hci::DISCOVERY_EVENT_MASK));
        } else {
            self.discovery_inquiry(now);
        }
        Ok(())
    }

    fn discovery_scan_parameters(&self, config: &DiscoveryConfig) -> Command {
        let own_address = if self.random_address.is_some() { AddressKind::Random } else { AddressKind::Public };
        let p = ScanParameters { interval: config.interval, window: config.window, own_address };
        if config.active { Command::LeSetActiveScanParameters(p) } else { Command::LeSetScanParameters(p) }
    }

    /// The inquiry part, or the end if there is none. LE controllers are asked for extended
    /// inquiry results (mode 2, with the discovery event mask allowing them); BR/EDR-only ones
    /// for results with RSSI where they have them (mode 1, which the reset default mask allows),
    /// and before 1.2, which has no Write_Inquiry_Mode, for standard results.
    fn discovery_inquiry(&mut self, now: Millis) {
        let length = match self.discover.as_ref().map(|d| d.config.inquiry_length) {
            Some(0) | None => return self.discovery_finish(),
            Some(length) => length,
        };
        let mode = match self.info {
            Some(i) if i.le => Some(2),
            Some(i)
                if i.version.hci_version >= hci::version::V1_2
                    && i.features.is_some_and(|f| hci::feature::has(&f, hci::feature::RSSI_WITH_INQUIRY_RESULTS)) =>
            {
                Some(1)
            }
            _ => None,
        };
        match mode {
            Some(mode) => self.queue(now, Step::InquiryMode, Command::WriteInquiryMode(mode)),
            None => self.discovery_inquire(now, length),
        }
    }

    fn discovery_inquire(&mut self, now: Millis, length: u8) {
        if let Some(d) = self.discover.as_mut() {
            d.listening = true;
        }
        self.queue(now, Step::Inquiry, Command::Inquiry { length });
    }

    /// After the inquiry: the next name to ask for ([`DiscoveryConfig::names`]), or the end.
    fn discovery_names(&mut self, now: Millis) {
        let Some(run) = self.discover.as_mut() else { return };
        run.listening = false;
        let next = if run.config.names && run.asked.len() < MAX_NAMES { run.table.next_unnamed(&run.asked) } else { None };
        match next {
            Some((peer, page_scan_repetition, clock_offset)) => {
                run.asked.push(peer);
                self.phase = Phase::Discover(DiscoverPhase::Command);
                self.queue(now, Step::RemoteName, Command::RemoteNameRequest { peer, page_scan_repetition, clock_offset });
            }
            None => self.discovery_finish(),
        }
    }

    fn on_remote_name(&mut self, now: Millis, params: &[u8]) {
        let Some((status, peer, name)) = hci::parse_remote_name(params) else {
            self.counters.malformed_events += 1;
            return;
        };
        match self.phase {
            Phase::Discover(DiscoverPhase::Naming { peer: asked, .. }) if asked == peer => {
                if status == status::SUCCESS
                    && let Some(run) = self.discover.as_mut()
                {
                    run.table.set_name(peer, name);
                }
                self.discovery_names(now);
            }
            // A late answer to a cancelled or abandoned request.
            _ => self.counters.unexpected_events += 1,
        }
    }

    fn discovery_finish(&mut self) {
        self.phase = Phase::Ready;
        if let Some(run) = self.discover.take() {
            let (dropped, reports, rssi, rssi_unavailable) =
                (run.table.dropped, run.table.reports, run.table.rssi, run.table.rssi_unavailable);
            self.events.push(HostEvent::DiscoveryComplete {
                devices: run.table.finish(),
                dropped,
                reports,
                rssi,
                rssi_unavailable,
            });
        }
    }

    fn discovery_result(&mut self, now: Millis, step: Step, r: Result<&[u8], FailureKind>) {
        if !matches!(self.phase, Phase::Discover(_)) {
            return;
        }
        let Some(config) = self.discover.as_ref().map(|d| d.config) else { return };
        let listen = |host: &mut Self, on: bool| {
            if let Some(d) = host.discover.as_mut() {
                d.listening = on;
            }
        };
        match (step, r) {
            (Step::DiscoveryEventMask, Ok(_)) if config.le_ms != 0 => {
                let cmd = self.discovery_scan_parameters(&config);
                self.queue(now, Step::DiscoveryScanParameters, cmd);
            }
            (Step::DiscoveryEventMask, Ok(_)) => self.discovery_inquiry(now),
            (Step::DiscoveryScanParameters, Ok(_)) => {
                // Reports can arrive before the command's own completion.
                listen(self, true);
                self.queue(now, Step::DiscoveryScanEnable, Command::LeSetScanEnable(true));
            }
            (Step::DiscoveryScanEnable, Ok(_)) => {
                self.phase = Phase::Discover(DiscoverPhase::LeRunning { until: now.saturating_add(config.le_ms as u64) });
            }
            (Step::DiscoveryScanDisable, Ok(_)) => {
                listen(self, false);
                self.discovery_inquiry(now);
            }
            // Still scanning, as far as anyone knows.
            (Step::DiscoveryScanDisable, Err(k)) => self.broken(step, k),
            (Step::InquiryMode, Ok(_)) => self.discovery_inquire(now, config.inquiry_length),
            // Without LE the controller does BR/EDR: standard results are still results.
            (Step::InquiryMode, Err(k)) if !self.info.is_some_and(|i| i.le) => {
                self.fail(step, k);
                self.discovery_inquire(now, config.inquiry_length);
            }
            (Step::Inquiry, Ok(_)) => {
                // Inquiry_Length x 1.28 s, and time for Inquiry Complete to arrive.
                let deadline = now.saturating_add(config.inquiry_length as u64 * 1280 + 2000);
                self.phase = Phase::Discover(DiscoverPhase::Inquiring { deadline });
            }
            // Any status: an error means the inquiry had already ended.
            (Step::InquiryCancel, _) => self.discovery_names(now),
            (Step::RemoteName, Ok(_)) => {
                let peer = self.discover.as_ref().and_then(|d| d.asked.last().copied());
                match peer {
                    Some(peer) => {
                        let deadline = now.saturating_add(NAME_TIMEOUT_MS as u64);
                        self.phase = Phase::Discover(DiscoverPhase::Naming { deadline, peer });
                    }
                    None => self.discovery_finish(),
                }
            }
            // A refused request or a cancel's answer, whatever its status: the next name.
            (Step::RemoteName, Err(_)) | (Step::RemoteNameCancel, _) => self.discovery_names(now),
            // A refused LE part still leaves the inquiry; a refused inquiry leaves what LE found.
            (Step::DiscoveryScanParameters | Step::DiscoveryScanEnable, Err(k)) => {
                listen(self, false);
                self.fail(step, k);
                self.discovery_inquiry(now);
            }
            (_, Err(k)) => {
                self.fail(step, k);
                self.discovery_finish();
            }
            _ => {}
        }
    }

    /// The address connections and pairings use: the controller's public address, which stays the same
    /// across start-ups so a paired device knows this host again; the random one where there is none.
    fn own_address(&self) -> Option<(AddressKind, Address)> {
        match (self.info.as_ref().and(self.init.public_address), self.random_address) {
            (Some(public), _) => Some((AddressKind::Public, public)),
            (None, Some(random)) => Some((AddressKind::Random, random)),
            (None, None) => None,
        }
    }

    /// Connects as central to the peer, from [`Host::own_address`] (with no public address,
    /// [`Host::set_random_address`] first). Ends in [`HostEvent::Connected`] or a failure at
    /// [`Step::ConnectionComplete`] (status, or timeout after LE_Create_Connection_Cancel).
    pub fn connect(&mut self, now: Millis, config: ConnectConfig) -> Result<(), Error> {
        self.require_ready()?;
        self.require_le()?;
        let own = self.own_address().ok_or(Error::InvalidState)?;
        if !(1..=MAX_TIMEOUT_MS).contains(&config.timeout_ms) {
            return Err(Error::InvalidParameter);
        }
        let cmd = Command::LeCreateConnection { peer: config.peer, params: config.params, accept_list: false, own: own.0 };
        cmd.validate()?;
        self.connect = Some(ConnectRun { peer: Some(config.peer), own, deadline: now.saturating_add(config.timeout_ms as u64) });
        self.phase = Phase::Connect(ConnectPhase::Create);
        self.queue(now, Step::CreateConnection, cmd);
        Ok(())
    }

    /// Connects as central to whichever of `peers` advertises first, for up to `timeout_ms`: the
    /// controller's Filter Accept List holds them, and those with an IRK go on its resolving list too, so a
    /// device using private addresses is known by its identity. For paired devices coming back. Ends as
    /// [`Host::connect`] does; [`Host::cancel_connect`] ends it early.
    pub fn connect_any(&mut self, now: Millis, peers: &[(Peer, Option<[u8; 16]>)], params: ConnectionParameters, timeout_ms: u32) -> Result<(), Error> {
        self.require_ready()?;
        self.require_le()?;
        let own = self.own_address().ok_or(Error::InvalidState)?;
        if peers.is_empty() || peers.len() > MAX_ACCEPTED || !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(Error::InvalidParameter);
        }
        let any = Peer { kind: AddressKind::Public, address: Address([0; 6]) };
        let cmd = Command::LeCreateConnection { peer: any, params, accept_list: true, own: own.0 };
        cmd.validate()?;
        self.connect = Some(ConnectRun { peer: None, own, deadline: now.saturating_add(timeout_ms as u64) });
        self.phase = Phase::Connect(ConnectPhase::Create);
        if peers.iter().any(|(_, irk)| irk.is_some()) {
            self.queue(now, Step::AcceptList, Command::LeSetAddressResolutionEnable(false));
            self.queue(now, Step::AcceptList, Command::LeClearResolvingList);
            for (peer, irk) in peers {
                if let Some(irk) = irk {
                    self.queue(now, Step::AcceptList, Command::LeAddDeviceToResolvingList { peer: *peer, irk: *irk });
                }
            }
            self.queue(now, Step::AcceptList, Command::LeSetAddressResolutionEnable(true));
        }
        self.queue(now, Step::AcceptList, Command::LeClearFilterAcceptList);
        for (peer, _) in peers {
            self.queue(now, Step::AcceptList, Command::LeAddDeviceToFilterAcceptList(*peer));
        }
        self.queue(now, Step::CreateConnection, cmd);
        Ok(())
    }

    /// Ends a connection attempt now, as its timeout would: it completes as a failure at
    /// [`Step::ConnectionComplete`] (Timeout), or connected if the device was faster.
    pub fn cancel_connect(&mut self, now: Millis) -> Result<(), Error> {
        match (self.phase, self.connect.as_mut()) {
            (Phase::Connect(ConnectPhase::Create | ConnectPhase::Waiting), Some(run)) => {
                run.deadline = run.deadline.min(now);
                self.tick(now);
                Ok(())
            }
            _ => Err(Error::InvalidState),
        }
    }

    /// Exchange MTU Request with [`Config::att_mtu`] (Vol 3 Part F §3.4.2.1); once per connection.
    pub fn exchange_mtu(&mut self, now: Millis) -> Result<(), Error> {
        if self.link.as_ref().is_some_and(|l| l.mtu_exchanged) {
            return Err(Error::InvalidState);
        }
        self.att_request(
            now,
            Step::ExchangeMtu,
            0,
            att::exchange_mtu(att::opcode::EXCHANGE_MTU_REQ, self.config.att_mtu),
        )
    }

    /// Read By Type Request over `start..=end` (Vol 3 Part F §3.4.4.1).
    pub fn read_by_type(&mut self, now: Millis, start: u16, end: u16, uuid: Uuid) -> Result<(), Error> {
        if start == 0 || start > end {
            return Err(Error::InvalidParameter);
        }
        self.att_request(now, Step::ReadByType, 0, att::read_by_type_request(start, end, uuid))
    }

    /// Find Information Request over `start..=end` (Vol 3 Part F §3.4.3.1). Ends in [`HostEvent::Information`].
    pub fn find_information(&mut self, now: Millis, start: u16, end: u16) -> Result<(), Error> {
        if start == 0 || start > end {
            return Err(Error::InvalidParameter);
        }
        self.att_request(now, Step::FindInformation, 0, att::find_information_request(start, end))
    }

    /// Write Command (Vol 3 Part F §3.4.5.3): no response, and none waited for; it may follow a pending request.
    pub fn write_command(&mut self, handle: u16, value: &[u8]) -> Result<(), Error> {
        if self.phase != Phase::Connected {
            return Err(Error::NotConnected);
        }
        let mtu = self.link.as_ref().ok_or(Error::NotConnected)?.mtu as usize;
        if handle == 0 || value.len() + 3 > mtu {
            return Err(Error::InvalidParameter);
        }
        let mut pdu = alloc::vec![att::opcode::WRITE_CMD];
        pdu.extend_from_slice(&handle.to_le_bytes());
        pdu.extend_from_slice(value);
        self.send_l2cap(l2cap::CID_ATT, &pdu);
        Ok(())
    }

    /// Read Request (Vol 3 Part F §3.4.4.3).
    pub fn read(&mut self, now: Millis, handle: u16) -> Result<(), Error> {
        if handle == 0 {
            return Err(Error::InvalidParameter);
        }
        self.att_request(now, Step::Read, handle, att::read_request(handle))
    }

    /// Disconnect with reason Remote User Terminated Connection (0x13). Ends in
    /// [`HostEvent::Disconnected`].
    pub fn disconnect(&mut self, now: Millis) -> Result<(), Error> {
        match self.phase {
            Phase::Connected => {
                self.start_disconnect(now);
                Ok(())
            }
            Phase::Disconnecting(_) => Err(Error::Busy),
            _ => Err(Error::NotConnected),
        }
    }

    /// Pairs with the connected peer as central (LE legacy pairing, [`crate::smp`]): `random` is
    /// 16 fresh random bytes, `passkey` a fresh random number, shown with [`HostEvent::Passkey`] if
    /// the peer has a keyboard. Ends in [`HostEvent::Paired`] or [`HostEvent::PairingFailed`].
    pub fn pair(&mut self, now: Millis, random: [u8; 16], passkey: u32) -> Result<(), Error> {
        if self.phase != Phase::Connected {
            return Err(Error::NotConnected);
        }
        if self.pairing.is_some() {
            return Err(Error::Busy);
        }
        let link = self.link.as_ref().ok_or(Error::NotConnected)?;
        let ends = smp::Ends { own: link.own, peer: (link.peer.kind, link.peer.address) };
        let (pairing, actions) = smp::Pairing::start(ends, random, passkey);
        self.pairing = Some((pairing, now.saturating_add(smp::TIMEOUT_MS as u64)));
        self.queue(now, Step::SecurityEventMask, Command::SetEventMask(hci::SECURITY_EVENT_MASK));
        self.smp_actions(now, actions);
        Ok(())
    }

    /// Encrypts the link with a bond from an earlier pairing. Ends in [`HostEvent::Encrypted`].
    pub fn encrypt(&mut self, now: Millis, bond: &Bond) -> Result<(), Error> {
        if self.phase != Phase::Connected {
            return Err(Error::NotConnected);
        }
        let handle = self.link.as_ref().ok_or(Error::NotConnected)?.handle;
        self.queue(now, Step::SecurityEventMask, Command::SetEventMask(hci::SECURITY_EVENT_MASK));
        self.queue(now, Step::EnableEncryption, Command::LeEnableEncryption { handle, rand: bond.rand, ediv: bond.ediv, ltk: bond.ltk });
        Ok(())
    }

    /// Whether the link is encrypted.
    pub fn encrypted(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.encrypted)
    }

    /// Writes an attribute (ATT Write Request). Ends in [`HostEvent::Written`].
    pub fn write(&mut self, now: Millis, handle: u16, value: &[u8]) -> Result<(), Error> {
        let mtu = self.link.as_ref().ok_or(Error::NotConnected)?.mtu as usize;
        if handle == 0 || value.len() + 3 > mtu {
            return Err(Error::InvalidParameter);
        }
        let mut pdu = alloc::vec![att::opcode::WRITE_REQ];
        pdu.extend_from_slice(&handle.to_le_bytes());
        pdu.extend_from_slice(value);
        self.att_request(now, Step::Write, handle, pdu)
    }

    fn smp_actions(&mut self, now: Millis, actions: Vec<smp::Action>) {
        for action in actions {
            match action {
                smp::Action::Send(pdu) => self.send_l2cap(smp::CID, &pdu),
                smp::Action::DisplayPasskey(passkey) => self.events.push(HostEvent::Passkey(passkey)),
                smp::Action::Encrypt(ltk) => {
                    if let Some(handle) = self.link.as_ref().map(|l| l.handle) {
                        let command = Command::LeEnableEncryption { handle, rand: [0; 8], ediv: 0, ltk };
                        self.queue(now, Step::EnableEncryption, command);
                    }
                }
                smp::Action::Done(bond) => {
                    self.pairing = None;
                    self.events.push(HostEvent::Paired(bond));
                }
                smp::Action::Failed(reason) => {
                    self.pairing = None;
                    self.events.push(HostEvent::PairingFailed(reason));
                }
            }
        }
        if let Some((_, deadline)) = self.pairing.as_mut() {
            *deadline = now.saturating_add(smp::TIMEOUT_MS as u64);
        }
    }

    fn on_encryption(&mut self, now: Millis, params: &[u8], refresh: bool) {
        let ok = params.first() == Some(&status::SUCCESS) && (refresh || params.get(3).is_some_and(|&e| e != 0));
        let handle = params.get(1..3).map(|h| u16::from_le_bytes([h[0], h[1]]));
        let Some(link) = self.link.as_mut().filter(|l| Some(l.handle) == handle) else {
            self.counters.unexpected_events += 1;
            return;
        };
        link.encrypted = ok;
        self.events.push(HostEvent::Encrypted { enabled: ok });
        if let Some((pairing, _)) = self.pairing.as_mut() {
            let actions = pairing.encrypted(ok);
            self.smp_actions(now, actions);
        }
    }

    pub fn handle_packet(&mut self, now: Millis, kind: PacketType, packet: &[u8]) -> Result<(), Error> {
        match kind {
            PacketType::Event => self.handle_event(now, packet),
            PacketType::Acl => self.handle_acl_at(now, packet),
            PacketType::Command => Err(Error::Malformed),
        }
    }

    /// The next packet to send, if flow control allows one. Call until `None` after every input.
    pub fn poll_transmit(&mut self) -> Option<Transmit> {
        if self.cmd_credits > 0
            && let Some(head) = self.cmds.first_mut()
            && !head.sent
        {
            head.sent = true;
            self.cmd_credits -= 1;
            self.counters.commands_sent += 1;
            return Some(Transmit { kind: PacketType::Command, bytes: head.bytes.clone() });
        }
        if self.acl_credits > 0 && !self.acl_out.is_empty() {
            self.acl_credits -= 1;
            self.counters.acl_sent += 1;
            return Some(Transmit { kind: PacketType::Acl, bytes: self.acl_out.remove(0) });
        }
        None
    }

    /// When [`Host::tick`] must next run, if anything is waiting.
    pub fn next_deadline(&self) -> Option<Millis> {
        let mut d: Option<Millis> = None;
        let mut add = |t: Millis| d = Some(d.map_or(t, |x| x.min(t)));
        if let Some(c) = self.cmds.first() {
            add(c.since.saturating_add(self.config.command_timeout_ms as u64));
        }
        match self.phase {
            Phase::Scan(ScanPhase::Running { until }) => add(until),
            Phase::Discover(DiscoverPhase::LeRunning { until }) => add(until),
            Phase::Discover(DiscoverPhase::Inquiring { deadline }) => add(deadline),
            Phase::Discover(DiscoverPhase::Naming { deadline, .. }) => add(deadline),
            Phase::Connect(ConnectPhase::Waiting) => {
                if let Some(c) = &self.connect {
                    add(c.deadline)
                }
            }
            Phase::Connect(ConnectPhase::CancelWaiting { deadline }) => add(deadline),
            Phase::Disconnecting(Some(t)) => add(t),
            Phase::Connected if self.pairing.is_some() => {
                if let Some((_, d)) = &self.pairing {
                    add(*d)
                }
                if let Some(a) = self.link.as_ref().and_then(|l| l.att) {
                    add(a.deadline)
                }
            }
            Phase::Connected => {
                if let Some(a) = self.link.as_ref().and_then(|l| l.att) {
                    add(a.deadline)
                }
            }
            _ => {}
        }
        d
    }

    /// Acts on every bound that has passed at `now`.
    pub fn tick(&mut self, now: Millis) {
        if let Some(c) = self.cmds.first()
            && now >= c.since.saturating_add(self.config.command_timeout_ms as u64)
        {
            let step = c.step;
            self.broken(step, FailureKind::Timeout);
            return;
        }
        match self.phase {
            Phase::Scan(ScanPhase::Running { until }) if now >= until => {
                self.phase = Phase::Scan(ScanPhase::Disable);
                self.queue(now, Step::ScanDisable, Command::LeSetScanEnable(false));
            }
            Phase::Discover(DiscoverPhase::LeRunning { until }) if now >= until => {
                self.phase = Phase::Discover(DiscoverPhase::Command);
                self.queue(now, Step::DiscoveryScanDisable, Command::LeSetScanEnable(false));
            }
            Phase::Discover(DiscoverPhase::Inquiring { deadline }) if now >= deadline => {
                self.phase = Phase::Discover(DiscoverPhase::Command);
                self.queue(now, Step::InquiryCancel, Command::InquiryCancel);
            }
            // 1.1 has no cancel: no more names then, and a late answer is only counted.
            Phase::Discover(DiscoverPhase::Naming { deadline, peer }) if now >= deadline => {
                if self.info.is_some_and(|i| i.version.hci_version >= hci::version::V1_2) {
                    self.phase = Phase::Discover(DiscoverPhase::Command);
                    self.queue(now, Step::RemoteNameCancel, Command::RemoteNameRequestCancel { peer });
                } else {
                    self.discovery_finish();
                }
            }
            Phase::Connect(ConnectPhase::Waiting) if self.connect.as_ref().is_some_and(|c| now >= c.deadline) => {
                self.phase = Phase::Connect(ConnectPhase::Cancel);
                self.queue(now, Step::CreateConnectionCancel, Command::LeCreateConnectionCancel);
            }
            Phase::Connect(ConnectPhase::CancelWaiting { deadline }) if now >= deadline => {
                self.broken(Step::ConnectionComplete, FailureKind::Timeout);
            }
            Phase::Connected if self.pairing.as_ref().is_some_and(|(_, d)| now >= *d) => {
                if let Some((pairing, _)) = self.pairing.as_mut() {
                    let actions = pairing.timed_out();
                    self.smp_actions(now, actions);
                }
            }
            Phase::Disconnecting(Some(t)) if now >= t => {
                self.broken(Step::DisconnectionComplete, FailureKind::Timeout);
            }
            Phase::Connected => {
                let expired = self.link.as_mut().and_then(|l| match l.att {
                    Some(a) if now >= a.deadline => l.att.take(),
                    _ => None,
                });
                if let Some(a) = expired {
                    // Vol 3 Part F §3.3.3: no further ATT on this bearer; the link goes down.
                    self.fail(a.step, FailureKind::Timeout);
                    self.start_disconnect(now);
                }
            }
            _ => {}
        }
    }

    /// Takes one HCI event packet (event code first, no transport byte). Malformed packets are
    /// counted, dropped and returned as an error; the host stays usable.
    pub fn handle_event(&mut self, now: Millis, packet: &[u8]) -> Result<(), Error> {
        let event = match Event::parse(packet) {
            Ok(e) => e,
            Err(e) => {
                self.counters.malformed_events += 1;
                if packet.len() >= 3
                    && packet[0] == hci::event_code::LE_META
                    && packet[2] == hci::le_subevent::ADVERTISING_REPORT
                    && let Some(s) = self.scan_stats()
                {
                    s.reject_event();
                }
                return Err(e);
            }
        };
        self.counters.events += 1;
        match event {
            Event::CommandComplete { num_packets, opcode, params } => {
                self.cmd_credits = num_packets;
                if opcode != 0 {
                    match self.take_head(now, opcode) {
                        Some(step) => {
                            let r = match params.split_first() {
                                None => Err(FailureKind::Malformed),
                                Some((&status::SUCCESS, rest)) => Ok(rest),
                                Some((&s, _)) => Err(FailureKind::Status(s)),
                            };
                            self.command_result(now, step, r);
                        }
                        None => self.counters.unexpected_events += 1,
                    }
                }
            }
            Event::CommandStatus { status, num_packets, opcode } => {
                self.cmd_credits = num_packets;
                if opcode != 0 {
                    let head = self.cmds.first().filter(|c| c.sent && c.opcode == opcode).map(|c| c.by_status);
                    match head {
                        None => self.counters.unexpected_events += 1,
                        Some(by_status) if status != status::SUCCESS || by_status => {
                            if let Some(step) = self.take_head(now, opcode) {
                                let r = if status == status::SUCCESS {
                                    Ok(&[][..])
                                } else {
                                    Err(FailureKind::Status(status))
                                };
                                self.command_result(now, step, r);
                            }
                        }
                        // Pending; Command Complete follows.
                        Some(_) => {}
                    }
                }
            }
            Event::DisconnectionComplete { status, handle, reason } => self.on_disconnection(status, handle, reason),
            Event::HardwareError { code } => {
                let step = self.current_step();
                self.broken(step, FailureKind::HardwareError(code));
            }
            Event::NumberOfCompletedPackets(list) => {
                let total = self.info.map_or(0, |i| i.acl_packets) as u32;
                for (handle, n) in list.iter() {
                    if self.link.as_ref().is_some_and(|l| l.handle == handle) {
                        let c = self.acl_credits as u32 + n as u32;
                        if c > total {
                            self.counters.credit_overflow += 1;
                        }
                        self.acl_credits = c.min(total) as u16;
                    } else {
                        self.counters.unexpected_events += 1;
                    }
                }
            }
            Event::LeConnectionComplete(c) => self.on_connection_complete(now, c),
            Event::LeAdvertisingReport(reports) => {
                if let Some(d) = self.discover.as_mut().filter(|d| d.listening) {
                    d.table.add_le(&reports);
                } else if let Some(s) = self.scan_stats() {
                    s.add(&reports);
                } else {
                    self.counters.unexpected_events += 1;
                }
            }
            Event::Other { code: hci::event_code::ENCRYPTION_CHANGE, params } => self.on_encryption(now, params, false),
            Event::Other { code: hci::event_code::ENCRYPTION_KEY_REFRESH_COMPLETE, params } => {
                self.on_encryption(now, params, true)
            }
            Event::Other { code: hci::event_code::INQUIRY_COMPLETE, .. }
                if matches!(self.phase, Phase::Discover(DiscoverPhase::Inquiring { .. })) =>
            {
                self.discovery_names(now)
            }
            Event::Other { code: hci::event_code::REMOTE_NAME_REQUEST_COMPLETE, params } => self.on_remote_name(now, params),
            Event::Other {
                code:
                    code @ (hci::event_code::INQUIRY_RESULT
                    | hci::event_code::INQUIRY_RESULT_WITH_RSSI
                    | hci::event_code::EXTENDED_INQUIRY_RESULT),
                params,
            } if self.discover.as_ref().is_some_and(|d| d.listening) => {
                if let Some(d) = self.discover.as_mut()
                    && !d.table.add_inquiry(code, params)
                {
                    self.counters.malformed_events += 1;
                }
            }
            Event::Vendor(p) => self.events.push(HostEvent::Vendor(p.to_vec())),
            // The classic link's events belong to `classic::Link`; an LE host counts one as
            // unexpected rather than acting on it.
            Event::ConnectionComplete { .. }
            | Event::ConnectionRequest { .. }
            | Event::IoCapabilityRequest { .. }
            | Event::UserPasskeyRequest { .. }
            | Event::AuthenticationComplete { .. }
            | Event::LinkKeyRequest { .. }
            | Event::LinkKeyNotification { .. }
            | Event::UserConfirmationRequest { .. }
            | Event::SimplePairingComplete { .. } => self.counters.unexpected_events += 1,
            Event::LeMeta { .. } | Event::Other { .. } => self.counters.unexpected_events += 1,
        }
        Ok(())
    }

    /// Takes one HCI ACL packet (header first, no transport byte).
    pub fn handle_acl(&mut self, packet: &[u8]) -> Result<(), Error> {
        let now = self.pairing.as_ref().map_or(0, |(_, d)| d.saturating_sub(smp::TIMEOUT_MS as u64));
        self.handle_acl_at(now, packet)
    }

    /// [`Host::handle_acl`] with the time, which a pairing step needs for its deadline.
    pub fn handle_acl_at(&mut self, now: Millis, packet: &[u8]) -> Result<(), Error> {
        let (header, data) = match hci::parse_acl(packet) {
            Ok(x) => x,
            Err(e) => {
                self.counters.acl_dropped += 1;
                return Err(e);
            }
        };
        self.counters.acl_received += 1;
        let Some(link) = self.link.as_mut().filter(|l| l.handle == header.handle) else {
            self.counters.acl_dropped += 1;
            return Ok(());
        };
        let abandoned = link.rx.abandoned;
        let pushed = link.rx.push(header.boundary, data);
        if link.rx.abandoned != abandoned {
            self.counters.acl_dropped += 1;
        }
        let (cid, pdu) = match pushed {
            Ok(Some(x)) => x,
            Ok(None) => return Ok(()),
            Err(e) => {
                self.counters.acl_dropped += 1;
                return Err(e);
            }
        };
        match cid {
            l2cap::CID_ATT => self.on_att(&pdu),
            smp::CID => match self.pairing.as_mut() {
                Some((pairing, _)) => {
                    let actions = pairing.handle(&pdu);
                    self.smp_actions(now, actions);
                }
                None if pdu.first() == Some(&0x0B) => self.events.push(HostEvent::SecurityRequested),
                // Pairing the peer starts is refused: this host pairs as central only.
                None if pdu.first() == Some(&0x01) => self.send_l2cap(smp::CID, &[0x05, smp::reason::COMMAND_NOT_SUPPORTED]),
                None => self.counters.acl_dropped += 1,
            },
            l2cap::CID_LE_SIGNALING => match l2cap::signaling_reply(&pdu) {
                Ok(Some(reply)) => self.send_l2cap(l2cap::CID_LE_SIGNALING, &reply),
                Ok(None) => {}
                Err(_) => self.counters.acl_dropped += 1,
            },
            _ => self.counters.acl_dropped += 1,
        }
        Ok(())
    }

    fn require_ready(&self) -> Result<(), Error> {
        match self.phase {
            Phase::Ready => Ok(()),
            Phase::Off | Phase::Init | Phase::Broken => Err(Error::InvalidState),
            _ => Err(Error::Busy),
        }
    }

    /// LE procedures need a controller that does LE.
    fn require_le(&self) -> Result<(), Error> {
        if self.info.is_some_and(|i| i.le) { Ok(()) } else { Err(Error::InvalidState) }
    }

    fn clear(&mut self) {
        self.cmds.clear();
        self.scan = None;
        self.discover = None;
        self.connect = None;
        self.link = None;
        self.pairing = None;
        self.acl_out.clear();
        self.pending_address = None;
    }

    fn fail(&mut self, step: Step, kind: FailureKind) {
        self.events.push(HostEvent::Failed(Failure { step, kind }));
    }

    /// The controller's state is unknown: drop everything; only [`Host::start`] leaves this.
    fn broken(&mut self, step: Step, kind: FailureKind) {
        self.fail(step, kind);
        self.clear();
        self.phase = Phase::Broken;
    }

    fn queue(&mut self, now: Millis, step: Step, cmd: Command) {
        self.cmds.push(PendingCmd {
            step,
            opcode: cmd.opcode(),
            by_status: cmd.answered_by_status(),
            bytes: cmd.encode(),
            since: now,
            sent: false,
        });
    }

    /// Removes the head command if it was sent and has this opcode.
    fn take_head(&mut self, now: Millis, opcode: u16) -> Option<Step> {
        let head = self.cmds.first()?;
        if !head.sent || head.opcode != opcode {
            return None;
        }
        let step = self.cmds.remove(0).step;
        if let Some(next) = self.cmds.first_mut() {
            next.since = now;
        }
        Some(step)
    }

    fn current_step(&self) -> Step {
        if let Some(c) = self.cmds.first() {
            return c.step;
        }
        match self.phase {
            Phase::Scan(_) => Step::Scanning,
            Phase::Discover(DiscoverPhase::Inquiring { .. }) => Step::Inquiring,
            Phase::Discover(DiscoverPhase::Naming { .. }) => Step::RemoteName,
            Phase::Discover(_) => Step::DiscoveryScanning,
            Phase::Connect(_) => Step::ConnectionComplete,
            Phase::Connected => self.link.as_ref().and_then(|l| l.att).map_or(Step::Connected, |a| a.step),
            Phase::Disconnecting(_) => Step::DisconnectionComplete,
            _ => Step::Idle,
        }
    }

    fn scan_stats(&mut self) -> Option<&mut ScanStats> {
        match self.phase {
            Phase::Scan(ScanPhase::Enable | ScanPhase::Running { .. } | ScanPhase::Disable) => {
                self.scan.as_mut().map(|s| &mut s.stats)
            }
            _ => None,
        }
    }

    fn start_disconnect(&mut self, now: Millis) {
        if let Some(handle) = self.link.as_ref().map(|l| l.handle) {
            self.phase = Phase::Disconnecting(None);
            self.queue(now, Step::Disconnect, Command::Disconnect { handle, reason: status::REMOTE_USER_TERMINATED });
        }
    }

    fn send_l2cap(&mut self, cid: u16, payload: &[u8]) {
        if let (Some(link), Some(info)) = (&self.link, &self.info) {
            self.acl_out.extend(l2cap::fragment(link.handle, cid, payload, info.acl_length));
        }
    }

    fn att_request(&mut self, now: Millis, step: Step, handle: u16, pdu: Vec<u8>) -> Result<(), Error> {
        if self.phase != Phase::Connected {
            return Err(Error::NotConnected);
        }
        let link = self.link.as_mut().ok_or(Error::NotConnected)?;
        if link.att.is_some() {
            return Err(Error::Busy);
        }
        let deadline = now.saturating_add(self.config.att_timeout_ms as u64);
        link.att = Some(AttPending { step, request: pdu[0], handle, deadline });
        self.send_l2cap(l2cap::CID_ATT, &pdu);
        Ok(())
    }

    fn command_result(&mut self, now: Millis, step: Step, r: Result<&[u8], FailureKind>) {
        match step {
            Step::Reset
            | Step::ReadLocalVersion
            | Step::ReadBdAddr
            | Step::ReadBufferSize
            | Step::ReadLocalFeatures
            | Step::LeReadBufferSize
            | Step::SetEventMask
            | Step::LeSetEventMask => {
                if self.phase != Phase::Init {
                    return;
                }
                // §7.8.2 is an LE command: a 4.0 or later controller that does not know it does
                // BR/EDR only.
                if step == Step::LeReadBufferSize && r == Err(FailureKind::Status(status::UNKNOWN_COMMAND)) {
                    self.queue(now, Step::ReadLocalFeatures, Command::ReadLocalSupportedFeatures);
                    return;
                }
                if let Err(k) = r.and_then(|p| self.init_step(now, step, p)) {
                    self.broken(step, k);
                }
            }
            Step::DiscoveryEventMask
            | Step::DiscoveryScanParameters
            | Step::DiscoveryScanEnable
            | Step::DiscoveryScanDisable
            | Step::InquiryMode
            | Step::Inquiry
            | Step::InquiryCancel
            | Step::RemoteName
            | Step::RemoteNameCancel => self.discovery_result(now, step, r),
            Step::SecurityEventMask => {
                if let Err(k) = r {
                    self.fail(step, k);
                }
            }
            // Command Status; Encryption Change follows.
            Step::EnableEncryption => {
                if let Err(k) = r {
                    self.fail(step, k);
                    if let Some((pairing, _)) = self.pairing.as_mut() {
                        let actions = pairing.encrypted(false);
                        self.smp_actions(now, actions);
                    }
                }
            }
            Step::SetRandomAddress => {
                let address = self.pending_address.take();
                self.phase = Phase::Ready;
                match r {
                    Ok(_) => {
                        self.random_address = address;
                        self.events.push(HostEvent::RandomAddressSet);
                    }
                    Err(k) => self.fail(step, k),
                }
            }
            Step::ScanParameters | Step::ScanEnable => match r {
                Ok(_) if step == Step::ScanParameters => {
                    self.phase = Phase::Scan(ScanPhase::Enable);
                    self.queue(now, Step::ScanEnable, Command::LeSetScanEnable(true));
                }
                Ok(_) => {
                    if let Some(s) = self.scan.as_mut() {
                        s.started = now;
                        self.phase =
                            Phase::Scan(ScanPhase::Running { until: now.saturating_add(s.duration_ms as u64) });
                    }
                }
                Err(k) => {
                    self.scan = None;
                    self.phase = Phase::Ready;
                    self.fail(step, k);
                }
            },
            Step::ScanDisable => match r {
                Ok(_) => {
                    if let Some(s) = self.scan.take() {
                        let summary = s.stats.finish(now.saturating_sub(s.started));
                        self.phase = Phase::Ready;
                        self.events.push(HostEvent::ScanComplete(summary));
                    }
                }
                // Still scanning, as far as anyone knows.
                Err(k) => self.broken(step, k),
            },
            // A list the controller refused: the attempt ends before it starts.
            Step::AcceptList => {
                if let Err(k) = r {
                    self.cmds.retain(|q| q.sent || !matches!(q.step, Step::AcceptList | Step::CreateConnection));
                    self.connect = None;
                    self.phase = Phase::Ready;
                    self.fail(step, k);
                }
            }
            Step::CreateConnection => match r {
                Ok(_) => {
                    if self.phase == Phase::Connect(ConnectPhase::Create) {
                        self.phase = Phase::Connect(ConnectPhase::Waiting);
                    }
                }
                Err(k) => {
                    self.connect = None;
                    self.phase = Phase::Ready;
                    self.fail(step, k);
                }
            },
            // Any status: an error means the connection completed first, and its event decides.
            Step::CreateConnectionCancel => {
                if self.phase == Phase::Connect(ConnectPhase::Cancel) {
                    let deadline = now.saturating_add(self.config.command_timeout_ms as u64);
                    self.phase = Phase::Connect(ConnectPhase::CancelWaiting { deadline });
                }
            }
            Step::Disconnect => match r {
                Ok(_) => {
                    if self.phase == Phase::Disconnecting(None) {
                        let deadline = now.saturating_add(self.config.disconnect_timeout_ms as u64);
                        self.phase = Phase::Disconnecting(Some(deadline));
                    }
                }
                Err(k) => {
                    if self.link.is_some() && matches!(self.phase, Phase::Disconnecting(_)) {
                        self.phase = Phase::Connected;
                        self.fail(step, k);
                    }
                }
            },
            _ => {}
        }
    }

    fn init_step(&mut self, now: Millis, step: Step, p: &[u8]) -> Result<(), FailureKind> {
        let malformed = |_| FailureKind::Malformed;
        if matches!(step, Step::Reset | Step::SetEventMask | Step::LeSetEventMask) && !p.is_empty() {
            return Err(FailureKind::Malformed);
        }
        let (next, cmd) = match step {
            Step::Reset => (Step::ReadLocalVersion, Command::ReadLocalVersionInformation),
            Step::ReadLocalVersion => {
                self.init.version = LocalVersion::parse(p).map_err(malformed)?;
                (Step::ReadBdAddr, Command::ReadBdAddr)
            }
            Step::ReadBdAddr => {
                let address = hci::parse_bd_addr(p).map_err(malformed)?;
                self.init.public_address_set = address.0 != [0; 6];
                self.init.public_address = self.init.public_address_set.then_some(address);
                (Step::ReadBufferSize, Command::ReadBufferSize)
            }
            Step::ReadBufferSize => {
                self.init.buffer = BufferSize::parse(p).map_err(malformed)?;
                if self.init.version.hci_version < hci::version::V4_0 {
                    (Step::ReadLocalFeatures, Command::ReadLocalSupportedFeatures)
                } else {
                    (Step::LeReadBufferSize, Command::LeReadBufferSize)
                }
            }
            Step::ReadLocalFeatures => {
                let features = hci::parse_features(p).map_err(malformed)?;
                let (acl_length, acl_packets) = (self.init.buffer.acl_length, self.init.buffer.acl_packets);
                if acl_length == 0 || acl_packets == 0 {
                    return Err(FailureKind::Malformed);
                }
                let info = ControllerInfo {
                    version: self.init.version,
                    buffer: self.init.buffer,
                    le_buffer: LeBufferSize::default(),
                    acl_length,
                    acl_packets,
                    shared_buffers: false,
                    public_address_set: self.init.public_address_set,
                    le: false,
                    features: Some(features),
                };
                // No Set_Event_Mask: the reset default enables every event a BR/EDR host without
                // Simple Pairing uses, and CSR's 1.1 firmware refuses any mask (Linux skips it
                // below 1.2 for that reason).
                self.info = Some(info);
                self.acl_credits = acl_packets;
                self.phase = Phase::Ready;
                self.events.push(HostEvent::Ready(info));
                return Ok(());
            }
            Step::LeReadBufferSize => {
                let le = LeBufferSize::parse(p).map_err(malformed)?;
                // §7.8.2: length 0 means LE shares the Read_Buffer_Size buffers.
                let shared = le.acl_length == 0;
                let (acl_length, acl_packets) = if shared {
                    (self.init.buffer.acl_length, self.init.buffer.acl_packets)
                } else {
                    (le.acl_length, le.acl_packets as u16)
                };
                if acl_length < MIN_LE_ACL_LENGTH || acl_packets == 0 {
                    return Err(FailureKind::Malformed);
                }
                self.info = Some(ControllerInfo {
                    version: self.init.version,
                    buffer: self.init.buffer,
                    le_buffer: le,
                    acl_length,
                    acl_packets,
                    shared_buffers: shared,
                    public_address_set: self.init.public_address_set,
                    le: true,
                    features: None,
                });
                (Step::SetEventMask, Command::SetEventMask(hci::EVENT_MASK))
            }
            Step::SetEventMask => (Step::LeSetEventMask, Command::LeSetEventMask(hci::LE_EVENT_MASK)),
            Step::LeSetEventMask => {
                let info = self.info.ok_or(FailureKind::Malformed)?;
                self.acl_credits = info.acl_packets;
                self.phase = Phase::Ready;
                self.events.push(HostEvent::Ready(info));
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.queue(now, next, cmd);
        Ok(())
    }

    fn on_connection_complete(&mut self, now: Millis, c: LeConnectionComplete) {
        let Phase::Connect(phase) = self.phase else {
            self.counters.unexpected_events += 1;
            return;
        };
        let Some(run) = self.connect.take() else {
            self.counters.unexpected_events += 1;
            return;
        };
        let cancelling = matches!(phase, ConnectPhase::Cancel | ConnectPhase::CancelWaiting { .. });
        if c.status != status::SUCCESS {
            self.phase = Phase::Ready;
            // §7.8.13: a cancelled attempt completes with Unknown Connection Identifier.
            let kind = if cancelling && c.status == status::UNKNOWN_CONNECTION_IDENTIFIER {
                FailureKind::Timeout
            } else {
                FailureKind::Status(c.status)
            };
            self.fail(Step::ConnectionComplete, kind);
            return;
        }
        // Connected before the cancel went out: drop the cancel if it has not been sent.
        if let Some(i) = self.cmds.iter().position(|q| q.step == Step::CreateConnectionCancel && !q.sent) {
            self.cmds.remove(i);
            if i == 0
                && let Some(next) = self.cmds.first_mut()
            {
                next.since = now;
            }
        }
        let kind = if c.peer_address_type & 1 != 0 { AddressKind::Random } else { AddressKind::Public };
        let peer = run.peer.unwrap_or(Peer { kind, address: c.peer_address });
        self.link = Some(Link {
            handle: c.handle,
            peer,
            own: run.own,
            encrypted: false,
            mtu: att::DEFAULT_MTU,
            mtu_exchanged: false,
            att: None,
            rx: Reassembler::new(self.config.att_mtu as usize),
        });
        self.phase = Phase::Connected;
        if c.role != 0x00 || !peer.matches(c.peer_address_type, &c.peer_address.0) {
            self.fail(Step::ConnectionComplete, FailureKind::UnexpectedPeer);
            self.start_disconnect(now);
            return;
        }
        self.events.push(HostEvent::Connected(Connection {
            handle: c.handle,
            peer,
            interval: c.interval,
            latency: c.latency,
            supervision_timeout: c.supervision_timeout,
        }));
    }

    fn on_disconnection(&mut self, status: u8, handle: u16, reason: u8) {
        if !self.link.as_ref().is_some_and(|l| l.handle == handle) {
            self.counters.unexpected_events += 1;
            return;
        }
        if status != status::SUCCESS {
            if let Phase::Disconnecting(Some(_)) = self.phase {
                self.phase = Phase::Connected;
                self.fail(Step::DisconnectionComplete, FailureKind::Status(status));
            } else {
                self.counters.unexpected_events += 1;
            }
            return;
        }
        if let Some(a) = self.link.take().and_then(|l| l.att) {
            self.fail(a.step, FailureKind::Disconnected(reason));
        }
        if self.pairing.take().is_some() {
            self.events.push(HostEvent::PairingFailed(smp::reason::UNSPECIFIED));
        }
        // §4.3: buffers of a disconnected handle are free again.
        self.acl_out.clear();
        self.acl_credits = self.info.map_or(0, |i| i.acl_packets);
        self.phase = Phase::Ready;
        self.events.push(HostEvent::Disconnected { reason });
    }

    fn on_att(&mut self, pdu: &[u8]) {
        use att::opcode::*;
        let att_mtu = self.config.att_mtu;
        let Some(&op) = pdu.first() else {
            self.counters.att_unexpected += 1;
            return;
        };
        let Some(link) = self.link.as_mut() else { return };
        let outstanding = link.att.map(|a| a.request);
        match op {
            ERROR_RSP => match ErrorResponse::parse(pdu) {
                Ok(e) if outstanding == Some(e.request) => {
                    if link.att.take().is_some_and(|a| a.step == Step::ExchangeMtu) {
                        // The server keeps the default ATT_MTU (§3.4.2).
                        link.mtu_exchanged = true;
                    }
                    self.events.push(HostEvent::AttError(e));
                }
                _ => self.att_mismatch(),
            },
            EXCHANGE_MTU_RSP | FIND_INFORMATION_RSP | READ_BY_TYPE_RSP | READ_RSP | WRITE_RSP if outstanding.is_some_and(|r| r + 1 == op) => {
                let Some(a) = link.att.take() else { return };
                let event = match op {
                    EXCHANGE_MTU_RSP => att::parse_mtu(pdu).map(|server| {
                        // §3.4.2.2: the smaller of the two, never below the default.
                        let mtu = server.min(att_mtu).max(att::DEFAULT_MTU);
                        link.mtu = mtu;
                        link.mtu_exchanged = true;
                        HostEvent::MtuExchanged { mtu }
                    }),
                    READ_BY_TYPE_RSP => att::parse_read_by_type_response(pdu).map(HostEvent::ReadByType),
                    FIND_INFORMATION_RSP => att::parse_find_information_response(pdu).map(HostEvent::Information),
                    WRITE_RSP if pdu.len() == 1 => Ok(HostEvent::Written { handle: a.handle }),
                    WRITE_RSP => Err(Error::Malformed),
                    _ => Ok(HostEvent::ReadValue { handle: a.handle, value: pdu[1..].to_vec() }),
                };
                match event {
                    Ok(e) => self.events.push(e),
                    Err(_) => self.fail(a.step, FailureKind::Malformed),
                }
            }
            // The server's client may exchange MTU too; answer with ours (§3.4.2.2).
            EXCHANGE_MTU_REQ => match att::parse_mtu(pdu) {
                Ok(client) => {
                    if !link.mtu_exchanged {
                        link.mtu = client.min(att_mtu).max(att::DEFAULT_MTU);
                        link.mtu_exchanged = true;
                    }
                    self.send_l2cap(l2cap::CID_ATT, &att::exchange_mtu(EXCHANGE_MTU_RSP, att_mtu));
                }
                Err(_) => {
                    self.send_l2cap(l2cap::CID_ATT, &att::error_response(op, 0, att::error_code::INVALID_PDU));
                }
            },
            // §3.4.7.1 and §3.4.7.2: every indication is confirmed.
            HANDLE_VALUE_NTF | HANDLE_VALUE_IND if pdu.len() >= 3 => {
                let handle = u16::from_le_bytes([pdu[1], pdu[2]]);
                self.events.push(HostEvent::Notification { handle, value: pdu[3..].to_vec() });
                if op == HANDLE_VALUE_IND {
                    self.send_l2cap(l2cap::CID_ATT, &[HANDLE_VALUE_CFM]);
                }
            }
            HANDLE_VALUE_IND => self.send_l2cap(l2cap::CID_ATT, &[HANDLE_VALUE_CFM]),
            op if att::is_request(op) => {
                self.send_l2cap(l2cap::CID_ATT, &att::error_response(op, 0, att::error_code::REQUEST_NOT_SUPPORTED));
            }
            op if att::is_response(op) => self.att_mismatch(),
            // Notifications and commands need no answer.
            _ => {}
        }
    }

    /// A response that does not answer the outstanding request ends that request.
    fn att_mismatch(&mut self) {
        match self.link.as_mut().and_then(|l| l.att.take()) {
            Some(a) => self.fail(a.step, FailureKind::Malformed),
            None => self.counters.att_unexpected += 1,
        }
    }
}
