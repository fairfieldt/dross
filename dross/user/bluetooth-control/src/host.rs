//! The backend every real controller uses: the shared host (`bt-host`) over a
//! platform's HCI link. The platform starts its controller (firmware, vendor
//! set-up), hands over the link and calls [`HostBackend::poll`] from its loop.
use crate::{service::Backend, *};
use alloc::vec::Vec;
use bt_host::{
    Address, Host, HostEvent,
    hci::PacketType,
    host::{Config, DiscoveryConfig, Failure, FailureKind, State, Step},
};

/// Unframed HCI packets to and from a started controller. Neither call blocks.
pub trait Link {
    /// False if the packet could not be queued; the host's own timeout then reports it.
    fn send(&mut self, kind: PacketType, packet: &[u8]) -> bool;
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)>;
    /// Random bytes, for the private address used while scanning.
    fn random(&mut self, out: &mut [u8]);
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
    /// True while a procedure runs, so the owner polls sooner.
    pub fn busy(&self) -> bool {
        !self.link_failed && !matches!(self.host.state(), State::Ready | State::Connected)
    }

    /// The controller's state is unknown: what a broken host leaves (see [`HostEvent::Failed`]).
    fn lost(&mut self) {
        self.ready = false;
        self.power = Power::Unknown;
        if self.state == DiscoveryState::Running {
            self.state = DiscoveryState::Failed;
        }
        self.wanted = false;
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
                    self.notices.push(Notice::Ready(info));
                    // Scan requests go out under a fresh private address, not this machine's own.
                    if self.power == Power::On {
                        let mut random = [0u8; 6];
                        self.link.random(&mut random);
                        if let Some(address) = Address::random_static(random) {
                            let _ = self.host.set_random_address(ms, address);
                        }
                    }
                }
                HostEvent::DiscoveryComplete { devices, reports, rssi, rssi_unavailable, .. } => {
                    self.found = devices.iter().take(MAX_DISCOVERED).map(device).collect();
                    self.state = DiscoveryState::Complete;
                    let classic = self.found.iter().filter(|d| d.id.transport == Transport::Classic).count();
                    let le = self.found.len() - classic;
                    self.notices.push(Notice::Discovered { le, classic, reports, rssi, rssi_unavailable });
                }
                HostEvent::Failed(failure) => {
                    if self.host.state() == State::Broken {
                        // The controller's state is unknown: start again from HCI_Reset.
                        self.lost();
                    }
                    self.notices.push(Notice::Failed(failure));
                }
                _ => {}
            }
        }
        // A discovery asked for while another procedure ran starts when the host is free.
        if self.wanted && self.power == Power::On && self.host.state() == State::Ready {
            self.wanted = false;
            if self.host.start_discovery(ms, self.discovery).is_err() {
                self.state = DiscoveryState::Failed;
            }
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
        Description {
            backend: self.kind,
            readiness: if ready { Readiness::Ready } else { Readiness::Unavailable },
            // Pairing and connections follow when the host has SMP and HID.
            operations: if ready { operation::DISCOVER | operation::POWER } else { 0 },
            transports: if self.discovery.le_ms != 0 { transports::LE } else { 0 }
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
        if self.power != Power::On {
            return Err(Error::BadState);
        }
        self.found.clear();
        self.state = DiscoveryState::Running;
        self.wanted = true;
        Ok(())
    }
    fn discovery(&self) -> (DiscoveryState, &[Device]) {
        (self.state, &self.found)
    }
    fn pair(&mut self, _id: DeviceId, _now: u64) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn pairing(&self) -> Pairing {
        Pairing::IDLE
    }
    fn confirm(&mut self, _accept: bool, _now: u64) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn connect(&mut self, _id: DeviceId, _now: u64) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn disconnect(&mut self, _id: DeviceId, _now: u64) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn forget(&mut self, _id: DeviceId) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn devices(&self) -> Vec<Device> {
        Vec::new()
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
        assert_eq!(c.backend().description().operations, operation::DISCOVER | operation::POWER);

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
        // What the host cannot do yet is refused, not pretended.
        assert_eq!(c.handle(Authority::Manage, Request::Pair(keys.id), now), Err(Error::Unsupported));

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
}
