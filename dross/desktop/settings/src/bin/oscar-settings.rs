//! oscar-settings: a native program on dross. Bootstrap: `window`; optionally `bluetooth` (a connection to
//! `bluetooth/control`), `wifi` (to `wifi/control`), each given when the machine has the service, and `settings`, a
//! broker view holding settingsd's `desktop/settings` alone, through which it connects again when settingsd restarts; fonts as `file/NAME`; values `width`, `height`, `locale`, and for About
//! `image-time` (unix seconds of the build), `image-commit`, `board` (`apple,j413`) and `chip` (`33042`). A page
//! whose service wasn't given isn't listed. What a search finds, devices and networks, is shown in the window and
//! never logged: the log says only that a page was used.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println, sys,
};
use oscar_bluetooth_control::{Description, Device, DiscoverRequest, Error, Pairing, PairingState, Status};
use oscar_intl::Intl;
use oscar_panels::wifi::Wifi;
use oscar_settings::{
    ASK_MS, Given, HEIGHT, LEAST_HEIGHT, LEAST_WIDTH, LOOK_MS, Machine, Page, Request, Search, Settings, WIDTH, m,
    pages::about,
};
use dross_rt::protocol::{directory, schema::PROTOCOL_SETTINGS};
use oscar_settingsd::{
    client::{Client as SettingsClient, SERVICE as SETTINGS_SERVICE},
    wire,
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_wifi_control::wire::{Reply as WifiReply, Request as WifiRequest};

dross_rt::main!(main);

/// The services answer at once: no operation of their protocols blocks.
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(2))
}
fn within(ms: u64) -> Deadline {
    Deadline::from_now(Duration::from_millis(ms))
}
/// How long a Bluetooth power change may take before its button can be pressed again: the controller's start-up.
const POWER_MS: u64 = 20_000;
/// settingsd turns the radio on or off within 5 s before it answers a Set of `wifi`.
const WIFI_SET_MS: u64 = 8000;

/// The Bluetooth service, while it answers. A transport failure retires the client, and the page says Bluetooth
/// isn't responding from then on.
struct Bluetooth {
    client: Option<oscar_bluetooth_control::client::Client>,
    description: Option<Description>,
    /// The search being read, by its generation.
    search: Option<u64>,
}
impl Bluetooth {
    fn paired(&mut self) -> Vec<Device> {
        let Some(client) = self.client.as_mut() else { return Vec::new() };
        let devices = client.devices(soon());
        self.keep(devices).unwrap_or_default()
    }
    fn pairing(&mut self) -> Option<Pairing> {
        let pairing = self.client.as_mut()?.pairing(soon());
        self.keep(pairing).ok()
    }
    fn status(&mut self) -> Option<Status> {
        let status = self.client.as_mut()?.status(soon());
        self.keep(status).ok()
    }
    /// Drops the client when the service has gone; a refusal leaves it.
    fn keep<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if matches!(result, Err(Error::Unavailable | Error::TimedOut | Error::Malformed)) {
            self.client = None;
        }
        result
    }
    /// Starts a search (generation 0), or reads the one under way. Every page from the start, so the list is whole.
    fn found(&mut self) -> Option<(Search, Vec<Device>)> {
        let client = self.client.as_mut()?;
        let mut devices = Vec::new();
        let mut request = DiscoverRequest { generation: self.search.unwrap_or(0), cursor: 0 };
        loop {
            let page = match client.discover(request, soon()) {
                Ok(page) => page,
                Err(error) => {
                    self.search = None;
                    let _ = self.keep(Err::<(), _>(error));
                    return Some((Search::Failed, Vec::new()));
                }
            };
            self.search = Some(page.generation);
            devices.extend(page.entries);
            match page.next_cursor {
                Some(cursor) => request = DiscoverRequest { generation: page.generation, cursor },
                None => {
                    let search = Search::from(page.state);
                    if search != Search::Running {
                        self.search = None;
                    }
                    return Some((search, devices));
                }
            }
        }
    }
}

