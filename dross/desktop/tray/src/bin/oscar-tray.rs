//! oscar-tray: the taskbar's status icons. Init runs it as a service (`service oscar-tray ...` in init.conf,
//! user/init/src/service.rs), so a new build shipped to a running machine replaces it: it leaves when asked on
//! `service/stop`, keeping nothing that isn't already on the disk, and init starts the new one on the same channels.
//! Bootstrap: `tray`, its channel to the window server, which stays open across its runs (`CLER`, `ICON`, `ZONE`,
//! `CONN` and `PRES` in `windowd.rs`); `services`, a view of the service broker holding any of
//! `wifi/control`, `power`, `net/connect`, `files`, `microphone/state` and `camera/status`; optionally `wifi`, a view holding `wifi/control` alone, asked first, and `volume`, the audio service's control
//! endpoint;
//! fonts as `file/NAME`; value `locale`.
//!
//! A press on the clock opens the time zone list. What's set there goes to the window server at once (`ZONE`) and
//! into the user's files (`settings.rs`), from where it's read at the next start; where the files can't be written,
//! it lasts until then.
//!
//! An icon is drawn only while its service answers, so a machine shows what it has: no Wi-Fi service, no Wi-Fi icon.
//! Services are asked again every few seconds, which is also how one that starts late, or comes back, gets its icon.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{
        directory::{self, ENDPOINT_RIGHTS},
        filesystem::{Directory, FileError, open_flags},
        network::Network,
        schema::{PROTOCOL_CAMERA, PROTOCOL_FILES, PROTOCOL_MICROPHONE, PROTOCOL_NETWORK, PROTOCOL_POWER, PROTOCOL_WIFI_CONTROL},
    },
    sys,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::{map_font, packed_fonts};
