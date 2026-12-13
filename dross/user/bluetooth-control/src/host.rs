//! The backend every real controller uses: the shared host (`bt-host`) over a
//! platform's HCI link. The platform starts its controller (firmware, vendor
//! set-up), hands over the link and calls [`HostBackend::poll`] from its loop.
use crate::{service::Backend, *};
use alloc::vec::Vec;
use bt_host::{
    Address, AddressKind, ConnectConfig, Host, HostEvent, Peer,
    hci::PacketType,
    hid::{self, Hid, Inputs, Outcome},
    host::{Config, DiscoveryConfig, Failure, FailureKind, State, Step},
    smp::Bond,
};

/// Unframed HCI packets to and from a started controller. Neither call blocks.
pub trait Link {
    /// False if the packet could not be queued; the host's own timeout then reports it.
    fn send(&mut self, kind: PacketType, packet: &[u8]) -> bool;
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)>;
    /// Random bytes, for the private address used while scanning.
    fn random(&mut self, out: &mut [u8]);
    /// Fresh kernel entropy for pairing. A transport without that capability fails closed.
    fn pairing_draw(&mut self) -> Option<u32> { None }
    /// The link is gone for good (its transport failed): nothing sent will arrive and nothing
    /// more will be received. [`HostBackend::poll`] then treats the host as broken without
    /// waiting for its timeouts and stops using the link.
    fn failed(&self) -> bool {
        false
    }
}

/// What the owner should know about, beyond the service's own state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// HCI start-up finished: versions and buffers as the controller reports them.
    Ready(bt_host::host::ControllerInfo),
    /// A paired input device's boot reports are on (a keyboard's, a mouse's or both), or None: it has none this host
    /// can read (report protocol only).
    Input(Option<Inputs>),
    /// A discovery ended with this many LE and BR/EDR devices. `reports` counts its LE
    /// advertising reports, `rssi` their signal strength in bt-host's 5 dB bins, and
    /// `rssi_unavailable` the reports without one (see `bt_host::HostEvent::DiscoveryComplete`).
    Discovered {
        le: usize,
        classic: usize,
        reports: u32,
        rssi: bt_host::RssiHistogram,
        rssi_unavailable: u32,
    },
    Failed(bt_host::Failure),
}

pub struct HostBackend<L: Link> {
    host: Host,
    link: L,
    kind: BackendKind,
    address: Option<[u8; 6]>,
    ready: bool,
    power: Power,
    /// Start-up or a reset is running towards this power state.
    target: Power,
    state: DiscoveryState,
    found: Vec<Device>,
    wanted: bool,
    notices: Vec<Notice>,
    /// What each discovery runs.
    discovery: DiscoveryConfig,
    /// [`Link::failed`] was seen and reported; the link is no longer used.
    link_failed: bool,
    /// Paired devices with their keys (kept in memory; a platform may persist them).
    bonds: Vec<(Device, Bond)>,
    /// The bonds changed since the platform last took them for its store.
    bonds_changed: bool,
    pairing: Pairing,
    /// The connection being made, and why.
    procedure: Option<Procedure>,
    /// The device the link is up to.
    connected: Option<DeviceId>,
    /// HID over GATT being set up on the link, then the reports it delivers.
    hid: Option<Hid>,
    inputs: Inputs,
    input: Vec<Input>,
    /// A wait for any paired keyboard or mouse to come back is under way (bt-host's accept-list connect).
    returning: bool,
    /// When the next such wait may start.
    returning_at: u64,
    /// Disconnected on purpose: not connected again until Connect.
    held: Vec<DeviceId>,
    /// A pairing or connection asked for while a wait was being cancelled: it starts when the host is free.
    queued: Option<Procedure>,
    /// The controller does LE (bt-host's `ControllerInfo::le`), once start-up has said.
    le: Option<bool>,
    pub(crate) classic_store: Option<classic_input::Storage>,
    classic: Option<classic_input::Profile>,
}

/// Scanning while waiting for paired devices: 30 ms of every 160 ms, a fifth of the radio's time
/// (E §7.8.12 units of 0.625 ms).
const RETURN_SCAN_INTERVAL: u16 = 0x0100;
const RETURN_SCAN_WINDOW: u16 = 0x0030;
/// Each wait lasts this long and starts again at once; one the controller refuses is retried after
/// `RETURN_RETRY_MS`.
const RETURN_WAIT_MS: u32 = 30_000;
const RETURN_RETRY_MS: u64 = 30_000;