/// The Wi-Fi service's control connection, as the tray's is.
struct WifiService {
    client: oscar_wifi_control::client::Client,
    failed: bool,
}
impl Wifi for WifiService {
    fn call(&mut self, request: WifiRequest) -> oscar_wifi_control::Result<WifiReply> {
        // Starting a scan takes a real radio three or four seconds; everything else answers at once.
        let until = within(if matches!(request, WifiRequest::Scan(_) | WifiRequest::Join(_)) { 15_000 } else { 5000 });
        let reply = match request {
            WifiRequest::Describe => self.client.describe(until).map(WifiReply::Describe),
            WifiRequest::Status => self.client.status(until).map(WifiReply::Status),
            WifiRequest::Scan(scan) => self.client.scan(scan, until).map(WifiReply::Scan),
            WifiRequest::Join(id) => self.client.join(id, until).map(WifiReply::Status),
            WifiRequest::Disconnect => self.client.disconnect(until).map(WifiReply::Status),
            WifiRequest::SetRadio(on) => self.client.set_radio(on, until).map(WifiReply::Status),
            WifiRequest::SaveNetwork(network) => self.client.save(network, until).map(WifiReply::Saved),
            WifiRequest::ListNetworks => self.client.list(until).map(WifiReply::Networks),
            WifiRequest::ForgetNetwork(id) => self.client.forget(id, until).map(|()| WifiReply::Forgotten),
        };
        if self.client.retired() && !self.failed {
            println!("settings: wifi connection lost");
            self.failed = true;
        }
        reply
    }
}

/// The Wi-Fi connection as the page uses it. With settingsd, the radio switch goes through it, so that what's
/// chosen is remembered; settingsd turns the radio on or off and the page reads where it is from the service.
struct WifiLink<'a> {
    wifi: &'a mut WifiService,
    settings: Option<&'a mut SettingsClient>,
}
impl Wifi for WifiLink<'_> {
    fn call(&mut self, request: WifiRequest) -> oscar_wifi_control::Result<WifiReply> {
        if let WifiRequest::SetRadio(on) = request
            && let Some(settings) = self.settings.as_mut().filter(|s| !s.retired())
        {
            println!("settings: set wifi");
            let _ = settings.set("wifi", if on { "1" } else { "0" }, within(WIFI_SET_MS));
            return self.wifi.call(WifiRequest::Status);
        }
        self.wifi.call(request)
    }
}

/// Reads the search under way and shows it.
fn read_search(ui: &mut Ui<WindowBackend>, app: &mut Settings, bluetooth: &mut Bluetooth) {
    if let Some((search, devices)) = bluetooth.found() {
        app.show_found(ui, Some(search), &devices);
        // That it ended, and nothing of what it found.
        if search != Search::Running {
            println!("settings: bluetooth search ended");
        }
    }
}

/// A connection to settingsd through the launcher's view of it, when settingsd answers.
fn connect_settings(view: &mut Option<directory::Client>) -> Option<SettingsClient> {
    let view = view.as_mut().filter(|view| !view.is_retired())?;
    let connection = view.connect(SETTINGS_SERVICE, PROTOCOL_SETTINGS, directory::ENDPOINT_RIGHTS, within(4000)).ok()?;
    Some(SettingsClient::new(connection.endpoint))
}

/// Shows what a new settingsd connection says, and asks it for changes from now on. The watched source, if the window
/// server lets its channel be watched.
fn show_settings(ui: &mut Ui<WindowBackend>, app: &mut Settings, client: &mut SettingsClient) -> Option<u32> {
    let described = client.describe(soon()).ok();
    app.show_settings(ui, described.as_deref());
    let watched = if client.watch(soon()).is_ok() { client.handle().and_then(|handle| ui.backend_mut().watch(handle).ok()) } else { None };
    let grants = client.grants(soon()).ok();
    app.show_grants(ui, grants.as_deref());
    watched
}

