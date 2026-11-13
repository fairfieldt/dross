// SPDX-License-Identifier: GPL-2.0-or-later
//! The running Wi-Fi service: the shared control API (`wifi/control`) over the
//! BCM4387, saved networks in the private store, the OETH link to netd, and
//! automatic joining and reconnection.
use super::*;
use apple_wifi::pcie::{self, Bus};
use oscar_wifi_control::{
    Description, Error as WError, Link, Radio, Readiness, Result as WResult, ScanPage, ScanRequest, ScanState,
    Ssid, Status, capability, fake::Snapshot,
    profile::{Profile, ProfileId, Secret},
    server::Server,
    service::{Backend, Controller},
    store,
};
use dross_rt::protocol::{directory, filesystem::{Directory, open_flags}, schema::PROTOCOL_FILES};

/// Wait between automatic join attempts while disconnected.
const RETRY_NS: u64 = 10_000_000_000;

struct Joined {
    id: ProfileId,
    bssid: [u8; 6],
    ssid: Ssid,
    frequency: u16,
    signal: i16,
}

pub(super) struct AppleBackend<B: Bus> {
    pub device: pcie::Device<B>,
    radio: bool,
    joined: Option<Joined>,
    /// Set by an explicit Disconnect: no automatic joining until the next Join.
    held: bool,
    seen: Vec<pcie::Seen>,
    snapshot: Snapshot,
}

impl<B: Bus> AppleBackend<B> {
    pub fn new(device: pcie::Device<B>, seen: Vec<pcie::Seen>) -> Self {
        let mut snapshot = Snapshot::default();
        snapshot.replace(seen.iter().filter_map(|s| s.bss()).collect());
        Self { device, radio: true, joined: None, held: false, seen, snapshot }
    }
    fn rescan(&mut self) -> WResult<()> {
        let seen = pcie::escan(&mut self.device, 15_000_000_000).map_err(|_| WError::Unavailable)?;
        self.snapshot.replace(seen.iter().filter_map(|s| s.bss()).collect());
        self.seen = seen;
        Ok(())
    }
    /// Join `profile`'s strongest visible BSS.
    fn connect(&mut self, id: ProfileId, profile: &Profile) -> WResult<()> {
        let ssid = profile.ssid();
        let Some(best) = self.seen.iter().filter(|s| s.ssid == ssid.as_bytes()).max_by_key(|s| s.rssi) else {
            return Err(WError::Unavailable);
        };
        let (bssid, signal, ap) = (best.bssid, best.rssi, pcie::parse_rsn(&best.ies));
        let frequency = best.bss().map(|b| b.frequency_mhz).unwrap_or(0);
        let security = match profile.secret() {
            None => pcie::Security::Open,
            Some(Secret::Passphrase(p)) => pcie::Security::Wpa2Psk(p),
            Some(Secret::Pmk(_)) => return Err(WError::Unsupported),
        };
        println!("apple-pcie-link: Wi-Fi joining saved network {} (SSID {} bytes)", id.get(), ssid.len());
        match pcie::join(&mut self.device, ssid.as_bytes(), security, ap.as_ref(), 20_000_000_000) {
            Ok(pcie::Joined::Authorized) => {
                println!("apple-pcie-link: Wi-Fi join authorized");
                self.joined = Some(Joined { id, bssid, ssid, frequency, signal });
                Ok(())
            }
            other => {
                println!("apple-pcie-link: Wi-Fi join result {other:?}");
                let _ = self.device.ioctl(0, 52, &[], 0); // BRCMF_C_DISASSOC
                Err(WError::Unavailable)
            }
        }
    }
    /// Notice a lost association from firmware events.
    fn follow_events(&mut self) {
        for e in core::mem::take(&mut self.device.events) {
            let lost = matches!(e.kind, 5 | 6 | 11 | 12) || (e.kind == 16 && e.flags & 1 == 0);
            if lost && self.joined.is_some() {
                println!("apple-pcie-link: Wi-Fi link lost (event {} reason {})", e.kind, e.reason);
                self.joined = None;
            }
        }
    }
}