use oscar_tray::{
    icons, m,
    microphone,
    model::{self, BATTERY_ICON, Battery, CAMERA_ICON, MICROPHONE_ICON, VOLUME_ICON, WIFI_ICON, WIRED_ICON, Wired},
    panel::{
        BATTERY_SIZE, BatteryPanel, NETWORK_SIZE, NetworkPanel, Outcome, VOLUME_SIZE, VolumePanel, WIFI_SIZE, Wifi, WifiPanel, ZONE_SIZE,
        ZonePanel,
    },
    volume::{self, Volume},
    settings::{self, Settings},
};
use oscar_desktop::{server::CLOCK_PRESS, timezone};
use oscar_ui::{BackendError, Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_wifi_control::{Status, client, wire::{Reply, Request}};

/// The window server's messages wake the loop through this bit, which no window uses.
const TRAY_BIT: u64 = 63;
/// And the audio service's answers through this one.
const VOLUME_BIT: u64 = 62;
/// And the microphone monitor's through this one.
const MICROPHONE_BIT: u64 = 61;
/// And init's stop request through this one.
const STOP_BIT: u64 = 60;
/// How often the services are asked, with no panel open and with one.
const IDLE_POLL_MS: u64 = 3000;
const OPEN_POLL_MS: u64 = 1000;
/// How often a service that isn't there is looked for.
const CONNECT_MS: u64 = 5000;

fn soon(ms: u64) -> Deadline {
    Deadline::from_now(Duration::from_millis(ms))
}

struct WifiService {
    client: client::Client,
    operations: u32,
    failed: bool,
}
impl Wifi for WifiService {
    fn call(&mut self, request: Request) -> oscar_wifi_control::Result<Reply> {
        // Starting a scan takes a real radio three or four seconds; everything else answers at once.
        let until = soon(if matches!(request, Request::Scan(_) | Request::Join(_)) { 15_000 } else { 5000 });
        let reply = match request {
            Request::Describe => self.client.describe(until).map(Reply::Describe),
            Request::Status => self.client.status(until).map(Reply::Status),
            Request::Scan(scan) => self.client.scan(scan, until).map(Reply::Scan),
            Request::Join(id) => self.client.join(id, until).map(Reply::Status),
            Request::Disconnect => self.client.disconnect(until).map(Reply::Status),
            Request::SetRadio(on) => self.client.set_radio(on, until).map(Reply::Status),
            Request::SaveNetwork(network) => self.client.save(network, until).map(Reply::Saved),
            Request::ListNetworks => self.client.list(until).map(Reply::Networks),
            Request::ForgetNetwork(id) => self.client.forget(id, until).map(|()| Reply::Forgotten),
        };
        // The client lets go of its connection after an exchange it can't trust. An error the service itself
        // answers with, as for a scan the radio refused, is no reason to drop it.
        if self.client.retired() && !self.failed {
            println!("tray: wifi connection lost on {:?}", reply.as_ref().err());
            self.failed = true;
        }
        reply
    }
}

/// The connections, each present only while its service is.
struct Services {
    directory: Option<directory::Client>,
    /// A view for Wi-Fi control alone, on a machine whose session gives one.
    wifi_directory: Option<directory::Client>,
    wifi: Option<WifiService>,
    power: Option<powerd::client::Client>,
    network: Option<Network>,
    /// The camera's status-only connection, and when to ask it next: about once a second.
    camera: Option<oscar_camera::client::Camera>,
    next_camera: u64,
    /// The capture service's monitor endpoint: whether a microphone is in use.
    microphone: Option<OwnedHandle>,
    microphone_monitor: microphone::Monitor,
    notify: Handle,
    /// The audio service's control endpoint, until it closes: it does when the speakers can't be used.
    volume: Option<Handle>,
    volume_client: volume::Client,
    /// The user's files, for the desktop's settings.
    files: Option<Directory>,
    /// The files have just been reached, so the settings are to be read.
    files_new: bool,
    next_connect: u64,
    power_health: oscar_tray::health::Health<Battery>,
    network_health: oscar_tray::health::Health<Wired>,
    next_volume: u64,
}
impl Services {
    /// Whether the camera streams, asked about once a second. None until it next needs asking.
    fn camera(&mut self) -> Option<bool> {
        let now = sys::clock();
        let camera = self.camera.as_mut()?;
        if now < self.next_camera {
            return None;
        }
        self.next_camera = sys::after_ms(1000);
        let streaming = camera.status(soon(1500)).map(|status| status.streaming);
        if camera.retired() {
            // Looked for again with the other services; no indicator meanwhile.
            self.camera = None;
            return Some(false);
        }
        Some(streaming.unwrap_or(false))
    }
    /// Takes the microphone monitor's answers and keeps one request with it. Whether a microphone is in use.
    fn microphone(&mut self) -> bool {
        let Some(channel) = self.microphone.as_ref().map(|channel| channel.as_handle().as_raw()) else { return false };
        let mut bytes = [0u8; 64];
        loop {
            match sys::channel_read(channel, &mut bytes, &mut [], 0) {
                Ok((n, 0)) => {
                    self.microphone_monitor.answer(&bytes[..n]);
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    // Looked for again with the other services; no indicator meanwhile.
                    self.microphone = None;
                    self.microphone_monitor = microphone::Monitor::default();
                    return false;
                }
            }
        }
        let now = sys::clock();
        if self.microphone_monitor.idle(now) {
            let request = self.microphone_monitor.request(now);
            let _ = sys::channel_write(channel, &request, &[]);
        }
        self.microphone_monitor.in_use()
    }
    /// Takes the audio service's answers, and asks again if nothing is awaited: for the volume, or to set it.
    fn volume(&mut self, set: Option<Volume>) -> Option<Volume> {
        let channel = self.volume?;
        let mut bytes = [0u8; 64];
        loop {
            match sys::channel_read(channel, &mut bytes, &mut [], 0) {
                Ok((n, 0)) => {
                    self.volume_client.answer(&bytes[..n]);
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    // The service has let go: no speakers to set a volume for.
                    println!("tray: volume service closed");
                    let _ = sys::close(channel);
                    self.volume = None;
                    self.volume_client = volume::Client::default();
                    return None;
                }
            }
        }
        let now = sys::clock();
        if set.is_some() || self.volume_client.idle(now) && now >= self.next_volume {
            let request = self.volume_client.request(set, now);
            let _ = sys::channel_write(channel, &request, &[]);
            self.next_volume = sys::after_ms(1000);
        }
        self.volume_client.volume()
    }
    /// The desktop's settings as the user's files have them. None while there are no files to ask.
    fn settings(&mut self) -> Option<Settings> {
        let files = self.files.as_mut()?;
        match files.open(settings::PATH, open_flags::READ, soon(4000)).and_then(|mut file| file.read_to_end(settings::MAX_BYTES, soon(4000))) {
            Ok(bytes) => Some(Settings::parse(core::str::from_utf8(&bytes).unwrap_or(""))),
            Err(FileError::NotFound) => Some(Settings::default()),
            Err(_) => None,
        }
    }
    /// Writes the settings. False where they can't be kept, as on a disk that's read-only.
    fn save(&mut self, settings: &Settings) -> bool {
        let Some(files) = self.files.as_mut() else { return false };
        match files.create_directory(settings::DIRECTORY, soon(4000)) {
            Ok(()) | Err(FileError::Exists) => {}
            Err(_) => return false,
        }
        files
            .open(settings::PATH, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, soon(4000))
            .and_then(|mut file| {
                file.write_all(0, settings.text().as_bytes(), soon(4000))?;
                file.sync(soon(8000))
            })
            .is_ok()
    }
    fn connect(&mut self) {
        let now = sys::clock();
        if now < self.next_connect {
            return;
        }
        self.next_connect = sys::after_ms(CONNECT_MS);
        let wifi_view = match self.wifi_directory.as_mut().filter(|d| !d.is_retired()) {
            Some(view) => Some(view),
            None => self.directory.as_mut().filter(|d| !d.is_retired()),
        };
        if self.wifi.is_none()
            && let Some(view) = wifi_view
            && let Ok(connection) = view.connect(client::SERVICE, PROTOCOL_WIFI_CONTROL, ENDPOINT_RIGHTS, soon(4000))
        {
            let mut client = client::Client::new(connection.endpoint);
            if let Ok(description) = client.describe(soon(3000)) {
                println!("tray: wifi");
                self.wifi = Some(WifiService { client, operations: description.operations, failed: false });
            }
        }
        let Some(directory) = self.directory.as_mut().filter(|d| !d.is_retired()) else { return };
        if self.files.is_none()
            && let Ok(connection) = directory.connect("files", PROTOCOL_FILES, ENDPOINT_RIGHTS, soon(4000))
            && let Ok(files) = Directory::new(connection.endpoint)
        {
            self.files = Some(files);
            self.files_new = true;
        }
        if self.camera.is_none()
            && let Ok(connection) = directory.connect(oscar_camera::STATUS_SERVICE, PROTOCOL_CAMERA, ENDPOINT_RIGHTS, soon(4000))
        {
            println!("tray: camera");
            self.camera = Some(oscar_camera::client::Camera::new(connection.endpoint));
        }
        if self.microphone.is_none()
            && let Ok(connection) = directory.connect("microphone/state", PROTOCOL_MICROPHONE, ENDPOINT_RIGHTS, soon(4000))
            && sys::channel_bind(connection.endpoint.as_handle().as_raw(), self.notify, 1 << MICROPHONE_BIT).is_ok()
        {
            println!("tray: microphone");
            self.microphone = Some(connection.endpoint);
        }
        // The broker may wait up to two seconds for a provider that's restarting, so its answer gets longer than that:
        // a broker request that runs out of time ends the view for good. (powerd's own connect is bound to the two
        // seconds powerd allows a request.)
        if self.power.is_none()
            && !directory.is_retired()
            && let Ok(connection) = directory.connect(powerd::provider::NAME, PROTOCOL_POWER, ENDPOINT_RIGHTS, soon(4000))
            && let Ok(client) = powerd::client::Client::from_endpoint(connection.endpoint)
        {
            println!("tray: power");
            self.power = Some(client);
            self.power_health.reconnected();
        }
        if self.network.is_none()
            && !directory.is_retired()
            && let Ok(connection) = directory.connect("net/connect", PROTOCOL_NETWORK, ENDPOINT_RIGHTS, soon(4000))
            && let Ok(network) = Network::new(connection.endpoint)
        {
            println!("tray: network");
            self.network = Some(network);
            self.network_health.reconnected();
        }
    }
    fn wifi_status(&mut self) -> Option<Status> {
        let wifi = self.wifi.as_mut()?;
        let status = match wifi.call(Request::Status) {
            Ok(Reply::Status(status)) => Some(status),
            _ => None,
        };
        if wifi.failed {
            self.wifi = None;
            return None;
        }
        status
    }
    /// The battery, holding the last reading for a while when powerd stops answering, as when it restarts. A
    /// connection that answers only errors for that long is replaced by a new one.
    fn battery(&mut self) -> Option<Battery> {
        let now = sys::clock();
        let Some(power) = self.power.as_mut() else { return self.power_health.lost(now) };
        let state = power.state(soon(1500));
        let reading = state.as_ref().ok().and_then(|snapshot| model::battery(snapshot, now));
        if let Some(battery) = reading {
            return self.power_health.good(battery, now);
        }
        let (shown, first) = self.power_health.failed(now);
        if first {
            println!("tray: power answered {:?}", state.err());
        }
        if power.retired() || self.power_health.give_up(now) {
            println!("tray: power connection {}, looking again", if power.retired() { "lost" } else { "only failing" });
            self.power = None;
            self.next_connect = 0;
        }
        shown
    }
    /// The wired link, by the same rules as the battery.
    fn wired(&mut self) -> Option<Wired> {
        let now = sys::clock();
        let Some(network) = self.network.as_mut() else { return self.network_health.lost(now) };
        let links = network.links(soon(2000));
        if let Ok(links) = &links {
            // No wired link is an answer, not a failure.
            return match model::wired(links) {
                Some(wired) => self.network_health.good(wired, now),
                None => {
                    self.network_health = Default::default();
                    None
                }
            };
        }
        let (shown, first) = self.network_health.failed(now);
        if first {
            println!("tray: network answered {:?}", links.err());
        }
        if network.is_retired() || self.network_health.give_up(now) {
            println!("tray: network connection {}, looking again", if network.is_retired() { "lost" } else { "only failing" });
            self.network = None;
            self.next_connect = 0;
        }
        shown
    }
}

/// What the taskbar shows now, so that only a change is sent.
#[derive(Default)]
struct Shown {
    icons: Vec<(u32, icons::Pixels)>,
}
impl Shown {
    fn set(&mut self, tray: Handle, id: u32, pixels: Option<icons::Pixels>) {
        let at = self.icons.iter().position(|(other, _)| *other == id);
        if at.map(|at| self.icons[at].1) == pixels {
            return;
        }
        let mut message = Vec::with_capacity(8 + 1024);
        message.extend_from_slice(b"ICON");
        message.extend_from_slice(&id.to_le_bytes());
        if let Some(pixels) = &pixels {
            message.extend(pixels.iter().flat_map(|pixel| pixel.to_le_bytes()));
        }
        // What didn't go out is sent again at the next poll, as it still differs from what's recorded.
        if sys::channel_write(tray, &message, &[]).is_err() {
            return;
        }
        match (at, pixels) {
            (Some(at), Some(pixels)) => self.icons[at].1 = pixels,
            (Some(at), None) => {
                self.icons.remove(at);
            }
            (None, Some(pixels)) => self.icons.push((id, pixels)),
            (None, None) => {}
        }
    }
}

enum Panel {
    Wifi(WifiPanel),
    Battery(BatteryPanel),
    Network(NetworkPanel),
    Zone(ZonePanel),
    Volume(VolumePanel),
}
struct Open {
    icon: u32,
    ui: Ui<WindowBackend>,
    panel: Panel,
}

struct Tray {
    tray: Handle,
    notify: Handle,
    fonts: Vec<&'static [u8]>,
    tags: Vec<String>,
    services: Services,
    shown: Shown,
    open: Option<Open>,
    wifi: Option<Status>,
    battery: Option<Battery>,
    wired: Option<Wired>,
    volume: Option<Volume>,
    microphone: bool,
    camera: bool,
    said: (Option<model::WifiGlyph>, Option<Battery>, Option<Wired>),
    settings: Settings,
    service: dross_rt::service::Service,
}
impl Tray {
    /// Tells the window server the clock's zone.
    fn send_zone(&self, name: &str) {
        let mut message = Vec::from(*b"ZONE");
        message.extend_from_slice(name.as_bytes());
        let _ = sys::channel_write(self.tray, &message, &[]);
    }
    /// Sets the clock's zone now and for later sessions.
    fn set_zone(&mut self, name: String) {
        self.send_zone(&name);
        self.settings.timezone = Some(name);
        let settings = self.settings.clone();
        let kept = self.services.save(&settings);
        println!("tray: time zone {}{}", settings.timezone.as_deref().unwrap_or(""), if kept { "" } else { ", until restart" });
    }

    fn window(&self, (width, height): (u32, u32), title: oscar_intl::Msg) -> Result<Ui<WindowBackend>, BackendError> {
        let (ours, theirs) = sys::channel_create().map_err(|_| BackendError::Disconnected)?;
        if sys::channel_write(self.tray, b"CONN", &[theirs]).is_err() {
            let _ = sys::close(ours);
            let _ = sys::close(theirs);
            return Err(BackendError::Disconnected);
        }
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let title = intl.format(&title);
        let backend = WindowBackend::open_shared(ours, width, height, &title, self.notify).map_err(|_| BackendError::Disconnected)?;
        let mut text = TextSystem::new(1 << 20);
        for font in &self.fonts {
            text.register(font);
        }
        Ui::open(backend, UiOptions { width, height, scale: 1, text, intl })
    }

    /// A press on an icon opens its panel, closes it if it's the one open, and otherwise changes panels.
    fn pressed(&mut self, icon: u32) {
        println!("tray: press {icon}");
        let was = self.open.take().map(|open| open.icon);
        if was == Some(icon) {
            return;
        }
        let opened = match icon {
            WIFI_ICON => self.services.wifi.as_ref().map(|wifi| wifi.operations).and_then(|operations| {
                let mut ui = self.window(WIFI_SIZE, oscar_panels::m::wifi_title()).ok()?;
                let root = ui.root();

                let panel = WifiPanel::build(&mut ui, root, operations);
                Some(Open { icon, ui, panel: Panel::Wifi(panel) })
            }),
            BATTERY_ICON => self.battery.and_then(|_| {
                let mut ui = self.window(BATTERY_SIZE, m::battery_title()).ok()?;
                let panel = BatteryPanel::build(&mut ui);
                Some(Open { icon, ui, panel: Panel::Battery(panel) })
            }),
            CLOCK_PRESS => {
                let current = self.settings.timezone.clone().unwrap_or_else(|| String::from(timezone::DEFAULT));
                self.window(ZONE_SIZE, oscar_panels::m::zone_title()).ok().map(|mut ui| {
                    let root = ui.root();

                    let panel = ZonePanel::build(&mut ui, root, &current);
                    Open { icon, ui, panel: Panel::Zone(panel) }
                })
            }
            VOLUME_ICON => self.volume.and_then(|volume| {
                let mut ui = self.window(VOLUME_SIZE, oscar_panels::m::volume_title()).ok()?;
                let root = ui.root();

                let panel = VolumePanel::build(&mut ui, root, volume);
                Some(Open { icon, ui, panel: Panel::Volume(panel) })
            }),
            WIRED_ICON => self.wired.and_then(|_| {
                let mut ui = self.window(NETWORK_SIZE, m::network_title()).ok()?;
                let panel = NetworkPanel::build(&mut ui);
                Some(Open { icon, ui, panel: Panel::Network(panel) })
            }),
            _ => None,
        };
        self.open = opened;
        self.poll();
    }

    /// Asks every service where things stand, and brings the icons and the open panel up to date.
    fn poll(&mut self) {
        self.services.connect();
        // The settings are read once the files can be: a zone saved in an earlier session takes over from the default.
        if core::mem::take(&mut self.services.files_new) {
            match self.services.settings() {
                Some(settings) => {
                    if let Some(name) = &settings.timezone {
                        self.send_zone(name);
                        println!("tray: time zone {name}");
                    }
                    self.settings = settings;
                }
                None => self.services.files = None,
            }
        }
        let now = sys::clock();
        // The Wi-Fi panel asks for the status itself, along with everything else it shows.
        self.wifi = match (&mut self.open, &mut self.services.wifi) {
            (Some(Open { ui, panel: Panel::Wifi(panel), .. }), Some(wifi)) => {
                panel.refresh(ui, wifi, now);
                let status = panel.status().copied();
                if wifi.failed {
                    self.services.wifi = None;
                }
                status
            }
            _ => self.services.wifi_status(),
        };
        self.battery = self.services.battery();
        self.wired = self.services.wired();
        // The log says what the icons say, as each changes.
        let glyph = self.wifi.as_ref().map(model::wifi_glyph);
        let said = (glyph, self.battery, self.wired);
        if said != self.said {
            if glyph != self.said.0 {
                println!("tray: wifi {glyph:?}");
            }
            if self.battery != self.said.1 {
                println!("tray: battery {:?}", self.battery);
            }
            if self.wired != self.said.2 {
                println!("tray: wired {:?}", self.wired);
            }
            self.said = said;
        }
        self.shown.set(self.tray, WIFI_ICON, self.wifi.as_ref().map(|status| icons::wifi(model::wifi_glyph(status))));
        self.shown.set(self.tray, BATTERY_ICON, self.battery.map(icons::battery));
        self.shown.set(self.tray, WIRED_ICON, self.wired.map(icons::wired));
        self.show_volume(None);
        // A panel whose icon went away has nothing left to show.
        let gone = match &mut self.open {
            Some(Open { panel: Panel::Wifi(_), .. }) => self.services.wifi.is_none(),
            Some(Open { ui, panel: Panel::Battery(panel), .. }) => match self.battery {
                Some(battery) => {
                    panel.show(ui, battery);
                    false
                }
                None => true,
            },
            Some(Open { ui, panel: Panel::Network(panel), .. }) => match self.wired {
                Some(wired) => {
                    panel.show(ui, wired);
                    false
                }
                None => true,
            },
            Some(Open { panel: Panel::Volume(_), .. }) => self.volume.is_none(),
            Some(Open { panel: Panel::Zone(_), .. }) | None => false,
        };
        if gone {
            println!("tray: panel closed, its service is gone");
            self.open = None;
        }
    }

    /// Asks the camera when it's time, and shows or hides its indicator.
    fn show_camera(&mut self) {
        let Some(in_use) = self.services.camera() else { return };
        if in_use != self.camera {
            println!("tray: camera {}", if in_use { "in use" } else { "not in use" });
            self.camera = in_use;
        }
        self.shown.set(self.tray, CAMERA_ICON, in_use.then(icons::camera));
    }

    /// Takes the microphone monitor's answers and shows or hides the indicator.
    fn show_microphone(&mut self) {
        let in_use = self.services.microphone();
        if in_use != self.microphone {
            println!("tray: microphone {}", if in_use { "in use" } else { "not in use" });
            self.microphone = in_use;
        }
        self.shown.set(self.tray, MICROPHONE_ICON, in_use.then(icons::microphone));
    }

    /// Takes the audio service's answers, sets the volume if asked, and brings its icon and panel up to date.
    fn show_volume(&mut self, set: Option<Volume>) {
        let volume = self.services.volume(set);
        if volume != self.volume {
            println!("tray: volume {volume:?}");
            self.volume = volume;
        }
        self.shown.set(self.tray, VOLUME_ICON, volume.map(icons::volume));
        if let (Some(Open { ui, panel: Panel::Volume(panel), .. }), Some(volume)) = (&mut self.open, volume) {
            panel.show(ui, volume);
        }
    }

    /// Reads what the window server says: presses. False once it has gone.
    fn presses(&mut self) -> bool {
        let mut bytes = [0u8; 16];
        loop {
            match sys::channel_read(self.tray, &mut bytes, &mut [], 0) {
                Ok((8, 0)) if &bytes[..4] == b"PRES" => self.pressed(u32::from_le_bytes(bytes[4..8].try_into().unwrap())),
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => return true,
                Err(_) => return false,
            }
        }
    }

    fn run(&mut self) {
        let mut next_poll = 0;
        loop {
            if self.service.stop_requested() {
                println!("tray: stopping, as asked");
                return;
            }
            if sys::clock() >= next_poll {
                self.poll();
                next_poll = sys::after_ms(if self.open.is_some() { OPEN_POLL_MS } else { IDLE_POLL_MS });
            }
            let mut close = false;
            // The camera is asked about once a second, whatever else the loop waits for.
            let wake = if self.services.camera.is_some() { next_poll.min(self.services.next_camera) } else { next_poll };
            match &mut self.open {
                Some(open) => match open.ui.wait(wake) {
                    Ok(Event::Timeout | Event::Ready(_)) => {}
                    Ok(event) => {
                        let event_name = match event {
                            Event::CloseRequested => 0,
                            Event::WindowFocus(false) => 1,
                            _ => 2,
                        };
                        let outcome = match (&mut open.panel, &mut self.services.wifi) {
                            (Panel::Wifi(panel), Some(wifi)) => panel.handle(&mut open.ui, wifi, event, sys::clock()),
                            (Panel::Wifi(_), None) => Outcome::Close,
                            (Panel::Battery(panel), _) => panel.handle(event),
                            (Panel::Network(panel), _) => panel.handle(event),
                            (Panel::Zone(panel), _) => panel.handle(&mut open.ui, event),
                            (Panel::Volume(panel), _) => panel.handle(&mut open.ui, event),
                        };
                        close = outcome == Outcome::Close;
                        if close {
                            println!("tray: panel closed on {}", match event_name {
                                0 => "its close box",
                                1 => "another window taking the keyboard",
                                _ => "its own action",
                            });
                        }
                        if matches!(&open.panel, Panel::Wifi(panel) if panel.wants_refresh()) {
                            next_poll = 0;
                        }
                    }
                    Err(error) => {
                        println!("tray: panel closed, its window failed: {error:?}");
                        close = true;
                    }
                },
                None => match sys::notify_wait(self.notify, wake) {
                    Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
                    Err(_) => return,
                },
            }
            if close {
                if let Some(Open { panel: Panel::Zone(panel), .. }) = &mut self.open
                    && let Some(name) = panel.take_chosen()
                {
                    self.set_zone(name);
                }
                self.open = None;
                // What the panel changed shows in the icon at once.
                next_poll = 0;
            }
            // What the slider was moved to goes out at once; the service's answers come in as they arrive.
            let wanted = match &mut self.open {
                Some(Open { panel: Panel::Volume(panel), .. }) => panel.take_wanted(),
                _ => None,
            };
            if self.services.volume.is_some() {
                self.show_volume(wanted);
            }
            if self.services.microphone.is_some() {
                self.show_microphone();
            }
            if self.services.camera.is_some() || self.camera {
                self.show_camera();
            }
            if !self.presses() {
                return;
            }
        }
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let Some(tray) = b.handle("tray") else {
        println!("tray: no window server channel");
        return 1;
    };
    let notify = sys::notify_create().expect("notification");
    sys::channel_bind(tray, notify, 1 << TRAY_BIT).expect("bind window server");
    // The image's fonts as one pack in its root, or one by one as `file/NAME`.
    let mut fonts: Vec<&'static [u8]> = packed_fonts(&b).into_iter().map(|(_, font)| font).collect();
    fonts.extend(b.handles.iter().filter(|(name, _)| name.starts_with("file/")).filter_map(|(_, handle)| map_font(*handle).ok()));
    let mut tray = Tray {
        tray,
        notify,
        fonts,
        tags: preferences(&b),
        services: Services {
            // SAFETY: the bootstrap's handle, which only this uses.
            // An earlier run may have asked on this same connection: the broker answers only later requests.
            directory: b.handle("services").map(|h| directory::Client::resumed(unsafe { OwnedHandle::from_raw(h) })),
            // SAFETY: as above.
            wifi_directory: b.handle("wifi").map(|h| directory::Client::resumed(unsafe { OwnedHandle::from_raw(h) })),
            wifi: None,
            power: None,
            network: None,
            microphone: None,
            microphone_monitor: microphone::Monitor::default(),
            camera: None,
            next_camera: 0,
            notify,
            volume: b.handle("volume").filter(|volume| sys::channel_bind(*volume, notify, 1 << VOLUME_BIT).is_ok()),
            volume_client: volume::Client::default(),
            files: None,
            files_new: false,
            next_connect: 0,
            next_volume: 0,
            power_health: Default::default(),
            network_health: Default::default(),
        },
        shown: Shown::default(),
        open: None,
        wifi: None,
        battery: None,
        wired: None,
        volume: None,
        microphone: false,
        camera: false,
        said: (None, None, None),
        settings: Settings::default(),
        service: dross_rt::service::Service::from(&b),
    };
    // Whatever an earlier run drew is no longer kept up to date.
    let _ = sys::channel_write(tray.tray, b"CLER", &[]);
    if let Some(stop) = tray.service.stop_channel() {
        let _ = sys::channel_bind(stop, notify, 1 << STOP_BIT);
    }
    println!("tray: started{}", if tray.service.start() > 1 { alloc::format!(", run {}", tray.service.start()) } else { String::new() });
    tray.run();
    0
}
