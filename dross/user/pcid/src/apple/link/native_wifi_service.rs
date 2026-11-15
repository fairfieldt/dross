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
    /// None while the chip is powered off.
    pub device: Option<pcie::Device<B>>,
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
        Self { device: Some(device), radio: true, joined: None, held: false, seen, snapshot }
    }
    fn dev(&mut self) -> WResult<&mut pcie::Device<B>> {
        self.device.as_mut().ok_or(WError::BadState)
    }
    fn disassociate(&mut self) {
        if let Some(d) = self.device.as_mut() {
            let _ = d.ioctl(0, 52, &[], 0); // BRCMF_C_DISASSOC
        }
        self.joined = None;
    }
    fn rescan(&mut self) -> WResult<()> {
        let seen = pcie::escan(self.dev()?, 15_000_000_000).map_err(|_| WError::Unavailable)?;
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
        match pcie::join(self.dev()?, ssid.as_bytes(), security, ap.as_ref(), 20_000_000_000) {
            Ok(pcie::Joined::Authorized) => {
                println!("apple-pcie-link: Wi-Fi join authorized");
                // The join read these, including the previous association's disassociation;
                // left queued, follow_events took them for a loss of this one (run 27).
                if let Some(d) = self.device.as_mut() {
                    d.events.clear();
                }
                self.joined = Some(Joined { id, bssid, ssid, frequency, signal });
                Ok(())
            }
            other => {
                println!("apple-pcie-link: Wi-Fi join result {other:?}");
                self.disassociate();
                Err(WError::Unavailable)
            }
        }
    }
    /// Notice a lost association from firmware events: the last link event
    /// decides, so a loss followed by a link-up in the same batch is no loss.
    fn follow_events(&mut self) {
        let Some(device) = self.device.as_mut() else { return };
        let mut lost = None;
        for e in core::mem::take(&mut device.events) {
            if matches!(e.kind, 5 | 6 | 11 | 12) || (e.kind == 16 && e.flags & 1 == 0) {
                lost = Some(e);
            } else if e.kind == 16 && e.flags & 1 != 0 {
                lost = None;
            }
        }
        if let (Some(e), true) = (lost, self.joined.is_some()) {
            println!("apple-pcie-link: Wi-Fi link lost (event {} reason {})", e.kind, e.reason);
            self.joined = None;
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
            self.disassociate();
        }
        if !self.seen.iter().any(|s| s.ssid == profile.ssid().as_bytes()) {
            self.rescan()?;
        }
        self.connect(id, profile)?;
        self.status(now_ns)
    }
    fn disconnect(&mut self, now_ns: u64) -> WResult<Status> {
        self.disassociate();
        self.held = true;
        self.status(now_ns)
    }
    fn set_radio(&mut self, enabled: bool, now_ns: u64) -> WResult<Status> {
        if enabled != self.radio {
            if !enabled {
                self.disassociate();
            }
            // With the chip powered off, the service loop powers it on (or off) next.
            if let Some(d) = self.device.as_mut() {
                d.set_int(if enabled { pcie::C_UP } else { pcie::C_DOWN }, 1).map_err(|_| WError::Unavailable)?;
                if enabled {
                    let _ = d.set_power_save(true);
                }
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
    power: Option<powerd::client::Client>,
}
impl Store {
    /// Whether the machine runs on its adapter, from powerd's status (the same view as the store).
    /// None while powerd or the rule `power:power` is unavailable. A connection that fails (powerd restarted or
    /// crashed) is dropped and made again once, through the broker, before giving up for this check.
    pub fn on_ac(&mut self) -> Option<bool> {
        let deadline = Deadline::from_now(Duration::from_secs(1));
        if self.power.as_ref().is_none_or(|p| p.retired()) {
            self.power = powerd::client::Client::connect(self.broker.as_mut()?, deadline).ok();
        }
        let s = match self.power.as_mut()?.state(deadline) {
            Ok(s) => s,
            Err(_) => {
                self.power = powerd::client::Client::connect(self.broker.as_mut()?, deadline).ok();
                self.power.as_mut()?.state(deadline).ok()?
            }
        };
        let bit = powerd::battery::ADAPTER_ONLINE;
        (s.valid & bit != 0).then_some(s.flags & bit != 0)
    }
    /// `resumed`: a later run of the service on the same view, whose request IDs continue.
    pub fn new(view: Option<OwnedHandle>, resumed: bool) -> Self {
        Self { broker: view.map(if resumed { directory::Client::resumed } else { directory::Client::new }), power: None }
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
    pub fn new(resource: Option<&OwnedHandle>, oeth: Option<&OwnedHandle>, power: Option<&OwnedHandle>) -> Self {
        let mut wake = Self { events: None, notification: None, irq: None, interrupts: 0 };
        let Some(resource) = resource else { return wake };
        // The granted interrupt resource carries the MSI's AIC source (the kernel took it from msi-ranges).
        let msi = match info(resource.as_handle().as_raw()) {
            Ok(r) if r[0] == 8 && r[3] == 4 && r[2] == 1 && r[5] <= u32::MAX as u64 => r[5] as u32,
            r => {
                println!("apple-pcie-link: Wi-Fi interrupt grant not usable ({r:?}); polling");
                return wake;
            }
        };
        let bound = (|| -> sys::Result<()> {
            let mut events = dross_rt::events::Events::new(4)?;
            // SAFETY: a new notification this owner keeps.
            let notification = unsafe { OwnedHandle::from_raw(sys::notify_create()?) };
            let irq = sys::irq_bind(resource.as_handle().as_raw(), msi, notification.as_handle().as_raw(), 1, 0)?;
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
            Ok(()) => println!("apple-pcie-link: Wi-Fi interrupt bound (AIC {msi})"),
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

/// The chip's power, owned by apple-pcie-link: off stops the function's DMA
/// and drops the rail; on retrains the link, restores the functions and
/// starts the firmware again.
pub(super) trait Chip<B: Bus> {
    /// Init asked this run to stop (DRIVER-RESTART.md): power the chip off,
    /// hand the SoC side to the next run on `stop`, and exit.
    fn retire(&mut self, device: Option<pcie::Device<B>>, stop: Handle) -> !;
    /// Another function (Bluetooth) needs the chip powered.
    fn shared(&self) -> bool;
    fn power_off(&mut self, device: pcie::Device<B>) -> Result<(), alloc::string::String>;
    fn power_on(&mut self) -> Result<pcie::Device<B>, alloc::string::String>;
}

/// Power the chip off for a suspend; if that fails, power it back on and fall
/// back to PM_MAX with the link up. Ok means quiesced.
fn quiesce<B: Bus>(backend: &mut AppleBackend<B>, chip: &mut impl Chip<B>) -> Result<(), ()> {
    let Some(device) = backend.device.take() else { return Ok(()) };
    backend.joined = None;
    let started = sys::clock();
    match chip.power_off(device) {
        Ok(()) => {
            println!("apple-pcie-link: Wi-Fi quiesce: chip off in {} ms", (sys::clock() - started) / 1_000_000);
            return Ok(());
        }
        Err(e) => println!("apple-pcie-link: Wi-Fi quiesce: power off failed: {e}"),
    }
    match chip.power_on() {
        Ok(device) => backend.device = Some(device),
        Err(e) => {
            println!("apple-pcie-link: Wi-Fi quiesce: restore failed: {e}");
            return Err(());
        }
    }
    let d = backend.device.as_mut().unwrap();
    d.set_int(pcie::C_SET_PM, pcie::PM_MAX).map_err(|e| {
        println!("apple-pcie-link: Wi-Fi quiesce: PM_MAX {e:?}");
        let _ = d.set_power_save(true);
    })
}

/// powerd's suspend participant: on quiesce the chip is powered off (or, if
/// that fails, kept up in PM_MAX) and automatic joins stop; on resume the
/// reply goes at once and the service loop powers the chip on and rejoins.
/// False once powerd's end has closed.
fn participate<B: Bus>(
    controller: &mut Controller<AppleBackend<B>>,
    chip: &mut impl Chip<B>,
    channel: Handle,
    suspended: &mut bool,
) -> bool {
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
            Kind::Quiesce => match quiesce(backend, chip) {
                Ok(()) => {
                    *suspended = true;
                    Status::Done
                }
                Err(()) => Status::Refused,
            },
            Kind::Resume => {
                // A PM_MAX fallback returns to PM_FAST; a powered-off chip comes back in the loop.
                if let Some(d) = backend.device.as_mut() {
                    let _ = d.set_power_save(true);
                }
                *suspended = false;
                Status::Done
            }
            // Only the display dims.
            Kind::Dim => Status::Done,
        };
        println!("apple-pcie-link: Wi-Fi power {:?} epoch {} -> {status:?}", request.kind, request.epoch);
        let _ = sys::channel_write(channel, &Reply { status, epoch: request.epoch }.encode(), &[]);
    }
}

/// Run the service until the machine stops.
pub(super) fn run<B: Bus>(
    mut controller: Controller<AppleBackend<B>>,
    mut store: Store,
    mut server: Option<Server>,
    oeth: Option<OwnedHandle>,
    mut wake: Wake,
    mut power: Option<OwnedHandle>,
    mut chip: impl Chip<B>,
    stop: Option<OwnedHandle>,
) -> ! {
    let mut suspended = false;
    // Set when powering on failed; cleared by the next radio off.
    let mut power_failed = false;
    use oscar_ethernet::{Link as OLink, Packet, decode, encode};
    let raw = oeth.as_ref().map(|c| c.as_handle().as_raw());
    let mut link_reported = false;
    let mut last_attempt = 0u64;
    let mut bytes = alloc::vec![0u8; oscar_ethernet::MAX_PACKET];
    let mut handles = [Handle(0); 4];
    let (mut rx, mut tx, mut report) = (0u64, 0u64, sys::clock());
    // Frames lost between the radio and netd: RX when the OETH channel is full, TX when the firmware refuses one.
    let (mut rx_dropped, mut tx_dropped, mut tx_peak) = (0u64, 0u64, 0usize);
    // Power save follows the adapter: off on AC, where the ~100 ms first-packet wait after an idle
    // spell costs latency for nothing; on (PM_FAST) on battery or when the state is unknown.
    let (mut power_checked, mut power_save) = (0u64, None::<bool>);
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
        // Init's stop request: quiesce and hand over (four bytes, as dross_rt::service reads it).
        if let Some(stop) = &stop {
            if matches!(sys::channel_read(stop.as_handle().as_raw(), &mut [0u8; 8], &mut [], 0), Ok((4, 0))) {
                println!("apple-pcie-link: Wi-Fi stop requested");
                // netd marks link 2 down while no run serves it; the next run says Info and Link again.
                if let Some(raw) = raw {
                    let _ = sys::channel_write(raw, &encode(Packet::Link(OLink { up: false, mbps: 0 })).unwrap(), &[]);
                }
                let backend = controller.backend_mut();
                let device = backend.device.take();
                backend.joined = None;
                chip.retire(device, stop.as_handle().as_raw());
            }
        }
        if let Some(channel) = &power {
            if !participate(&mut controller, &mut chip, channel.as_handle().as_raw(), &mut suspended) {
                println!("apple-pcie-link: Wi-Fi power participant closed");
                power = None;
                suspended = false;
            }
        }
        // The chip is powered while the radio is wanted and the machine is awake.
        let backend = controller.backend_mut();
        let wanted = backend.radio && !suspended;
        if !wanted && backend.device.is_some() && !suspended && !chip.shared() {
            let device = backend.device.take().unwrap();
            backend.joined = None;
            let started = sys::clock();
            match chip.power_off(device) {
                Ok(()) => println!("apple-pcie-link: Wi-Fi chip off in {} ms", (sys::clock() - started) / 1_000_000),
                Err(e) => println!("apple-pcie-link: Wi-Fi chip off failed: {e}"),
            }
            power_failed = false;
        } else if !backend.radio {
            power_failed = false;
        } else if wanted && backend.device.is_none() && !power_failed {
            let started = sys::clock();
            match chip.power_on() {
                Ok(device) => {
                    println!("apple-pcie-link: Wi-Fi chip on, firmware up in {} ms", (sys::clock() - started) / 1_000_000);
                    backend.device = Some(device);
                    last_attempt = 0;
                }
                Err(e) => {
                    println!("apple-pcie-link: Wi-Fi chip on failed: {e}");
                    power_failed = true;
                }
            }
        }
        let backend = controller.backend_mut();
        if let Some(device) = backend.device.as_mut() {
            if wake.bound() {
                device.acknowledge_interrupt();
            }
            let _ = device.poll();
        }
        backend.follow_events();
        // Automatic joining and reconnection to the strongest saved network.
        let now = sys::clock();
        if backend.joined.is_none() && backend.device.is_some() && backend.radio && !backend.held && !suspended
            && now - last_attempt > RETRY_NS
        {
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
            let frames = backend.device.as_mut().map(|d| core::mem::take(&mut d.rx_frames)).unwrap_or_default();
            for frame in frames {
                if up {
                    if sys::channel_write(raw, &encode(Packet::Frame(&frame)).unwrap(), &[]).is_ok() {
                        rx += 1;
                    } else {
                        rx_dropped += 1;
                    }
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
                            if up {
                                match backend.device.as_mut().map(|d| (d.send(frame).is_ok(), d.tx_in_flight())) {
                                    Some((true, in_flight)) => {
                                        tx += 1;
                                        tx_peak = tx_peak.max(in_flight);
                                    }
                                    _ => tx_dropped += 1,
                                }
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        } else {
            if let Some(d) = backend.device.as_mut() {
                d.rx_frames.clear();
            }
        }
        if sys::clock() - power_checked > 10_000_000_000 {
            power_checked = sys::clock();
            // No answer keeps the setting: a powerd restart is not a switch to battery (#2025, run 270). Before
            // any answer, power save is on, as on battery.
            let wanted = store.on_ac().map_or(power_save.unwrap_or(true), |ac| !ac);
            let backend = controller.backend_mut();
            // Firmware start sets PM_FAST; apply the policy after every start and on every change.
            if let Some(d) = backend.device.as_mut().filter(|_| backend.radio && !suspended) {
                if power_save != Some(wanted) || d.power_mode().ok() != Some(if wanted { pcie::PM_FAST } else { pcie::PM_OFF }) {
                    match d.set_power_save(wanted) {
                        Ok(()) => println!("apple-pcie-link: Wi-Fi power save {}", if wanted { "on (battery)" } else { "off (adapter)" }),
                        Err(e) => println!("apple-pcie-link: Wi-Fi power save {e:?}"),
                    }
                    power_save = Some(wanted);
                }
            }
        }
        let backend = controller.backend_mut();
        if sys::clock() - report > 30_000_000_000 {
            report = sys::clock();
            let state = if backend.device.is_none() { "off" } else if backend.joined.is_some() { "connected" } else { "disconnected" };
            let device = backend.device.as_mut().map(|d| {
                d.console();
                let seen = (d.tx_status_errors, d.rx_batch_max, d.rx_host_dropped);
                d.rx_batch_max = 0;
                seen
            });
            let (errors, rx_batch_max, rx_host_dropped) = match device {
                Some((e, b, h)) => (Some(e), b, h),
                None => (None, 0, 0),
            };
            println!("apple-pcie-link: Wi-Fi {state} rx={rx} tx={tx} rx_dropped={rx_dropped} tx_dropped={tx_dropped} tx_in_flight_peak={tx_peak} tx_errors={errors:?} rx_batch_max={rx_batch_max}/{} rx_host_dropped={rx_host_dropped} interrupts={}", apple_wifi::pcie::RX_BUFFERS, wake.interrupts);
            tx_peak = 0;
        }
        if !busy {
            wake.wait(ROUND_NS);
        }
    }
}
