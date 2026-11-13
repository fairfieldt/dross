//! oscar-tray: the taskbar's status icons. The launcher starts it. Bootstrap: `tray`, its private channel to the
//! window server (`ICON`, `CONN` and `PRES` in `windowd.rs`); `services`, a view of the service broker holding any of
//! `wifi/control`, `power` and `net/connect`; optionally `wifi`, a view holding `wifi/control` alone, asked first;
//! fonts as `file/NAME`; value `locale`.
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
        network::Network,
        schema::{PROTOCOL_NETWORK, PROTOCOL_WIFI_CONTROL},
    },
    sys,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_tray::{
    icons, m,
    model::{self, BATTERY_ICON, Battery, WIFI_ICON, WIRED_ICON, Wired},
    panel::{BATTERY_SIZE, BatteryPanel, NETWORK_SIZE, NetworkPanel, Outcome, WIFI_SIZE, Wifi, WifiPanel},
};
use oscar_ui::{BackendError, Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_wifi_control::{Status, client, wire::{Reply, Request}};

/// The window server's messages wake the loop through this bit, which no window uses.
const TRAY_BIT: u64 = 63;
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
        // The client lets go of its connection after an exchange it can't trust.
        if matches!(reply, Err(oscar_wifi_control::Error::Unavailable | oscar_wifi_control::Error::TimedOut)) {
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
    next_connect: u64,
}
impl Services {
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
        if self.power.is_none()
            && !directory.is_retired()
            // powerd takes no deadline further off than two seconds.
            && let Ok(client) = powerd::client::Client::connect(directory, soon(1500))
        {
            println!("tray: power");
            self.power = Some(client);
        }
        if self.network.is_none()
            && !directory.is_retired()
            && let Ok(connection) = directory.connect("net/connect", PROTOCOL_NETWORK, ENDPOINT_RIGHTS, soon(4000))
            && let Ok(network) = Network::new(connection.endpoint)
        {
            println!("tray: network");
            self.network = Some(network);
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
    fn battery(&mut self) -> Option<Battery> {
        let power = self.power.as_mut()?;
        let state = power.state(soon(1500));
        if power.retired() {
            self.power = None;
        }
        model::battery(&state.ok()?, sys::clock())
    }
    fn wired(&mut self) -> Option<Wired> {
        let network = self.network.as_mut()?;
        let links = network.links(soon(2000));
        if network.is_retired() {
            self.network = None;
        }
        model::wired(&links.ok()?)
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
    said: (Option<model::WifiGlyph>, Option<Battery>, Option<Wired>),
}
impl Tray {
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
        let was = self.open.take().map(|open| open.icon);
        if was == Some(icon) {
            return;
        }
        let opened = match icon {
            WIFI_ICON => self.services.wifi.as_ref().map(|wifi| wifi.operations).and_then(|operations| {
                let mut ui = self.window(WIFI_SIZE, m::wifi_title()).ok()?;
                let panel = WifiPanel::build(&mut ui, operations);
                Some(Open { icon, ui, panel: Panel::Wifi(panel) })
            }),
            BATTERY_ICON => self.battery.and_then(|_| {
                let mut ui = self.window(BATTERY_SIZE, m::battery_title()).ok()?;
                let panel = BatteryPanel::build(&mut ui);
                Some(Open { icon, ui, panel: Panel::Battery(panel) })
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
            None => false,
        };
        if gone {
            self.open = None;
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
            if sys::clock() >= next_poll {
                self.poll();
                next_poll = sys::after_ms(if self.open.is_some() { OPEN_POLL_MS } else { IDLE_POLL_MS });
            }
            let mut close = false;
            match &mut self.open {
                Some(open) => match open.ui.wait(next_poll) {
                    Ok(Event::Timeout | Event::Ready(_)) => {}
                    Ok(event) => {
                        let outcome = match (&mut open.panel, &mut self.services.wifi) {
                            (Panel::Wifi(panel), Some(wifi)) => panel.handle(&mut open.ui, wifi, event, sys::clock()),
                            (Panel::Wifi(_), None) => Outcome::Close,
                            (Panel::Battery(panel), _) => panel.handle(event),
                            (Panel::Network(panel), _) => panel.handle(event),
                        };
                        close = outcome == Outcome::Close;
                        if matches!(&open.panel, Panel::Wifi(panel) if panel.wants_refresh()) {
                            next_poll = 0;
                        }
                    }
                    Err(_) => close = true,
                },
                None => match sys::notify_wait(self.notify, next_poll) {
                    Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
                    Err(_) => return,
                },
            }
            if close {
                self.open = None;
                // What the panel changed shows in the icon at once.
                next_poll = 0;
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
    let fonts = b.handles.iter().filter(|(name, _)| name.starts_with("file/")).filter_map(|(_, handle)| map_font(*handle).ok()).collect();
    let mut tray = Tray {
        tray,
        notify,
        fonts,
        tags: preferences(&b),
        services: Services {
            // SAFETY: the bootstrap's handle, which only this uses.
            directory: b.handle("services").map(|h| directory::Client::new(unsafe { OwnedHandle::from_raw(h) })),
            // SAFETY: as above.
            wifi_directory: b.handle("wifi").map(|h| directory::Client::new(unsafe { OwnedHandle::from_raw(h) })),
            wifi: None,
            power: None,
            network: None,
            next_connect: 0,
        },
        shown: Shown::default(),
        open: None,
        wifi: None,
        battery: None,
        wired: None,
        said: (None, None, None),
    };
    println!("tray: started");
    tray.run();
    0
}