impl<B: Bus> Backend for AppleBackend<B> {
    fn describe(&self) -> Description {
        Description {
            backend: oscar_wifi_control::BackendKind::AppleBrcmfmac,
            readiness: Readiness::Ready,
            operations: capability::ALL,
            security: capability::OPEN | capability::WPA2_PERSONAL_CCMP,
        }
    }
    fn status(&mut self, _now_ns: u64) -> WResult<Status> {
        let j = self.joined.as_ref();
        Ok(Status {
            radio: if self.radio { Radio::On } else { Radio::Off },
            link: if j.is_some() { Link::Authorized } else { Link::Down },
            profile: j.map(|j| j.id),
            bssid: j.map(|j| j.bssid),
            ssid: j.map(|j| j.ssid).unwrap_or(Ssid::new(b"").unwrap()),
            frequency_mhz: j.map(|j| j.frequency).filter(|&f| f != 0),
            signal_dbm: j.map(|j| j.signal),
            scan_generation: self.snapshot.generation,
            scan: if self.snapshot.generation == 0 { ScanState::Idle } else { ScanState::Complete },
        })
    }
    fn scan(&mut self, request: ScanRequest, _now_ns: u64) -> WResult<ScanPage> {
        if !self.radio {
            return Err(WError::BadState);
        }
        if request.generation == 0 {
            self.rescan()?;
        }
        self.snapshot.page(request)
    }
    fn join(&mut self, id: ProfileId, profile: &Profile, now_ns: u64) -> WResult<Status> {
        if !self.radio {
            return Err(WError::BadState);
        }
        self.held = false;
        if self.joined.is_some() {
            let _ = self.device.ioctl(0, 52, &[], 0);
            self.joined = None;
        }
        if !self.seen.iter().any(|s| s.ssid == profile.ssid().as_bytes()) {
            self.rescan()?;
        }
        self.connect(id, profile)?;
        self.status(now_ns)
    }
    fn disconnect(&mut self, now_ns: u64) -> WResult<Status> {
        let _ = self.device.ioctl(0, 52, &[], 0);
        self.joined = None;
        self.held = true;
        self.status(now_ns)
    }
    fn set_radio(&mut self, enabled: bool, now_ns: u64) -> WResult<Status> {
        if enabled != self.radio {
            if !enabled {
                let _ = self.device.ioctl(0, 52, &[], 0);
                self.joined = None;
            }
            self.device
                .set_int(if enabled { pcie::C_UP } else { pcie::C_DOWN }, 1)
                .map_err(|_| WError::Unavailable)?;
            if enabled {
                let _ = self.device.set_power_save(true);
            }
            self.radio = enabled;
            println!("apple-pcie-link: Wi-Fi radio {}", if enabled { "on" } else { "off" });
        }
        self.status(now_ns)
    }
}

/// Saved networks on the device, read and written through fsd's private
/// `wifi` service.
pub(super) struct Store {
    broker: Option<directory::Client>,
}
impl Store {
    pub fn new(view: Option<OwnedHandle>) -> Self {
        Self { broker: view.map(directory::Client::new) }
    }
    fn directory(&mut self) -> Result<Directory, alloc::string::String> {
        let broker = self.broker.as_mut().ok_or("no store")?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let c = broker
            .connect("wifi", PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline)
            .map_err(|e| alloc::format!("broker {e:?}"))?;
        Directory::new(c.endpoint).map_err(|e| alloc::format!("directory {e:?}"))
    }
    pub fn load(&mut self) -> Result<Vec<store::Network>, alloc::string::String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut d = self.directory()?;
        let mut f = d.open(store::FILE, open_flags::READ, deadline).map_err(|e| alloc::format!("open {e:?}"))?;
        let bytes = f.read_to_end(store::MAX_BYTES, deadline).map_err(|e| alloc::format!("read {e:?}"))?;
        store::decode(&bytes).map_err(|e| alloc::format!("decode {e:?}"))
    }
    pub fn save<B: Backend>(&mut self, controller: &Controller<B>) -> Result<(), alloc::string::String> {
        let networks: Vec<store::Network> = controller
            .profiles()
            .filter_map(|(_, p)| match p.secret() {
                None => Some(store::Network { kind: store::Kind::Open, ssid: p.ssid().as_bytes().to_vec(), secret: Vec::new() }),
                Some(Secret::Passphrase(s)) => {
                    Some(store::Network { kind: store::Kind::Wpa2, ssid: p.ssid().as_bytes().to_vec(), secret: s.to_vec() })
                }
                Some(Secret::Pmk(_)) => None,
            })
            .collect();
        let mut bytes = store::encode(&networks).map_err(|e| alloc::format!("encode {e:?}"))?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut d = self.directory()?;
        const PENDING: &str = "networks.pending";
        let result = (|| {
            let _ = d.remove(PENDING, deadline);
            let mut f = d
                .open(PENDING, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, deadline)
                .map_err(|e| alloc::format!("create {e:?}"))?;
            let _ = f.set_permissions(0o600, deadline);
            f.write_all(0, &bytes, deadline).map_err(|e| alloc::format!("write {e:?}"))?;
            f.sync(deadline).map_err(|e| alloc::format!("sync {e:?}"))?;
            drop(f);
            d.rename(PENDING, store::FILE, deadline).map_err(|e| alloc::format!("rename {e:?}"))?;
            d.sync(deadline).map_err(|e| alloc::format!("sync {e:?}"))
        })();
        bytes.fill(0);
        result
    }
}

