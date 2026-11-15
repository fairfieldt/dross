//! oscar-settings: a native program on dross. Bootstrap: `window`, `bluetooth` (a connection to `bluetooth/control`,
//! if the machine has Bluetooth), fonts as `file/NAME`, values `width`, `height`, `locale`. Without `bluetooth` the
//! panel says Bluetooth is unavailable. The names of devices a search finds or that are paired are shown in the window
//! and never logged.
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
use oscar_bluetooth_control::{
    Description, Device, DiscoverRequest, Error, Pairing, PairingState, Status,
    client::Client,
};
use oscar_intl::Intl;
use oscar_settings::{ASK_MS, HEIGHT, Request, Search, Settings, WIDTH, m};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

dross_rt::main!(main);

/// The service answers at once: no operation of its protocol blocks.
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(2))
}
/// How long a power change may take before its button can be pressed again: the controller's start-up.
const POWER_MS: u64 = 20_000;
/// How often the panel looks again while nothing it started is under way, for changes made elsewhere.
const LOOK_MS: u64 = 3000;

/// The Bluetooth service, while it answers. A transport failure retires the client, and the panel shows
/// Bluetooth as unavailable from then on.
struct Bluetooth {
    client: Option<Client>,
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
    // SAFETY: the launcher gave this one handle to this program.
    let client = b.handle("bluetooth").map(|handle| Client::new(unsafe { OwnedHandle::from_raw(handle) }));
    let mut bluetooth = Bluetooth { client, description: None, search: None };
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
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Settings::build(&mut ui);
    bluetooth.description = bluetooth.client.as_mut().and_then(|client| client.describe(soon()).ok());
    let status = bluetooth.status();
    app.show_bluetooth(&mut ui, bluetooth.description, status, false);
    let ready = bluetooth.description.is_some_and(|d| d.readiness == oscar_bluetooth_control::Readiness::Ready);
    println!("settings: window open, bluetooth {}", if ready { "ready" } else { "unavailable" });
    app.show_paired(&mut ui, &bluetooth.paired());
    // A power change asked for: what it asked, and until when the button stays held.
    let mut power: Option<(bool, u64)> = None;
    // A pairing started here, until it ends.
    let mut pairing = false;
    loop {
        if app.closed {
            return 0;
        }
        let busy = power.is_some() || app.searching() || pairing;
        let wait = if bluetooth.client.is_none() { u64::MAX } else { sys::after_ms(if busy { ASK_MS } else { LOOK_MS }) };
        let request = match ui.wait(wait) {
            Ok(Event::Timeout) => None,
            Ok(event) => match app.handle(&mut ui, event) {
                Some(request) => Some(request),
                None => continue,
            },
            Err(e) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        match request {
            Some(Request::Power(on)) => {
                // Only that the button was used: nothing the controller found.
                println!("settings: bluetooth {}", if on { "on" } else { "off" });
                let asked = bluetooth.client.as_mut().map(|client| client.set_power(on, soon()));
                if let Some(asked) = asked {
                    if bluetooth.keep(asked).is_ok() {
                        power = Some((on, sys::after_ms(POWER_MS)));
                    }
                }
            }
            Some(Request::Search) | None if request.is_some() || app.searching() => {
                if request.is_some() {
                    println!("settings: bluetooth search");
                    bluetooth.search = None;
                }
                if let Some((search, devices)) = bluetooth.found() {
                    app.show_found(&mut ui, Some(search), &devices);
                    // That it ended, and nothing of what it found.
                    if search != Search::Running {
                        println!("settings: bluetooth search ended");
                    }
                }
            }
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
            _ => {}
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
        }
        app.show_bluetooth(&mut ui, bluetooth.description, status, power.is_some());
    }
}