/// One report from a paired keyboard or mouse, in boot layout (HID 1.11 Appendix B).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    Keyboard([u8; 8]),
    Mouse { buttons: u8, dx: i32, dy: i32, wheel: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Procedure {
    Pair(DeviceId),
    Connect(DeviceId),
}

fn peer(id: DeviceId) -> Peer {
    Peer { kind: if id.address_type & 1 != 0 { AddressKind::Random } else { AddressKind::Public }, address: Address(id.address) }
}

fn device(d: &bt_host::Device) -> Device {
    let classic = d.transport == bt_host::Transport::Classic;
    Device {
        id: DeviceId {
            transport: if classic { Transport::Classic } else { Transport::Le },
            address_type: if classic { 0 } else { d.address_type & 3 },
            address: d.address.0,
        },
        flags: if d.connectable { flag::CONNECTABLE } else { 0 } | if d.is_input() { flag::INPUT } else { 0 },
        rssi: d.rssi,
        appearance: d.appearance.unwrap_or(0),
        class: d.class_of_device.unwrap_or(0) & 0xff_ffff,
        name: Name::new(d.name.as_deref().unwrap_or("")),
    }
}

impl<L: Link> HostBackend<L> {
    /// `address` is this machine's public address if the platform knows it.
    /// Start-up begins at the first [`HostBackend::poll`].
    pub fn new(link: L, kind: BackendKind, address: Option<[u8; 6]>) -> Self {
        Self {
            host: Host::new(Config::default()).expect("default host configuration"),
            link,
            kind,
            address,
            ready: false,
            power: Power::Unknown,
            target: Power::On,
            state: DiscoveryState::Idle,
            found: Vec::new(),
            wanted: false,
            notices: Vec::new(),
            discovery: DiscoveryConfig::new(),
            link_failed: false,
            bonds: Vec::new(),
            bonds_changed: false,
            pairing: Pairing::IDLE,
            procedure: None,
            connected: None,
            hid: None,
            inputs: Inputs::default(),
            input: Vec::new(),
            returning: false,
            returning_at: 0,
            held: Vec::new(),
            queued: None,
            le: None,
            classic_store: None, classic: None,
        }
    }

    /// Gives the link back, dropping the host and everything it held (a controller whose supply is
    /// being cut).
    pub fn into_link(self) -> L {
        self.link
    }

    /// The paired keyboards and mice to wait for: each by its identity address, with its IRK.
    fn returners(&self) -> Vec<(Peer, Option<[u8; 16]>)> {
        self.bonds
            .iter()
            .filter(|(d, _)| d.flags & flag::INPUT != 0 && d.id.transport == Transport::Le && !self.held.contains(&d.id))
            .take(bt_host::host::MAX_ACCEPTED)
            .map(|(d, b)| (b.identity.map_or(peer(d.id), |(kind, address)| Peer { kind, address }), b.irk))
            .collect()
    }
    /// The paired device a connection that came from the accept list is to.
    fn bonded(&self, p: Peer) -> Option<DeviceId> {
        self.bonds
            .iter()
            .find(|(d, b)| b.identity == Some((p.kind, p.address)) || (d.id.address == p.address.0 && peer(d.id).kind == p.kind))
            .map(|(d, _)| d.id)
    }
    /// Ends a wait for returning devices so the host can do what was asked.
    fn stop_returning(&mut self, ms: u64) {
        if self.returning {
            let _ = self.host.cancel_connect(ms);
        }
    }
    /// Discoveries run with `config` instead of [`DiscoveryConfig::new`] (an active LE scan,
    /// then an inquiry). A platform whose radio may only receive passes a passive, LE-only one:
    /// `active: false`, `inquiry_length: 0`.
    pub fn with_discovery(mut self, config: DiscoveryConfig) -> Self {
        self.discovery = config;
        self
    }
    pub fn link(&mut self) -> &mut L {
        &mut self.link
    }
    pub fn notices(&mut self) -> Vec<Notice> {
        core::mem::take(&mut self.notices)
    }
    /// Reports from the connected keyboard or mouse since the last call, oldest first.
    pub fn input(&mut self) -> Vec<Input> {
        if let Some(p)=&mut self.classic { self.input.append(&mut p.input); }
        core::mem::take(&mut self.input)
    }

    /// Sets up the connected device's boot reports if it is a paired input device.
    fn start_hid(&mut self, ms: u64) {
        let Some(id) = self.connected else { return };
        if self.hid.is_some() || !self.bonds.iter().any(|(d, _)| d.id == id && d.flags & flag::INPUT != 0) {
            return;
        }
        let mut hid = Hid::new();
        let first = hid.request();
        self.hid = Some(hid);
        self.hid_send(ms, first);
    }
    fn hid_step(&mut self, ms: u64, outcome: Outcome) {
        match outcome {
            Outcome::Send => {
                let next = self.hid.as_mut().and_then(Hid::request);
                self.hid_send(ms, next);
            }
            Outcome::Ready(inputs) => {
                self.hid = None;
                self.inputs = inputs;
                self.notices.push(Notice::Input(Some(inputs)));
            }
            Outcome::Unsupported | Outcome::Malformed => {
                self.hid = None;
                self.notices.push(Notice::Input(None));
            }
        }
    }
    fn hid_send(&mut self, ms: u64, request: Option<hid::Request>) {
        let sent = match request {
            Some(hid::Request::ReadByType { start, end }) => {
                self.host.read_by_type(ms, start, end, bt_host::att::Uuid::Uuid16(hid::CHARACTERISTIC))
            }
            Some(hid::Request::FindInformation { start, end }) => self.host.find_information(ms, start, end),
            Some(hid::Request::Write { handle, value }) => self.host.write(ms, handle, &value),
            Some(hid::Request::WriteCommand { handle, value }) => {
                let queued = self.host.write_command(handle, &value);
                if queued.is_ok() {
                    let outcome = self.hid.as_mut().map_or(Outcome::Malformed, Hid::sent);
                    return self.hid_step(ms, outcome);
                }
                queued
            }
            None => Err(bt_host::Error::InvalidState),
        };
        if sent.is_err() {
            self.hid_step(ms, Outcome::Unsupported);
        }
    }
    /// True while a procedure runs, so the owner polls sooner.
    pub fn busy(&self) -> bool {
        !self.link_failed && !matches!(self.host.state(), State::Ready | State::Connected)
    }

    /// Paired devices and their keys, for a platform that stores them.
    pub fn bonds(&self) -> &[(Device, Bond)] {
        &self.bonds
    }
    /// Devices paired earlier, from a platform's store.
    pub fn restore_bonds(&mut self, bonds: Vec<(Device, Bond)>) {
        self.bonds = bonds;
        self.bonds.truncate(MAX_PAIRED);
        self.bonds_changed = false;
    }
    /// The bonds to store, once after each pairing or Forget; None if nothing changed since the last call.
    pub fn changed_bonds(&mut self) -> Option<&[(Device, Bond)]> {
        core::mem::take(&mut self.bonds_changed).then_some(&self.bonds[..])
    }

    fn pairing_ended(&mut self, state: PairingState) {
        if let Some(device) = self.pairing.device {
            self.pairing = Pairing { state, device: Some(device), passkey: None };
        }
        if let Some(Procedure::Pair(_)) = self.procedure {
            self.procedure = None;
        }
    }

    /// The link went down, or never came up.
    fn unlinked(&mut self) {
        self.connected = None;
        if matches!(self.pairing.state, PairingState::InProgress | PairingState::DisplayPasskey) {
            self.pairing_ended(PairingState::Failed);
        }
        self.procedure = None;
    }

    fn on_event(&mut self, ms: u64, event: HostEvent) {
        match event {
            HostEvent::Connected(c) => match self.procedure {
                Some(Procedure::Pair(id)) => {
                    self.connected = Some(id);
                    let mut random = [0u8; 20];
                    self.link.random(&mut random);
                    let key: [u8; 16] = random[..16].try_into().unwrap_or([0; 16]);
                    let passkey = u32::from_le_bytes([random[16], random[17], random[18], random[19]]);
                    if self.host.pair(ms, key, passkey).is_err() {
                        self.pairing_ended(PairingState::Failed);
                        let _ = self.host.disconnect(ms);
                    }
                }
                Some(Procedure::Connect(id)) => {
                    self.connected = Some(id);
                    self.procedure = None;
                    match self.bonds.iter().find(|(d, _)| d.id == id).map(|(_, b)| b.clone()) {
                        Some(bond) => {
                            let _ = self.host.encrypt(ms, &bond);
                        }
                        None => {
                            let _ = self.host.disconnect(ms);
                        }
                    }
                }
                // A paired keyboard or mouse came back: encrypt with its key, then its reports start.
                None if self.returning => {
                    self.returning = false;
                    match self.bonded(c.peer).and_then(|id| self.bonds.iter().find(|(d, _)| d.id == id).cloned()) {
                        Some((device, bond)) => {
                            self.connected = Some(device.id);
                            let _ = self.host.encrypt(ms, &bond);
                        }
                        None => {
                            let _ = self.host.disconnect(ms);
                        }
                    }
                }
                None => {
                    let _ = self.host.disconnect(ms);
                }
            },
            HostEvent::Passkey(passkey) => {
                if self.pairing.state == PairingState::InProgress {
                    self.pairing = Pairing { state: PairingState::DisplayPasskey, device: self.pairing.device, passkey: Some(passkey) };
                }
            }
            HostEvent::Paired(bond) => {
                let Some(id) = self.pairing.device else { return };
                let mut device = self.found.iter().find(|d| d.id == id).copied().unwrap_or(Device {
                    id,
                    flags: 0,
                    rssi: None,
                    appearance: 0,
                    class: 0,
                    name: Name::new(""),
                });
                device.flags = (device.flags & (flag::CONNECTABLE | flag::INPUT)) | flag::PAIRED;
                device.rssi = None;
                self.bonds.retain(|(d, _)| d.id != id);
                if self.bonds.len() < MAX_PAIRED {
                    self.bonds.push((device, bond));
                    self.bonds_changed = true;
                    self.pairing_ended(PairingState::Paired);
                    self.start_hid(ms);
                } else {
                    self.pairing_ended(PairingState::Failed);
                }
            }
            HostEvent::PairingFailed(_) => {
                self.pairing_ended(PairingState::Failed);
                let _ = self.host.disconnect(ms);
            }
            // A reconnection's link is encrypted with the stored key: its reports may start.
            HostEvent::Encrypted { enabled: true } if self.pairing.state != PairingState::InProgress => self.start_hid(ms),
            HostEvent::ReadByType(list) if self.hid.is_some() => {
                let outcome = self.hid.as_mut().map_or(Outcome::Malformed, |h| h.read_by_type(&list));
                self.hid_step(ms, outcome);
            }
            HostEvent::Information(list) if self.hid.is_some() => {
                let outcome = self.hid.as_mut().map_or(Outcome::Malformed, |h| h.information(&list));
                self.hid_step(ms, outcome);
            }
            HostEvent::Written { .. } if self.hid.is_some() => {
                let outcome = self.hid.as_mut().map_or(Outcome::Malformed, |h| h.written(true));
                self.hid_step(ms, outcome);
            }
            HostEvent::AttError(error) if self.hid.is_some() => {
                let outcome = self.hid.as_mut().map_or(Outcome::Malformed, |h| h.att_error(&error));
                self.hid_step(ms, outcome);
            }
            HostEvent::Notification { handle, value } => {
                if Some(handle) == self.inputs.keyboard {
                    if let Some(report) = hid::keyboard(&value) {
                        self.input.push(Input::Keyboard(report));
                    }
                } else if Some(handle) == self.inputs.mouse {
                    if let Some((buttons, dx, dy, wheel)) = hid::mouse(&value) {
                        self.input.push(Input::Mouse { buttons, dx, dy, wheel });
                    }
                }
            }
            HostEvent::Disconnected { .. } => {
                // Keys still down are released: nothing more will come from it.
                if self.inputs.keyboard.is_some() {
                    self.input.push(Input::Keyboard([0; 8]));
                }
                if self.inputs.mouse.is_some() {
                    self.input.push(Input::Mouse { buttons: 0, dx: 0, dy: 0, wheel: 0 });
                }
                self.hid = None;
                self.inputs = Inputs::default();
                self.unlinked();
            }
            _ => {}
        }
    }

    /// The controller's state is unknown: what a broken host leaves (see [`HostEvent::Failed`]).
    fn lost(&mut self) {
        if let Some(mut p)=self.classic.take() {p.end(false); self.input.append(&mut p.input);}
        self.ready = false;
        self.power = Power::Unknown;
        if self.state == DiscoveryState::Running {
            self.state = DiscoveryState::Failed;
        }
        self.wanted = false;
        self.unlinked();
    }

    /// True once [`Link::failed`] has said so. The first time, the backend is left as a broken
    /// host leaves it and one [`Notice::Failed`] is queued. Its step is what the backend knows
    /// (a running discovery, a start-up or reset, or idle); its kind is a timeout, as the host
    /// would report it once its bound passed with no answer.
    fn link_down(&mut self) -> bool {
        if self.link_failed {
            return true;
        }
        if !self.link.failed() {
            return false;
        }
        self.link_failed = true;
        let step = if self.state == DiscoveryState::Running {
            Step::DiscoveryScanning
        } else if !self.ready {
            Step::Reset
        } else {
            Step::Idle
        };
        self.lost();
        self.notices.push(Notice::Failed(Failure { step, kind: FailureKind::Timeout }));
        true
    }

    /// Moves packets both ways and advances the host. `now` is monotonic ns. Does nothing once
    /// the link has failed.
    pub fn poll(&mut self, now: u64) {
        if self.link_down() {
            return;
        }
        let ms = now / 1_000_000;
        if matches!(self.host.state(), State::Off | State::Broken) && self.power != self.target {
            let _ = self.host.start(ms);
        }
        while let Some((kind, packet)) = self.link.recv() {
            if let Some(c)=self.classic.as_mut(){ c.receive(kind,&packet,ms,self.host.state()==State::Ready); }
            let _ = self.host.handle_packet(ms, kind, &packet);
        }
        if self.link_down() {
            return;
        }
        self.host.tick(ms);
        while let Some(event) = self.host.poll_event() {
            match event {
                HostEvent::Ready(info) => {
                    self.ready = true;
                    self.power = self.target;
                    self.le = Some(info.le);
                    self.classic=self.classic_store.clone().and_then(|store|classic_input::Profile::open(store,info));
                    // A BR/EDR peer knows this machine by the controller's own address.
                    if self.address.is_none() {
                        self.address = self.host.public_address().map(|a| a.0);
                    }
                    self.notices.push(Notice::Ready(info));
                    // Scan requests go out under a fresh private address, not this machine's own.
                    if self.power == Power::On && info.le {
                        let mut random = [0u8; 6];
                        self.link.random(&mut random);
                        if let Some(address) = Address::random_static(random) {
                            let _ = self.host.set_random_address(ms, address);
                        }
                    }
                }
                HostEvent::DiscoveryComplete { devices, reports, rssi, rssi_unavailable, .. } => {
                    self.found = devices.iter().take(MAX_DISCOVERED).map(device).collect();
                    if let Some(c)=&self.classic {
                        let paired=c.devices();
                        for d in &mut self.found {
                            if !c.available(d) {d.flags &= !flag::CONNECTABLE}
                            if paired.iter().any(|b|b.id==d.id){d.flags |= flag::PAIRED}
                        }
                    }
                    self.state = DiscoveryState::Complete;
                    let classic = self.found.iter().filter(|d| d.id.transport == Transport::Classic).count();
                    let le = self.found.len() - classic;
                    self.notices.push(Notice::Discovered { le, classic, reports, rssi, rssi_unavailable });
                }
                // A wait for returning devices that ended with none: the next starts below. Not news.
                HostEvent::Failed(failure)
                    if self.returning && failure.step == Step::ConnectionComplete && failure.kind == FailureKind::Timeout =>
                {
                    self.returning = false;
                }
                HostEvent::Failed(failure) => {
                    if self.returning {
                        self.returning = false;
                        self.returning_at = ms.saturating_add(RETURN_RETRY_MS);
                    }
                    if self.host.state() == State::Broken {
                        // The controller's state is unknown: start again from HCI_Reset.
                        self.lost();
                    } else if failure.step == Step::ConnectionComplete && self.host.state() != State::Connected {
                        self.unlinked();
                    }
                    self.notices.push(Notice::Failed(failure));
                }
                other => self.on_event(ms, other),
            }
        }
        // A pairing or connection asked for during a wait starts once the wait has ended.
        if self.power == Power::On && self.host.state() == State::Ready && !self.returning {
            if let Some(procedure) = self.queued.take() {
                let id = match procedure {
                    Procedure::Pair(id) | Procedure::Connect(id) => id,
                };
                if self.host.connect(ms, ConnectConfig::new(peer(id))).is_ok() {
                    self.procedure = Some(procedure);
                } else if matches!(procedure, Procedure::Pair(_)) {
                    self.pairing_ended(PairingState::Failed);
                }
            }
        }
        // A discovery asked for while another procedure ran starts when the host is free.
        if self.wanted && self.power == Power::On && self.host.state() == State::Ready {
            self.wanted = false;
            if self.host.start_discovery(ms, self.discovery).is_err() {
                self.state = DiscoveryState::Failed;
            }
        }
        // Nothing else to do: wait for a paired keyboard or mouse to come back (after a restart, or
        // back in range), unless it was disconnected on purpose.
        if self.power == Power::On
            && self.host.state() == State::Ready
            && !self.returning
            && !self.wanted
            && self.queued.is_none()
            && self.procedure.is_none()
            && self.connected.is_none()
            && ms >= self.returning_at
        {
            let returners = self.returners();
            if !returners.is_empty() {
                let params = bt_host::hci::ConnectionParameters {
                    scan_interval: RETURN_SCAN_INTERVAL,
                    scan_window: RETURN_SCAN_WINDOW,
                    ..Default::default()
                };
                match self.host.connect_any(ms, &returners, params, RETURN_WAIT_MS) {
                    Ok(()) => self.returning = true,
                    Err(_) => self.returning_at = ms.saturating_add(RETURN_RETRY_MS),
                }
            }
        }
        if let Some(c)=&mut self.classic {
            c.tick(ms);
            if let Some(mut cmd)=self.host.classic_command(||c.command(ms)) {
                let ok=self.link.send(PacketType::Command,&cmd); cmd.fill(0);
                if !ok {c.end(true)}
            }
            while let Some(acl)=c.acl(){if !self.link.send(PacketType::Acl,&acl){c.end(true);break}}
        }
        while let Some(out) = self.host.poll_transmit() {
            self.link.send(out.kind, &out.bytes);
        }
        self.link_down();
    }
}

impl<L: Link> Backend for HostBackend<L> {
    fn description(&self) -> Description {
        let ready = self.ready && !self.link_failed && self.host.state() != State::Broken;
        // A controller without LE finds BR/EDR devices; pairing them is not here yet.
        let le = self.le != Some(false);
        Description {
            backend: self.kind,
            readiness: if ready { Readiness::Ready } else { Readiness::Unavailable },
            // LE pairing and connections; BR/EDR devices are found but not yet paired.
            operations: match (ready, le) {
                (false, _) => 0,
                (true, true) => operation::ALL,
                (true,false) if self.classic.is_some()=>operation::ALL,
                (true, false) => operation::DISCOVER | operation::POWER,
            },
            transports: if le && self.discovery.le_ms != 0 { transports::LE } else { 0 }
                | if self.discovery.inquiry_length != 0 { transports::CLASSIC } else { 0 },
        }
    }
    fn power(&self) -> Power {
        self.power
    }
    fn address(&self) -> Option<[u8; 6]> {
        self.address
    }
    /// Off resets the controller and leaves it idle: no scanning, no links. On is the state
    /// after start-up. (Cutting the radio's supply is the platform's power policy, not this.)
    fn set_power(&mut self, on: bool, now: u64) -> Result<()> {
        let target = if on { Power::On } else { Power::Off };
        if self.link_failed {
            return Err(Error::Unavailable);
        }
        if self.power == target && self.target == target {
            return Ok(());
        }
        self.host.start(now / 1_000_000).map_err(|_| Error::WouldBlock)?;
        self.target = target;
        self.power = Power::Unknown;
        self.ready = false;
        self.wanted = false;
        self.found.clear();
        self.state = DiscoveryState::Idle;
        Ok(())
    }
    fn start_discovery(&mut self, _now: u64) -> Result<()> {
        if self.classic.as_ref().is_some_and(|c|c.busy()){return Err(Error::WouldBlock)}
        if self.power != Power::On {
            return Err(Error::BadState);
        }
        self.found.clear();
        self.state = DiscoveryState::Running;
        self.wanted = true;
        self.stop_returning(_now / 1_000_000);
        Ok(())
    }
    fn discovery(&self) -> (DiscoveryState, &[Device]) {
        (self.state, &self.found)
    }
    /// LE devices only: connects, then pairs (a keyboard gets a passkey to type). One at a time.
    fn pair(&mut self, id: DeviceId, now: u64) -> Result<()> {
        if let Some(c)=&mut self.classic {
            if self.host.state()!=State::Ready || self.wanted || c.busy(){return Err(Error::WouldBlock)}
            let d=self.found.iter().find(|d|d.id==id&&d.flags&flag::CONNECTABLE!=0).ok_or(Error::Unsupported)?;
            let pin=(0..8).find_map(|_|bt_host::hidp::security::display_pin(self.link.pairing_draw()?)).ok_or(Error::Unavailable)?;
            return c.pair(*d,pin,now/1_000_000)
        }
        if self.power != Power::On || self.link_failed {
            return Err(Error::BadState);
        }
        // BR/EDR pairing (legacy PIN or simple pairing for input devices) is not here yet; nor anything LE without LE.
        if id.transport != Transport::Le || self.le == Some(false) {
            return Err(Error::Unsupported);
        }
        if self.procedure.is_some() || self.queued.is_some() || self.connected.is_some() || !(self.host.state() == State::Ready || self.returning) {
            return Err(Error::WouldBlock);
        }
        let found = self.found.iter().find(|d| d.id == id).ok_or(Error::Unavailable)?;
        if found.flags & flag::CONNECTABLE == 0 || self.bonds.iter().any(|(d, _)| d.id == id) {
            return Err(Error::BadState);
        }
        if self.bonds.len() >= MAX_PAIRED {
            return Err(Error::Limit);
        }
        if self.returning {
            self.stop_returning(now / 1_000_000);
            self.queued = Some(Procedure::Pair(id));
        } else {
            self.host.connect(now / 1_000_000, ConnectConfig::new(peer(id))).map_err(|_| Error::WouldBlock)?;
            self.procedure = Some(Procedure::Pair(id));
        }
        self.pairing = Pairing { state: PairingState::InProgress, device: Some(id), passkey: None };
        Ok(())
    }
    fn pairing(&self) -> Pairing {
        if let Some(c)=&self.classic{return c.pairing}
        self.pairing
    }
    /// Legacy pairing has no numeric comparison: the only answer is a refusal, which cancels.
    fn confirm(&mut self, accept: bool, now: u64) -> Result<()> {
        if let Some(c)=&mut self.classic {
            if !accept && c.pairing.state==PairingState::DisplayPasskey {c.end(true);return Ok(())}
            return Err(Error::BadState)
        }
        if accept || !matches!(self.pairing.state, PairingState::InProgress | PairingState::DisplayPasskey) {
            return Err(Error::BadState);
        }
        self.pairing_ended(PairingState::Failed);
        if self.connected.is_some() {
            let _ = self.host.disconnect(now / 1_000_000);
        }
        Ok(())
    }
    fn connect(&mut self, id: DeviceId, now: u64) -> Result<()> {
        if let Some(c)=&mut self.classic {
            if self.host.state()!=State::Ready || self.wanted{return Err(Error::WouldBlock)}
            return c.connect(id,now/1_000_000)
        }
        if self.power != Power::On || self.link_failed {
            return Err(Error::BadState);
        }
        if self.le == Some(false) {
            return Err(Error::Unsupported);
        }
        if !self.bonds.iter().any(|(d, _)| d.id == id) {
            return Err(Error::BadState);
        }
        if self.connected == Some(id) {
            return Ok(());
        }
        // Connect undoes a Disconnect: it comes back by itself again from now on.
        self.held.retain(|h| *h != id);
        if self.procedure.is_some() || self.queued.is_some() || self.connected.is_some() || !(self.host.state() == State::Ready || self.returning) {
            return Err(Error::WouldBlock);
        }
        if self.returning {
            self.stop_returning(now / 1_000_000);
            self.queued = Some(Procedure::Connect(id));
            return Ok(());
        }
        self.host.connect(now / 1_000_000, ConnectConfig::new(peer(id))).map_err(|_| Error::WouldBlock)?;
        self.procedure = Some(Procedure::Connect(id));
        Ok(())
    }
    fn disconnect(&mut self, id: DeviceId, now: u64) -> Result<()> {
        if let Some(c)=&mut self.classic{return c.disconnect(id)}
        if self.connected != Some(id) {
            return Err(Error::BadState);
        }
        self.host.disconnect(now / 1_000_000).map_err(|_| Error::WouldBlock)?;
        // On purpose: it stays disconnected until Connect.
        if !self.held.contains(&id) {
            self.held.push(id);
        }
        Ok(())
    }
    fn forget(&mut self, id: DeviceId) -> Result<()> {
        if let Some(c)=&mut self.classic{return c.forget(id)}
        let at = self.bonds.iter().position(|(d, _)| d.id == id).ok_or(Error::BadState)?;
        self.bonds.remove(at);
        self.bonds_changed = true;
        self.held.retain(|h| *h != id);
        if self.pairing.device == Some(id) {
            self.pairing = Pairing::IDLE;
        }
        Ok(())
    }
    fn devices(&self) -> Vec<Device> {
        if let Some(c)=&self.classic{return c.devices()}
        self.bonds
            .iter()
            .map(|(d, _)| {
                let mut d = *d;
                if self.connected == Some(d.id) && self.host.state() == State::Connected {
                    d.flags |= flag::CONNECTED;
                }
                if d.flags & flag::INPUT != 0 && d.id.transport == Transport::Le && !self.held.contains(&d.id) {
                    d.flags |= flag::RECONNECTS;
                }
                d
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{service::{Authority, Controller}, wire::{Reply, Request}};
    use std::collections::VecDeque;

    /// A controller that answers every command with success and reports two
    /// advertisers while scanning and one device during an inquiry.
    #[derive(Default)]
    struct Script {
        to_host: VecDeque<Vec<u8>>,
        commands: Vec<u16>,
        /// LE_Scan_Type of the last LE_Set_Scan_Parameters: 0 passive, 1 active.
        scan_type: Option<u8>,
        mute: bool,
        /// The transport under the link has failed.
        fail: bool,
        /// Calls of send and recv after `fail` was set.
        used_after_fail: u32,
    }
    impl Link for Script {
        fn send(&mut self, kind: PacketType, p: &[u8]) -> bool {
            if self.fail {
                self.used_after_fail += 1;
                return false;
            }
            assert_eq!(kind, PacketType::Command);
            let opcode = u16::from_le_bytes([p[0], p[1]]);
            self.commands.push(opcode);
            if opcode == 0x200B {
                self.scan_type = Some(p[3]);
            }
            if self.mute {
                return true;
            }
            let complete = |ret: &[u8]| {
                let mut e = std::vec![0x0E, 3 + ret.len() as u8, 1, p[0], p[1]];
                e.extend_from_slice(ret);
                e
            };
            match opcode {
                0x1001 => self.to_host.push_back(complete(&[0, 0x0C, 0, 0, 0x0C, 0x0F, 0, 0, 0])),
                0x1009 => self.to_host.push_back(complete(&[0, 1, 2, 3, 4, 5, 6])),
                0x1005 => self.to_host.push_back(complete(&[0, 0xFD, 0x03, 0x40, 0x08, 0, 0x01, 0])),
                0x2002 => self.to_host.push_back(complete(&[0, 0xFB, 0, 0x0F])),
                0x200C if p[3] == 1 => {
                    self.to_host.push_back(complete(&[0]));
                    for (n, name) in [(1u8, &b"Keys"[..]), (2, b"")] {
                        let mut r = std::vec![0x02, 1, 0, 1, n, 0, 0, 0, 0, 0xC0, 0];
                        if !name.is_empty() {
                            r.extend_from_slice(&[name.len() as u8 + 1, 0x09]);
                            r.extend_from_slice(name);
                            r.extend_from_slice(&[3, 0x19, 0xC1, 0x03]);
                        }
                        r[10] = (r.len() - 11) as u8;
                        r.push(0xC8);
                        let mut e = std::vec![0x3E, r.len() as u8];
                        e.extend(r);
                        self.to_host.push_back(e);
                    }
                }
                0x0401 => {
                    self.to_host.push_back(std::vec![0x0F, 4, 0, 1, 0x01, 0x04]);
                    self.to_host.push_back(std::vec![0x22, 15, 1, 9, 9, 9, 9, 9, 9, 1, 0, 0x0C, 0x02, 0x5A, 0, 0, 0xD0]);
                    self.to_host.push_back(std::vec![0x01, 1, 0]);
                }
                _ => self.to_host.push_back(complete(&[0])),
            }
            true
        }
        fn recv(&mut self) -> Option<(PacketType, Vec<u8>)> {
            if self.fail {
                self.used_after_fail += 1;
                return None;
            }
            self.to_host.pop_front().map(|e| (PacketType::Event, e))
        }
        fn random(&mut self, out: &mut [u8]) {
            out.fill(0x5A);
        }
        fn failed(&self) -> bool {
            self.fail
        }
    }

    const MS: u64 = 1_000_000;
    fn settle(c: &mut Controller<HostBackend<Script>>, now: &mut u64, ms: u64) {
        for _ in 0..ms / 10 {
            *now += 10 * MS;
            c.backend().poll(*now);
        }
    }
    fn discover(c: &mut Controller<HostBackend<Script>>, generation: u64, now: u64) -> Result<DiscoveryPage> {
        match c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation, cursor: 0 }), now)? {
            Reply::Discover(page) => Ok(page),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn start_up_discovery_power_and_recovery_through_the_service() {
        let mut c = Controller::new(HostBackend::new(Script::default(), BackendKind::AppleBcm4387, Some([6, 5, 4, 3, 2, 1])));
        let mut now = 5_000 * MS;
        // Before start-up: described as unavailable, and nothing but observation is served.
        assert_eq!(c.backend().description().operations, 0);
        assert_eq!(discover(&mut c, 0, now), Err(Error::Unavailable));
        settle(&mut c, &mut now, 200);
        let status = c.status();
        assert_eq!((status.power, status.address, status.discovery), (Power::On, Some([6, 5, 4, 3, 2, 1]), DiscoveryState::Idle));
        assert!(matches!(c.backend().notices().as_slice(), [Notice::Ready(_)]));
        // Start-up, then the private address for scanning.
        assert_eq!(c.backend().link().commands, [0x0C03, 0x1001, 0x1009, 0x1005, 0x2002, 0x0C01, 0x2001, 0x2005]);
        assert_eq!(c.backend().description().operations, operation::ALL);

        let page = discover(&mut c, 0, now).unwrap();
        assert_eq!((page.generation, page.state, page.entries.len()), (1, DiscoveryState::Running, 0));
        settle(&mut c, &mut now, 3000);
        // Joined while running, not restarted.
        assert_eq!(discover(&mut c, 0, now).unwrap().generation, 1);
        settle(&mut c, &mut now, 3000);
        let page = discover(&mut c, 1, now).unwrap();
        assert_eq!((page.state, page.entries.len()), (DiscoveryState::Complete, 3));
        let keys = &page.entries[0];
        assert_eq!((keys.name.as_str(), keys.appearance, keys.rssi), ("Keys", 0x03C1, Some(-56)));
        assert_eq!(keys.flags, flag::CONNECTABLE | flag::INPUT);
        assert_eq!((page.entries[2].id.transport, page.entries[2].class), (Transport::Classic, 0x5A020C));
        // Two advertising reports, both at -56 dBm (0xC8); the inquiry result is not a report.
        let [Notice::Discovered { le: 2, classic: 1, reports: 2, rssi, rssi_unavailable: 0 }] = c.backend().notices()[..]
        else {
            panic!("one Discovered notice")
        };
        assert_eq!((rssi.count(), rssi.min, rssi.median(), rssi.max), (2, Some(-56), Some(-56), Some(-56)));
        // What the host cannot do yet is refused, not pretended: BR/EDR pairing.
        assert_eq!(c.handle(Authority::Manage, Request::Pair(page.entries[2].id), now), Err(Error::Unsupported));

        // Power off: a reset, then idle; discovery is refused until power is back.
        assert!(matches!(c.handle(Authority::Manage, Request::SetPower(false), now), Ok(Reply::Status(s)) if s.power == Power::Unknown));
        settle(&mut c, &mut now, 200);
        assert_eq!(c.status().power, Power::Off);
        assert_eq!(c.backend().link().commands.last(), Some(&0x2001));
        assert_eq!(discover(&mut c, 0, now), Err(Error::BadState));
        c.handle(Authority::Manage, Request::SetPower(true), now).unwrap();
        settle(&mut c, &mut now, 200);
        assert_eq!(c.status().power, Power::On);
        assert_eq!(discover(&mut c, 0, now).unwrap().generation, 2);

        // The controller stops answering: the discovery fails and the host starts over by itself.
        c.backend().link().mute = true;
        settle(&mut c, &mut now, 2000);
        assert_eq!(discover(&mut c, 2, now).map(|p| p.state), Err(Error::Unavailable));
        assert_eq!(c.status().discovery, DiscoveryState::Failed);
        c.backend().link().mute = false;
        settle(&mut c, &mut now, 3000);
        assert_eq!(c.status().power, Power::On);
        assert_eq!(discover(&mut c, 0, now).unwrap().generation, 3);
    }

    #[test]
    fn a_passive_le_only_discovery_sends_no_scan_request_and_no_inquiry() {
        let passive = DiscoveryConfig { active: false, inquiry_length: 0, ..DiscoveryConfig::new() };
        let backend = HostBackend::new(Script::default(), BackendKind::QualcommWcn3990, None).with_discovery(passive);
        let mut c = Controller::new(backend);
        let mut now = 5_000 * MS;
        settle(&mut c, &mut now, 200);
        assert_eq!(c.backend().description().transports, transports::LE);
        assert!(matches!(c.backend().notices().as_slice(), [Notice::Ready(_)]));
        let start = c.backend().link().commands.len();
        assert_eq!(discover(&mut c, 0, now).unwrap().state, DiscoveryState::Running);
        settle(&mut c, &mut now, 6000);
        let page = discover(&mut c, 1, now).unwrap();
        assert_eq!((page.state, page.entries.len()), (DiscoveryState::Complete, 2));
        assert!(page.entries.iter().all(|d| d.id.transport == Transport::Le));
        let [Notice::Discovered { le: 2, classic: 0, reports: 2, rssi, rssi_unavailable: 0 }] = c.backend().notices()[..]
        else {
            panic!("one Discovered notice")
        };
        assert_eq!(rssi.bins[bt_host::RssiHistogram::bin_of(-56)], 2);
        // Event mask, scan parameters, enable, disable; nothing else.
        assert_eq!(c.backend().link().commands[start..], [0x0C01, 0x200B, 0x200C, 0x200C]);
        assert_eq!(c.backend().link().scan_type, Some(0));
    }

    #[test]
    fn a_link_that_fails_mid_discovery_is_a_broken_host_reported_once() {
        let mut c = Controller::new(HostBackend::new(Script::default(), BackendKind::QualcommWcn3990, None));
        let mut now = 5_000 * MS;
        settle(&mut c, &mut now, 200);
        assert!(matches!(c.backend().notices().as_slice(), [Notice::Ready(_)]));
        assert_eq!(discover(&mut c, 0, now).unwrap().state, DiscoveryState::Running);
        settle(&mut c, &mut now, 1000);
        assert_eq!(c.status().discovery, DiscoveryState::Running);
        assert!(c.backend().notices().is_empty());
        let sent = c.backend().link().commands.len();

        c.backend().link().fail = true;
        // Long past every bound of the host: the link is not used again and nothing restarts.
        settle(&mut c, &mut now, 20_000);
        assert_eq!(
            c.backend().notices(),
            [Notice::Failed(Failure { step: Step::DiscoveryScanning, kind: FailureKind::Timeout })]
        );
        let status = c.status();
        assert_eq!((status.power, status.discovery), (Power::Unknown, DiscoveryState::Failed));
        let d = c.backend().description();
        assert_eq!((d.readiness, d.operations), (Readiness::Unavailable, 0));
        assert!(!c.backend().busy());
        assert_eq!(discover(&mut c, 0, now), Err(Error::Unavailable));
        assert_eq!(c.handle(Authority::Manage, Request::SetPower(true), now), Err(Error::Unavailable));
        assert_eq!(c.backend().set_power(true, now), Err(Error::Unavailable));
        settle(&mut c, &mut now, 1000);
        assert!(c.backend().notices().is_empty());
        assert_eq!(c.backend().link().commands.len(), sent);
        assert_eq!(c.backend().link().used_after_fail, 0);
    }

    /// A controller with one LE mouse nearby that pairs by Just Works and distributes its keys.
    mod pairing {
        use super::*;

        use crate::sim::Air;

        fn settle(c: &mut Controller<HostBackend<Air>>, now: &mut u64, ms: u64) {
            for _ in 0..ms / 10 {
                *now += 10 * MS;
                c.backend().poll(*now);
            }
        }
        fn ready(refuse: bool) -> (Controller<HostBackend<Air>>, u64, DeviceId) {
            let link = Air { refuse, ..Default::default() };
            let mut c = Controller::new(HostBackend::new(link, BackendKind::AppleBcm4387, None));
            let mut now = 1_000 * MS;
            settle(&mut c, &mut now, 200);
            let Ok(Reply::Discover(_)) = c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }), now)
            else {
                panic!()
            };
            settle(&mut c, &mut now, 13_000);
            let Ok(Reply::Discover(page)) = c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 1, cursor: 0 }), now)
            else {
                panic!()
            };
            assert_eq!(page.entries[0].name.as_str(), "Mouse");
            (c, now, page.entries[0].id)
        }

        #[test]
        fn a_mouse_pairs_disconnects_reconnects_with_its_bond_and_is_forgotten() {
            let (mut c, mut now, mouse) = ready(false);
            let Ok(Reply::Pairing(p)) = c.handle(Authority::Manage, Request::Pair(mouse), now) else { panic!() };
            assert_eq!(p, Pairing { state: PairingState::InProgress, device: Some(mouse), passkey: None });
            assert_eq!(c.handle(Authority::Manage, Request::Pair(mouse), now), Err(Error::WouldBlock));
            settle(&mut c, &mut now, 500);
            assert_eq!(c.backend().pairing(), Pairing { state: PairingState::Paired, device: Some(mouse), passkey: None });
            let Ok(Reply::Devices(list)) = c.handle(Authority::Manage, Request::ListDevices, now) else { panic!() };
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].flags, flag::CONNECTABLE | flag::INPUT | flag::PAIRED | flag::CONNECTED | flag::RECONNECTS);
            let bond = &c.backend().bonds()[0].1;
            assert_eq!((bond.ltk, bond.ediv, bond.authenticated), ([0x5A; 16], 0x1234, false));
            assert_eq!(c.handle(Authority::Manage, Request::Pair(mouse), now), Err(Error::WouldBlock));

            // Disconnect, then connect again: the link is encrypted with the stored key, no new pairing.
            c.handle(Authority::Manage, Request::Disconnect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            assert_eq!(c.status().connected, 0);
            assert!(!c.backend().link().linked);
            c.handle(Authority::Manage, Request::Connect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            assert_eq!((c.status().paired, c.status().connected), (1, 1));
            assert!(c.backend().link().linked);

            // Forget keeps the link only until it is dropped; pairing again is allowed afterwards.
            c.handle(Authority::Manage, Request::Disconnect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            assert_eq!(c.handle(Authority::Manage, Request::Forget(mouse), now), Ok(Reply::Forgotten));
            assert_eq!(c.handle(Authority::Manage, Request::Connect(mouse), now), Err(Error::BadState));
            assert_eq!(c.status().paired, 0);
        }

        #[test]
        fn a_bond_from_the_store_reconnects_after_a_restart_without_pairing() {
            let (mut c, mut now, mouse) = ready(false);
            assert!(c.backend().changed_bonds().is_none());
            c.handle(Authority::Manage, Request::Pair(mouse), now).unwrap();
            settle(&mut c, &mut now, 500);
            // Stored once, after the pairing.
            let bytes = crate::store::encode(c.backend().changed_bonds().expect("changed")).unwrap();
            assert!(c.backend().changed_bonds().is_none());

            // The next boot: a new backend with the stored bonds connects with the key; nothing pairs again.
            let (mut c, mut now, _) = ready(false);
            c.backend().restore_bonds(crate::store::decode(&bytes).unwrap());
            assert!(c.backend().changed_bonds().is_none());
            assert_eq!(c.status().paired, 1);
            c.handle(Authority::Manage, Request::Connect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            assert_eq!((c.status().paired, c.status().connected), (1, 1));
            assert!(c.backend().link().linked);
            assert_eq!(c.backend().pairing().state, PairingState::Idle);
            let bond = &c.backend().bonds()[0].1;
            assert_eq!((bond.ltk, bond.irk), ([0x5A; 16], Some([0x99; 16])));

            // Forget is stored too.
            c.handle(Authority::Manage, Request::Disconnect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            c.handle(Authority::Manage, Request::Forget(mouse), now).unwrap();
            assert_eq!(c.backend().changed_bonds().map(|b| b.len()), Some(0));
        }

        #[test]
        fn a_paired_mouse_sends_boot_reports_after_pairing_and_after_reconnecting() {
            let (mut c, mut now, mouse) = ready(false);
            c.handle(Authority::Manage, Request::Pair(mouse), now).unwrap();
            settle(&mut c, &mut now, 500);
            // Its notifications are on and it is in boot protocol.
            assert!(c.backend().notices().contains(&Notice::Input(Some(Inputs { keyboard: None, mouse: Some(0x13) }))));
            assert_eq!((c.backend().link().mode, c.backend().link().notifying), (Some(0), true));
            c.backend().link().report(&[0x01, 0x05, 0xFD]);
            settle(&mut c, &mut now, 20);
            assert_eq!(c.backend().input(), std::vec![Input::Mouse { buttons: 1, dx: 5, dy: -3, wheel: 0 }]);

            // Gone: the button is let go. Back, with the stored key: the reports start again.
            c.handle(Authority::Manage, Request::Disconnect(mouse), now).unwrap();
            settle(&mut c, &mut now, 200);
            assert_eq!(c.backend().input(), std::vec![Input::Mouse { buttons: 0, dx: 0, dy: 0, wheel: 0 }]);
            c.backend().link().notifying = false;
            c.backend().link().mode = None;
            c.handle(Authority::Manage, Request::Connect(mouse), now).unwrap();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.backend().link().mode, Some(0));
            c.backend().link().report(&[0x00, 0xFF, 0x01, 0x02]);
            settle(&mut c, &mut now, 20);
            assert_eq!(c.backend().input(), std::vec![Input::Mouse { buttons: 0, dx: -1, dy: 1, wheel: 2 }]);
        }

        #[test]
        fn a_paired_mouse_comes_back_by_itself_unless_it_was_disconnected_on_purpose() {
            let (mut c, mut now, mouse) = ready(false);
            c.handle(Authority::Manage, Request::Pair(mouse), now).unwrap();
            settle(&mut c, &mut now, 500);
            let bytes = crate::store::encode(c.backend().changed_bonds().unwrap()).unwrap();

            // The next start-up, the mouse asleep: the host waits for it, asking nothing of anyone.
            let link = Air { away: true, ..Default::default() };
            let mut c = Controller::new(HostBackend::new(link, BackendKind::AppleBcm4387, None));
            c.backend().restore_bonds(crate::store::decode(&bytes).unwrap());
            let mut now = 1_000 * MS;
            settle(&mut c, &mut now, 300);
            assert_eq!(c.backend().link().accept_list_connects, 1);
            assert_eq!(c.status().connected, 0);
            let Ok(Reply::Devices(list)) = c.handle(Authority::Manage, Request::ListDevices, now) else { panic!() };
            assert_eq!(list[0].flags & (flag::RECONNECTS | flag::CONNECTED), flag::RECONNECTS);
            // It wakes: connected, encrypted with its key, reports flowing. No Connect was asked for.
            c.backend().link().come_back();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 1);
            c.backend().link().report(&[0x00, 0x03, 0x04]);
            settle(&mut c, &mut now, 20);
            assert_eq!(c.backend().input(), std::vec![Input::Mouse { buttons: 0, dx: 3, dy: 4, wheel: 0 }]);

            // Out of range and back: the same.
            c.backend().link().go_away();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 0);
            c.backend().input();
            c.backend().link().come_back();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 1);

            // A search while it waits ends the wait, runs, and the wait starts again after it.
            c.backend().link().go_away();
            settle(&mut c, &mut now, 300);
            let waits = c.backend().link().accept_list_connects;
            let Ok(Reply::Discover(_)) = c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }), now)
            else {
                panic!()
            };
            settle(&mut c, &mut now, 13_000);
            assert_eq!(c.backend().discovery().0, DiscoveryState::Complete);
            assert!(c.backend().link().accept_list_connects > waits);
            c.backend().link().come_back();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 1);

            // Disconnected on purpose: it stays so while in range, and Connect brings it back for good.
            c.handle(Authority::Manage, Request::Disconnect(mouse), now).unwrap();
            settle(&mut c, &mut now, 300);
            let waits = c.backend().link().accept_list_connects;
            settle(&mut c, &mut now, 2_000);
            assert_eq!((c.status().connected, c.backend().link().accept_list_connects), (0, waits));
            let Ok(Reply::Devices(list)) = c.handle(Authority::Manage, Request::ListDevices, now) else { panic!() };
            assert_eq!(list[0].flags & flag::RECONNECTS, 0);
            c.handle(Authority::Manage, Request::Connect(mouse), now).unwrap();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 1);
            c.backend().link().go_away();
            settle(&mut c, &mut now, 300);
            c.backend().link().come_back();
            settle(&mut c, &mut now, 300);
            assert_eq!(c.status().connected, 1);
        }

        #[test]
        fn a_refused_pairing_disconnects_and_reports_failure() {
            let (mut c, mut now, mouse) = ready(true);
            c.handle(Authority::Manage, Request::Pair(mouse), now).unwrap();
            settle(&mut c, &mut now, 500);
            assert_eq!(c.backend().pairing(), Pairing { state: PairingState::Failed, device: Some(mouse), passkey: None });
            assert!(!c.backend().link().linked);
            assert_eq!(c.status().paired, 0);
            // Not discovered, not LE, or an observer: refused before any radio work.
            let elsewhere = DeviceId { address: [9; 6], ..mouse };
            assert_eq!(c.handle(Authority::Manage, Request::Pair(elsewhere), now), Err(Error::Unavailable));
            assert_eq!(c.handle(Authority::Observe, Request::Pair(mouse), now), Err(Error::Denied));
        }
    }
}