/// Load saved networks into the controller.
pub(super) fn provision<B: Backend>(controller: &mut Controller<B>, networks: &[store::Network]) {
    for n in networks {
        let profile = match n.kind {
            store::Kind::Open => Profile::open(&n.ssid, None),
            store::Kind::Wpa2 => Profile::wpa2_personal(&n.ssid, None, Secret::Passphrase(&n.secret)),
            store::Kind::Wpa3 => continue,
        };
        if let Ok(profile) = profile {
            let _ = controller.provision(profile);
        }
    }
}

/// Longest wait between rounds: bounds the control service's latency, which is polled.
const ROUND_NS: u64 = 50_000_000;

/// What the service sleeps on between rounds: the Wi-Fi MSI and netd's frames on OETH.
pub(super) struct Wake {
    events: Option<dross_rt::events::Events>,
    notification: Option<OwnedHandle>,
    irq: Option<OwnedHandle>,
    pub interrupts: u64,
}
impl Wake {
    /// Binds the MSI if granted; without it (or if binding fails) the service polls every 2 ms.
    pub fn new(resource: Option<OwnedHandle>, oeth: Option<&OwnedHandle>, power: Option<&OwnedHandle>) -> Self {
        let mut wake = Self { events: None, notification: None, irq: None, interrupts: 0 };
        let Some(resource) = resource else { return wake };
        let bound = (|| -> sys::Result<()> {
            let mut events = dross_rt::events::Events::new(4)?;
            // SAFETY: a new notification this owner keeps.
            let notification = unsafe { OwnedHandle::from_raw(sys::notify_create()?) };
            let irq = sys::irq_bind(resource.as_handle().as_raw(), super::WIFI_IRQ, notification.as_handle().as_raw(), 1, 0)?;
            // SAFETY: the binding just returned.
            wake.irq = Some(unsafe { OwnedHandle::from_raw(irq) });
            events.watch(notification.as_handle(), dross_abi::event::PENDING, 1)?;
            if let Some(oeth) = oeth {
                events.watch(oeth.as_handle(), dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED, 2)?;
            }
            if let Some(power) = power {
                events.watch(power.as_handle(), dross_abi::event::READABLE | dross_abi::event::PEER_CLOSED, 3)?;
            }
            wake.events = Some(events);
            wake.notification = Some(notification);
            Ok(())
        })();
        match bound {
            Ok(()) => println!("apple-pcie-link: Wi-Fi interrupt bound (AIC {})", super::WIFI_IRQ),
            Err(e) => {
                println!("apple-pcie-link: Wi-Fi interrupt not bound: {e:?}; polling");
                wake.irq = None;
            }
        }
        wake
    }
    pub fn bound(&self) -> bool {
        self.events.is_some()
    }
    /// Unmasks the interrupt, then sleeps until it fires, a frame arrives or `timeout_ns` passes.
    fn wait(&mut self, timeout_ns: u64) {
        let (Some(events), Some(irq), Some(notification)) = (self.events.as_mut(), &self.irq, &self.notification) else {
            dross_rt::thread::sleep(Duration::from_millis(2));
            return;
        };
        // The device's state was drained before this; an MSI from now on is delivered.
        let _ = sys::irq_ack(irq.as_handle().as_raw());
        let _ = events.wait(Deadline::from_now(Duration::from_nanos(timeout_ns)));
        if sys::notify_wait(notification.as_handle().as_raw(), sys::clock()).is_ok() {
            self.interrupts += 1;
        }
    }
}