fn machine(b: &Bootstrap) -> Machine {
    Machine {
        version: about::version(b.value("image-commit"), b.value_u64("image-time")),
        model: b.value("board").filter(|board| !board.is_empty()).map(about::model),
        chip: b.value_u64("chip").and_then(about::chip),
        processors: Some(sys::cpu_count()).filter(|n| *n > 0),
        memory: Some(sys::memory_total()).filter(|n| *n > 0),
        storage: b.value_u64("storage-total").zip(b.value_u64("storage-free")),
    }
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("settings bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    // SAFETY, for each: the launcher gave this one handle to this program.
    let client = b.handle("bluetooth").map(|handle| oscar_bluetooth_control::client::Client::new(unsafe { OwnedHandle::from_raw(handle) }));
    let given_bluetooth = client.is_some();
    let mut bluetooth = Bluetooth { client, description: None, search: None };
    let mut wifi = b.handle("wifi").map(|handle| WifiService {
        client: oscar_wifi_control::client::Client::new(unsafe { OwnedHandle::from_raw(handle) }),
        failed: false,
    });
    let wifi_operations = wifi.as_mut().map(|wifi| wifi.client.describe(soon()).map_or(0, |d| d.operations));
    // A view of settingsd alone: a connection that retires, as when settingsd restarts, is replaced through it.
    // SAFETY: the bootstrap's handle, which only this uses.
    let mut view = b.handle("settings").map(|handle| directory::Client::new(unsafe { OwnedHandle::from_raw(handle) }));
    let mut settings = connect_settings(&mut view);

    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    // The window server makes a window fit the screen, so a phone's is narrower than asked: the page and the list then
    // take turns.
    let (width, height) = oscar_ui::Backend::dimensions(&backend).unwrap_or((width, height));
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let _ = ui.set_resizable(LEAST_WIDTH, LEAST_HEIGHT);
    let given = Given { wifi: wifi_operations, bluetooth: given_bluetooth, settings: view.is_some(), machine: machine(&b) };
    let mut app = Settings::build(&mut ui, given, width);
    let catalog = b.values.iter().filter(|(k, _)| k == "catalog-app").filter_map(|(_, row)| oscar_settings::pages::apps::Entry::parse(row)).collect();
    if b.value("app-permissions") == Some("1") { app.allow_app_permissions(); }
    app.set_catalog(&mut ui, catalog);

    // settingsd's changes wake the loop, where the window server lets its channel be watched.
    let mut picker = oscar_file_chooser::client::Picker::from_bootstrap(&b);
    let picker_source = picker.as_ref().and_then(|p| ui.backend_mut().watch(p.handle()).ok());
    if picker_source.is_some() {
        app.allow_wallpaper_picker(&mut ui);
    }
    let mut watched = None;
    match settings.as_mut() {
        Some(client) => watched = show_settings(&mut ui, &mut app, client),
        None => app.show_settings(&mut ui, None),
    }
    bluetooth.description = bluetooth.client.as_mut().and_then(|client| client.describe(soon()).ok());
    let status = bluetooth.status();
    app.show_bluetooth(&mut ui, bluetooth.description, status, false);
    app.show_paired(&mut ui, &bluetooth.paired());
    if let Some(wifi) = wifi.as_mut() {
        app.refresh_wifi(&mut ui, wifi, sys::clock());
    }
    if let Some(page) = oscar_settings::PAGES.into_iter().find(|p| Some(p.key()) == b.value("settings-page")) {
        app.open(&mut ui, page);
    }
    println!("settings: window open");

    // A power change asked for: what it asked, and until when the button stays held.
    let mut power: Option<(bool, u64)> = None;
    // A pairing started here, until it ends.
    let mut pairing = false;
    // The page last logged as used.
    let mut used: Option<Page> = None;
    let mut settings_gone = settings.is_none() && view.is_some();
    // When to ask the view for settingsd again, while there's no connection.
    let mut next_settings = 0;
    loop {
        if app.closed {
            return 0;
        }
        let showing = app.showing();
        if showing != used
            && let Some(page) = showing
        {
            println!("settings: {} page", page.key());
            used = showing;
        }
        let wifi_showing = showing == Some(Page::Wifi) && wifi.is_some();
        let busy = power.is_some() || app.searching() || pairing || (wifi_showing && app.wifi_busy());
        let looks = bluetooth.client.is_some()
            || wifi_showing
            || settings_gone
            || (watched.is_none() && settings.as_ref().is_some_and(|s| !s.retired()));
        let wait = if wifi_showing && app.wifi_wants_refresh() {
            sys::clock()
        } else if busy {
            sys::after_ms(ASK_MS)
        } else if looks {
            sys::after_ms(LOOK_MS)
        } else {
            u64::MAX
        };
        let now = sys::clock();
        let request = match ui.wait(wait) {
            Ok(Event::Ready(source)) if Some(source)==picker_source => {
                if let Some(result)=picker.as_mut().and_then(|p|p.answer(0)) {
                    match result {
                        Ok(oscar_file_chooser::client::Picked::File{file,..}) => {
                            if settings.as_mut().is_some_and(|c|c.wallpaper(file,within(15000)).is_ok()){
                                app.changed(&mut ui,"background","fit");
                            }else{app.refused(&mut ui,"background",None);}
                        }
                        Ok(oscar_file_chooser::client::Picked::Canceled)=>(),
                        Err(_)=>app.refused(&mut ui,"background",None),
                    }
                }
                None
            }
            Ok(Event::Timeout) => None,
            Ok(Event::Ready(source)) if Some(source) == watched => None,
            Ok(event) => {
                let mut link = wifi.as_mut().map(|wifi| WifiLink { wifi, settings: settings.as_mut() });
                match app.handle(&mut ui, event, link.as_mut().map(|l| l as &mut dyn Wifi), now) {
                    Some(request) => Some(request),
                    None => continue,
                }
            }
            Err(e) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        let search_under_way = request.is_none() && app.searching();
        match request {
            Some(Request::ChooseWallpaper) => {
                let sent = picker.as_mut().zip(ui.backend().picker_window().ok())
                    .is_some_and(|(picker, window)| picker.send(None, &["png", "jpg", "jpeg"], window).is_ok());
                if !sent {
                    app.refused(&mut ui, "background", None);
                }
            }
            Some(Request::Power(on)) => {
                // Only that the button was used: nothing the controller found.
                println!("settings: bluetooth {}", if on { "on" } else { "off" });
                let asked = bluetooth.client.as_mut().map(|client| client.set_power(on, soon()));
                if let Some(asked) = asked
                    && bluetooth.keep(asked).is_ok()
                {
                    power = Some((on, sys::after_ms(POWER_MS)));
                }
            }
            Some(Request::Search) => {
                println!("settings: bluetooth search");
                bluetooth.search = None;
                read_search(&mut ui, &mut app, &mut bluetooth);
            }
            None if search_under_way => read_search(&mut ui, &mut app, &mut bluetooth),
            // Only that it was used: never which device.
            Some(Request::Pair(id)) => {
                println!("settings: bluetooth pair");
                let asked = bluetooth.client.as_mut().map(|client| client.pair(id, soon()));
                if let Some(Ok(p)) = asked.map(|a| bluetooth.keep(a)) {
                    pairing = true;
                    app.show_pairing(&mut ui, p);
                }
            }
            Some(Request::Connect(id)) => {
                let asked = bluetooth.client.as_mut().map(|client| client.connect(id, soon()));
                let _ = asked.map(|a| bluetooth.keep(a));
            }
            Some(Request::Disconnect(id)) => {
                let asked = bluetooth.client.as_mut().map(|client| client.disconnect(id, soon()));
                let _ = asked.map(|a| bluetooth.keep(a));
            }
            Some(Request::Forget(id)) => {
                let asked = bluetooth.client.as_mut().map(|client| client.forget(id, soon()));
                let _ = asked.map(|a| bluetooth.keep(a));
            }
            Some(Request::Set(key, value)) => {
                if let Some(client) = settings.as_mut() {
                    // The key's name is the desktop's own; its value isn't logged.
                    println!("settings: set {key}");
                    let deadline = if key == "wifi" { within(WIFI_SET_MS) } else { soon() };
                    match client.set(&key, &value, deadline) {
                        (Ok(()), now) => app.changed(&mut ui, &key, now.as_deref().unwrap_or(&value)),
                        (Err(oscar_settingsd::client::Error::Status(_)), now) => app.refused(&mut ui, &key, now.as_deref()),
                        (Err(oscar_settingsd::client::Error::Unavailable), _) => {}
                    }
                }
            }
            Some(Request::Reset(key)) => {
                if let Some(client) = settings.as_mut() {
                    println!("settings: reset {key}");
                    match client.reset(&key, soon()) {
                        Ok(now) => app.changed(&mut ui, &key, &now),
                        Err(oscar_settingsd::client::Error::Status(_)) => app.refused(&mut ui, &key, None),
                        Err(oscar_settingsd::client::Error::Unavailable) => {}
                    }
                }
            }
            Some(Request::ResetAll) => {
                if let Some(client) = settings.as_mut() {
                    println!("settings: reset all");
                    let _ = client.reset("all", soon());
                    let described = client.describe(soon()).ok();
                    if described.is_some() {
                        app.show_settings(&mut ui, described.as_deref());
                    }
                }
            }
            Some(Request::SetAppAccess { deny_line, allow }) => {
                let changed = settings.as_mut().is_some_and(|client| {
                    if allow { client.revoke(&deny_line, soon()).is_ok() } else { client.grant(&deny_line, soon()).is_ok() }
                });
                let lines = settings.as_mut().and_then(|client| client.grants(soon()).ok());
                app.show_grants(&mut ui, lines.as_deref());
                if !changed {
                    let _ = oscar_ui::Alert::new(m::page_apps(), m::permission_failed()).open(&mut ui);
                }
            }
            Some(Request::Revoke(line)) => {
                if let Some(client) = settings.as_mut() {
                    println!("settings: permission removed");
                    let _ = client.revoke(&line, soon());
                    let grants = client.grants(soon()).ok();
                    app.show_grants(&mut ui, grants.as_deref());
                }
            }
            _ => {}
        }

        // What settingsd says changed, here or elsewhere.
        if let Some(client) = settings.as_mut() {
            let mut describe = false;
            let mut grants = false;
            let mut radio = false;
            for event in client.events() {
                if event == "permissions" {
                    grants = true;
                } else if let Some((key, value)) = wire::pair(&event) {
                    radio |= key == "wifi";
                    // A key not described yet, as when powerd finds a battery: Describe again.
                    describe |= !app.show_value(&mut ui, key, value);
                }
            }
            if describe {
                let described = client.describe(soon()).ok();
                if described.is_some() {
                    app.show_settings(&mut ui, described.as_deref());
                }
            }
            if grants {
                let lines = client.grants(soon()).ok();
                app.show_grants(&mut ui, lines.as_deref());
            }
            if radio && let Some(wifi) = wifi.as_mut() {
                app.refresh_wifi(&mut ui, wifi, sys::clock());
            }
            if client.retired() && !settings_gone {
                println!("settings: settingsd connection lost");
                settings_gone = true;
                app.show_settings(&mut ui, None);
            }
        }
        // settingsd again, once it has restarted: the pages show what it says now.
        if settings_gone && sys::clock() >= next_settings {
            next_settings = sys::after_ms(LOOK_MS);
            if let Some(mut client) = connect_settings(&mut view) {
                println!("settings: settingsd connection back");
                watched = show_settings(&mut ui, &mut app, &mut client).or(watched);
                settings = Some(client);
                settings_gone = false;
            }
        }

        if wifi_showing && let Some(wifi) = wifi.as_mut() {
            app.refresh_wifi(&mut ui, wifi, sys::clock());
        }

        if bluetooth.client.is_none() && bluetooth.description.is_none() {
            continue;
        }
        if pairing {
            match bluetooth.pairing() {
                Some(p) => {
                    app.show_pairing(&mut ui, p);
                    pairing = matches!(p.state, PairingState::InProgress | PairingState::DisplayPasskey | PairingState::ConfirmPasskey);
                }
                None => pairing = false,
            }
        }
        let paired = bluetooth.paired();
        app.show_paired(&mut ui, &paired);
        let status = bluetooth.status();
        if let (Some((on, until)), Some(status)) = (power, status) {
            let there = (status.power == oscar_bluetooth_control::Power::On) == on;
            if there || sys::clock() >= until {
                power = None;
            }
        }
        if status.is_none() {
            power = None;
            // Gone: shown once, and asked no more.
            bluetooth.description = None;
        }
        app.show_bluetooth(&mut ui, bluetooth.description, status, power.is_some());
    }
}