/// powerd's suspend participant: on quiesce, PM_MAX with the link, rings and
/// MSI kept up (as brcmfmac's WOWL path) and no automatic joins or scans; on
/// resume, PM_FAST again. A failed quiesce restores PM_FAST and refuses.
/// False once powerd's end has closed.
fn participate<B: Bus>(controller: &mut Controller<AppleBackend<B>>, channel: Handle, suspended: &mut bool) -> bool {
    use powerd::participant::{Kind, Reply, Request, Status};
    let mut bytes = [0u8; 64];
    let mut handles = [Handle(0); 4];
    loop {
        let (n, nh) = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok(read) => read,
            Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => return true,
            Err(_) => return false,
        };
        for h in &handles[..nh] {
            let _ = sys::close(*h);
        }
        let Some(request) = Request::decode(&bytes[..n], nh, sys::clock()) else {
            println!("apple-pcie-link: Wi-Fi power request malformed or late ({n} bytes)");
            continue;
        };
        let backend = controller.backend_mut();
        let status = match request.kind {
            Kind::Quiesce => {
                let result = if backend.radio { backend.device.set_int(pcie::C_SET_PM, pcie::PM_MAX) } else { Ok(()) };
                match result {
                    Ok(()) => {
                        *suspended = true;
                        Status::Done
                    }
                    Err(e) => {
                        println!("apple-pcie-link: Wi-Fi quiesce failed {e:?}; refusing");
                        let _ = backend.device.set_power_save(true);
                        Status::Refused
                    }
                }
            }
            Kind::Resume => {
                if backend.radio {
                    if let Err(e) = backend.device.set_power_save(true) {
                        println!("apple-pcie-link: Wi-Fi resume power save {e:?}");
                    }
                }
                *suspended = false;
                Status::Done
            }
        };
        println!("apple-pcie-link: Wi-Fi power {:?} epoch {} -> {status:?}", request.kind, request.epoch);
        let _ = sys::channel_write(channel, &Reply { status, epoch: request.epoch }.encode(), &[]);
    }
}

/// Test packets only: the power-save measurement phases, each `period` long.
const PHASES: [&str; 7] = ["PM_OFF", "PM_FAST", "PM_MAX", "PM_OFF", "PM_FAST", "PM_MAX", "radio off"];

/// Run the service until the machine stops.
pub(super) fn run<B: Bus>(
    mut controller: Controller<AppleBackend<B>>,
    mut store: Store,
    mut server: Option<Server>,
    oeth: Option<OwnedHandle>,
    mut wake: Wake,
    mut power: Option<OwnedHandle>,
    schedule: Option<u64>,
) -> ! {
    let mut suspended = false;
    // Phases start 30 s after the first association, once the boot's checks are done.
    let (mut schedule_start, mut phase) = (None::<u64>, usize::MAX);
    use oscar_ethernet::{Link as OLink, Packet, decode, encode};
    let raw = oeth.as_ref().map(|c| c.as_handle().as_raw());
    let mut link_reported = false;
    let mut last_attempt = 0u64;
    let mut bytes = alloc::vec![0u8; oscar_ethernet::MAX_PACKET];
    let mut handles = [Handle(0); 4];
    let (mut rx, mut tx, mut report) = (0u64, 0u64, sys::clock());
    let mut store_seen = false;
    loop {
        let mut busy = false;
        if let Some(server) = server.as_mut() {
            let served = server.poll(&mut controller);
            busy |= served.requests > 0;
            if served.networks_changed {
                match store.save(&controller) {
                    Ok(()) => println!("apple-pcie-link: Wi-Fi saved networks written"),
                    Err(e) => println!("apple-pcie-link: Wi-Fi saved networks not written: {e}"),
                }
            }
        }
        if let Some(channel) = &power {
            if !participate(&mut controller, channel.as_handle().as_raw(), &mut suspended) {
                println!("apple-pcie-link: Wi-Fi power participant closed");
                power = None;
                suspended = false;
            }
        }
        if let Some(period) = schedule {
            let now = sys::clock();
            if schedule_start.is_none() && controller.backend().joined.is_some() {
                schedule_start = Some(now + 30_000_000_000);
            }
            if let Some(start) = schedule_start.filter(|&s| now >= s) {
                let next = ((now - start) / (period * 1_000_000_000)) as usize;
                if next != phase && next <= PHASES.len() {
                    phase = next;
                    let b = controller.backend_mut();
                    let result = match PHASES.get(phase).copied() {
                        Some("PM_OFF") => b.device.set_power_save(false),
                        Some("PM_FAST") => b.device.set_power_save(true),
                        Some("PM_MAX") => b.device.set_int(pcie::C_SET_PM, pcie::PM_MAX),
                        Some(_) => b.set_radio(false, now).map(|_| ()).map_err(|_| apple_wifi::Error::Unsupported),
                        None => b.set_radio(true, now).map(|_| ()).map_err(|_| apple_wifi::Error::Unsupported),
                    };
                    println!("apple-pcie-link: Wi-Fi power phase {phase} {} at {} ms: {result:?}",
                        PHASES.get(phase).copied().unwrap_or("radio on"), now / 1_000_000);
                }
            }
        }
        let backend = controller.backend_mut();
        if wake.bound() {
            backend.device.acknowledge_interrupt();
        }
        let _ = backend.device.poll();
        backend.follow_events();
        // Automatic joining and reconnection to the strongest saved network.
        let now = sys::clock();
        if backend.joined.is_none() && backend.radio && !backend.held && !suspended && now - last_attempt > RETRY_NS {
            last_attempt = now;
            if !store_seen {
                // Networks saved before the store was reachable.
                if let Ok(networks) = store.load() {
                    store_seen = true;
                    if controller.profiles().next().is_none() {
                        provision(&mut controller, &networks);
                    }
                }
            }
            let has_saved = controller.profiles().next().is_some();
            if has_saved && controller.backend_mut().rescan().is_ok() {
                let candidates: Vec<(i16, ProfileId)> = {
                    let b = controller.backend();
                    controller
                        .profiles()
                        .filter_map(|(id, p)| {
                            b.seen.iter().filter(|s| s.ssid == p.ssid().as_bytes()).map(|s| s.rssi).max().map(|r| (r, id))
                        })
                        .collect()
                };
                let mut candidates = candidates;
                candidates.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, id) in candidates {
                    // The controller lends the profile; join through its public path.
                    if controller
                        .handle(oscar_wifi_control::service::Authority::ManageProfilesAndRadio,
                                oscar_wifi_control::wire::Request::Join(id), sys::clock())
                        .is_ok()
                    {
                        break;
                    }
                }
            }
        }
        let backend = controller.backend_mut();
        // OETH: report link changes, then move frames both ways.
        if let Some(raw) = raw {
            let up = backend.joined.is_some();
            if up != link_reported {
                let link = encode(Packet::Link(OLink { up, mbps: 0 })).unwrap();
                if sys::channel_write(raw, &link, &[]).is_ok() {
                    link_reported = up;
                    println!("apple-pcie-link: Wi-Fi OETH link {}", if up { "up" } else { "down" });
                }
            }
            for frame in core::mem::take(&mut backend.device.rx_frames) {
                if up && sys::channel_write(raw, &encode(Packet::Frame(&frame)).unwrap(), &[]).is_ok() {
                    rx += 1;
                }
            }
            for _ in 0..32 {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        for h in &handles[..nh] {
                            let _ = sys::close(*h);
                        }
                        if let Ok(Packet::Frame(frame)) = decode(&bytes[..n]) {
                            busy = true;
                            if up && backend.device.send(frame).is_ok() {
                                tx += 1;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        } else {
            backend.device.rx_frames.clear();
        }
        if sys::clock() - report > 30_000_000_000 {
            report = sys::clock();
            backend.device.console();
            println!("apple-pcie-link: Wi-Fi {} rx={rx} tx={tx} tx_errors={} interrupts={}",
                if backend.joined.is_some() { "connected" } else { "disconnected" }, backend.device.tx_status_errors,
                wake.interrupts);
        }
        if !busy {
            wake.wait(ROUND_NS);
        }
    }
}
