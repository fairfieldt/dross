//! oscar-settingsd: the one keeper of the desktop's settings (desktop/settings/DESIGN.md 7), run by init as a service.
//!
//! Bootstrap: `admin`, the broker's admin connection it registers `desktop/settings` on; `services`, its broker view
//! (`settings`, its private store; `files`, the user's files for the one-time import; `wifi/control` where there is
//! Wi-Fi); `window`, the session's `settings` channel; and where the machine has them, `volume` (the audio service's
//! control endpoint), `display-brightness` (apple-dcpd) and `power-display` (powerd's turn-off times). Values
//! `timezone` and `layout` are boot values, used where nothing is saved.
//!
//! It reads the store, gives every owner its values, then answers clients. A change goes to its owner first and is
//! saved only if the owner takes it. Restarted, it reads the store and gives the values again; its clients connect
//! again. Values are logged by key only where they say nothing private: all of these.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "oscar-settingsd/credential.rs"]
mod credential;
use alloc::{format, string::String, vec::Vec};
use audiod::stream::{MESSAGE_BYTES, Request as AudioRequest, VERSION, VOLUME_SET};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    println,
    protocol::{
        directory,
        filesystem::{self, Directory, open_flags},
        schema::{self, PROTOCOL_FILES, PROTOCOL_WIFI_CONTROL},
    },
    sys,
};
use oscar_settingsd::{
    client::SERVICE,
    keys::{self, Key, Owner},
    service::{Authority, Keeper, Owners, Service},
    store::{self, Permissions, Settings},
    wire::{self, Message},
};
use oscar_wifi_control::client as wifi;

dross_rt::main!(main);

/// How long a store or an owner has to answer; owners answer within a frame or two.
const STORE_MS: u64 = 3000;
const OWNER_MS: u64 = 1500;
/// A broker request runs out of time only after the broker has given up on a provider (2 s); one that runs out ends
/// the view for good, the store's way in among it.
const BROKER_MS: u64 = 5000;
/// How often an owner that refused its values at start, a store that wasn't there, or Wi-Fi is tried again.
const RETRY_MS: u64 = 5000;
const MAX_CLIENTS: usize = 16;
const PROVIDER_BIT: u64 = 0;
const STOP_BIT: u64 = 1;
const AUDIO_BIT: u64 = 2;
/// Bits 8 and up: a client each, by its place in the list.
const CLIENT_BITS: u64 = 8;

fn soon(ms: u64) -> Deadline {
    Deadline::from_now(Duration::from_millis(ms))
}

/// One request on a raw channel and its reply, within OWNER_MS. None if the owner didn't answer.
fn ask(channel: Handle, request: &[u8], reply: &mut [u8]) -> Option<usize> {
    // A late reply to an earlier request would be taken for this one's.
    while sys::channel_read(channel, reply, &mut [], 0).is_ok() {}
    sys::channel_write(channel, request, &[]).ok()?;
    sys::channel_read(channel, reply, &mut [], sys::after_ms(OWNER_MS)).ok().map(|(n, _)| n)
}

/// The owners, as this machine has them.
struct Native {
    window: Option<Handle>,
    volume: Option<Handle>,
    next_volume: u64,
    brightness: Option<Handle>,
    power: Option<Handle>,
    /// powerd has seen a battery's charge; until it has read one, the battery's time isn't offered.
    battery: bool,
    view: Option<directory::Client>,
    wifi: Option<wifi::Client>,
}

impl Native {
    fn wallpaper(&mut self, fill: bool) -> Option<()> {
        let channel = self.window?;
        let mut dir = store(&mut self.view)?;
        let mut file = dir
            .open("wallpaper", open_flags::READ, soon(STORE_MS))
            .ok()?;
        let bytes = file.read_to_end(oscar_image::MAX_FILE, soon(10000)).ok()?;
        let image = oscar_image::decode(&bytes, 1920, 1200)?;
        let size = (image.pixels().len() as u64 * 4).next_multiple_of(4096);
        let memory = owned::Memory::create(size, 0).ok()?;
        let map = memory
            .map(0, size, dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE)
            .ok()?;
        // SAFETY: fresh private writable mapping large enough for the decoded pixels.
        unsafe {
            core::ptr::copy_nonoverlapping(
                image.pixels().as_ptr(),
                map.as_mut_ptr()?.cast(),
                image.pixels().len(),
            );
        }
        drop(map);
        let mut msg = Vec::from(&b"WALL"[..]);
        msg.extend(image.width().to_le_bytes());
        msg.extend(image.height().to_le_bytes());
        msg.push(u8::from(fill));
        sys::channel_write(channel, &msg, &[memory.as_handle().as_raw()]).ok()?;
        core::mem::forget(memory);
        Some(())
    }
    fn window(&mut self, name: &str, value: &str) -> bool {
        if name == "background" && matches!(value,"fill"|"fit") {return self.wallpaper(value=="fill").is_some()}
        let Some(window) = self.window else { return false };
        let mut message = Vec::from(*b"SETV");
        message.extend_from_slice(format!("{name} {value}").as_bytes());
        // The session reads it when it can: init keeps the channel across a restart of either end.
        match sys::channel_write(window, &message, &[]) {
            Ok(()) | Err(dross_rt::Error::ShouldWait) => true,
            Err(_) => false,
        }
    }
    /// Sends the volume; the answer comes when the speakers are up, and `audio` reads it.
    fn volume(&mut self, values: &Keeper) -> bool {
        let Some(volume) = self.volume else { return false };
        let level: u32 = values.value_of("volume").and_then(|v| v.parse().ok()).unwrap_or(50);
        let muted = values.value_of("mute").as_deref() == Some("1");
        let now = sys::clock();
        self.next_volume = (self.next_volume + 1).max(now);
        let request = AudioRequest { op: VOLUME_SET, id: self.next_volume, deadline: now + 1_500_000_000, value: level.min(100), flag: muted as u32 };
        sys::channel_write(volume, &request.encode(), &[]).is_ok()
    }
    fn brightness(&mut self, values: &Keeper) -> bool {
        let Some(channel) = self.brightness else { return false };
        let Some(percent) = values.value_of("brightness").and_then(|v| v.parse::<u32>().ok()) else { return false };
        let mut request = [0u8; 8];
        request[..4].copy_from_slice(b"DBS1");
        request[4..].copy_from_slice(&percent.to_le_bytes());
        let mut reply = [0u8; 12];
        matches!(ask(channel, &request, &mut reply), Some(12) if reply[..4] == *b"DBV1" && reply[4..8] == [0; 4])
    }
    /// The brightness the panel shows now: the default where none is saved.
    fn read_brightness(&mut self) -> Option<u32> {
        let mut reply = [0u8; 12];
        let mut request = [0u8; 8];
        request[..4].copy_from_slice(b"DBQ1");
        match ask(self.brightness?, &request, &mut reply) {
            Some(12) if reply[..4] == *b"DBV1" => Some(u32::from_le_bytes(reply[8..12].try_into().unwrap())),
            _ => None,
        }
    }
    fn display_off(&mut self, values: &Keeper) -> bool {
        let Some(channel) = self.power else { return false };
        // Seconds, or 0 for never. Without a battery, the charger's time is the one in force.
        let word = |name: &str| values.value_of(name).and_then(|v| keys::seconds(&v)).unwrap_or(0);
        let mut request = [0u8; 16];
        request[..4].copy_from_slice(b"PDS1");
        request[8..12].copy_from_slice(&word("display-off-battery").to_le_bytes());
        request[12..16].copy_from_slice(&word("display-off-charger").to_le_bytes());
        let mut reply = [0u8; 20];
        let done = matches!(ask(channel, &request, &mut reply), Some(20) if reply[..4] == *b"PDV1" && reply[4..8] == [0; 4]);
        if done {
            self.battery = u32::from_le_bytes(reply[16..20].try_into().unwrap()) & 1 != 0;
        }
        done
    }
    /// Asks powerd whether there is a battery. False while it doesn't know yet.
    fn read_battery(&mut self) -> bool {
        let Some(channel) = self.power else { return true };
        let mut request = [0u8; 8];
        request[..4].copy_from_slice(b"PDQ1");
        let mut reply = [0u8; 20];
        match ask(channel, &request, &mut reply) {
            Some(20) if reply[..4] == *b"PDV1" => {
                let flags = u32::from_le_bytes(reply[16..20].try_into().unwrap());
                self.battery = flags & 1 != 0;
                flags & 2 == 0
            }
            _ => false,
        }
    }
    /// A connection to Wi-Fi, if there is none and the machine has it. True if one was made now.
    fn connect_wifi(&mut self) -> bool {
        // A connection to a Wi-Fi service that has since restarted fails its next request.
        if let Some(wifi) = self.wifi.as_mut() {
            let _ = wifi.describe(soon(1000));
            if !wifi.retired() {
                return false;
            }
        }
        self.wifi = None;
        let Some(view) = self.view.as_mut().filter(|v| !v.is_retired()) else { return false };
        let connection = match view.connect(wifi::SERVICE, PROTOCOL_WIFI_CONTROL, directory::ENDPOINT_RIGHTS, soon(BROKER_MS)) {
            Ok(connection) => connection,
            Err(error) => {
                if view.is_retired() {
                    println!("settingsd: the broker view ended on a Wi-Fi request: {error:?}");
                }
                return false;
            }
        };
        let mut client = wifi::Client::new(connection.endpoint);
        if client.describe(soon(STORE_MS)).is_err() {
            return false;
        }
        self.wifi = Some(client);
        true
    }
}

impl Owners for Native {
    fn present(&self, key: &Key) -> bool {
        match key.owner {
            Owner::Launcher => true,
            Owner::Window => self.window.is_some(),
            Owner::Audio => self.volume.is_some(),
            Owner::Wifi => self.wifi.is_some(),
            Owner::Display => self.brightness.is_some(),
            Owner::Power => self.power.is_some() && (key.name != "display-off-battery" || self.battery),
        }
    }
    fn apply(&mut self, key: &'static Key, values: &Keeper) -> bool {
        let done = match key.owner {
            Owner::Launcher => true,
            Owner::Window => self.window(key.name, &values.value(key)),
            Owner::Audio => self.volume(values),
            Owner::Wifi => {
                let on = values.value(key) == "1";
                // Turning the radio on waits for its firmware: clients give a Set of `wifi` 8 s.
                self.wifi.as_mut().is_some_and(|w| w.set_radio(on, soon(5000)).is_ok())
            }
            Owner::Display => self.brightness(values),
            Owner::Power => self.display_off(values),
        };
        println!("settingsd: {} {}{}", key.name, values.value(key), if done { "" } else { " refused" });
        done
    }
}

/// The private store, through the broker view.
fn store(view: &mut Option<directory::Client>) -> Option<Directory> {
    let view = view.as_mut().filter(|v| !v.is_retired())?;
    match view.connect("settings", PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, soon(BROKER_MS)) {
        Ok(connection) => Directory::new(connection.endpoint).ok(),
        Err(error) => {
            // Once: it is asked again every few seconds until it answers.
            static SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, core::sync::atomic::Ordering::Relaxed) {
                println!("settingsd: no store yet: {error:?}");
            }
            None
        }
    }
}
/// A file's text; empty if there is no such file, None if it couldn't be read.
fn read(directory: &mut Directory, path: &str) -> Option<String> {
    match directory.open(path, open_flags::READ, soon(STORE_MS)) {
        Ok(mut file) => String::from_utf8(file.read_to_end(store::MAX_BYTES, soon(STORE_MS)).ok()?).ok(),
        Err(filesystem::FileError::NotFound) => Some(String::new()),
        Err(_) => None,
    }
}
/// Replaces a file whole: a new file, synced, then renamed over the old.
fn write(directory: &mut Directory, path: &str, text: &str) -> bool {
    let pending = format!("{path}.pending");
    let _ = directory.remove(&pending, soon(STORE_MS));
    let Ok(mut file) = directory.open(&pending, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, soon(STORE_MS)) else {
        return false;
    };
    let _ = file.set_permissions(0o600, soon(STORE_MS));
    let written = file.write_all(0, text.as_bytes(), soon(STORE_MS)).is_ok() && file.sync(soon(STORE_MS)).is_ok();
    drop(file);
    written && directory.rename(&pending, path, soon(STORE_MS)).is_ok() && directory.sync(soon(STORE_MS)).is_ok()
}

struct Client {
    endpoint: OwnedHandle,
    watching: bool,
}

struct Settingsd {
    service: Service<Native>,
    /// The store answered and its files were read: from then on changes are saved.
    loaded: bool,
    provider: Option<OwnedHandle>,
    clients: Vec<Client>,
    notify: Handle,
    /// Owners whose values didn't all go at start, tried again every RETRY_MS.
    retry: Vec<Owner>,
    next_retry: u64,
    /// Whether powerd has said if there's a battery.
    battery_known: bool,
}

impl Settingsd {
    /// Reads the store, and once only the files the tray and launcher kept before settingsd.
    fn load(&mut self) {
        let view = &mut self.service.owners.view;
        let Some(mut directory) = store(view) else { return };
        let (Some(settings), Some(permissions)) = (read(&mut directory, store::SETTINGS), read(&mut directory, store::PERMISSIONS)) else {
            println!("settingsd: the store didn't read");
            return;
        };
        let keeper = &mut self.service.keeper;
        // What was set before the store answered is kept over what it holds.
        let mut saved = Settings::parse(&settings);
        for key in keys::KEYS {
            if let Some(value) = keeper.settings.get(key.name) {
                saved.set(key.name, value);
            }
        }
        keeper.settings = saved;
        keeper.permissions.import(&Permissions::parse(&permissions));
        self.loaded = true;
        println!("settingsd: store read");
        if !keeper.settings.imported() {
            self.import();
        }
        self.save();
    }
    /// The tray's `.oscar/settings` and the launcher's `.oscar/permissions`, from the user's files. Until the user's
    /// files answer, it is tried again.
    fn import(&mut self) {
        let view = &mut self.service.owners.view;
        let Some(view) = view.as_mut().filter(|v| !v.is_retired()) else { return };
        let Ok(connection) = view.connect("files", PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, soon(BROKER_MS)) else { return };
        let Ok(mut files) = Directory::new(connection.endpoint) else { return };
        let (Some(settings), Some(permissions)) = (read(&mut files, store::OLD_SETTINGS), read(&mut files, store::OLD_PERMISSIONS)) else {
            return;
        };
        self.service.keeper.import(&Settings::parse(&settings), &Permissions::parse(&permissions));
        println!("settingsd: imported the user's earlier settings");
        // The time zone the tray kept is the session's now.
        self.service.apply_all(Owner::Window, false);
    }
    fn save(&mut self) {
        if !self.loaded {
            return;
        }
        let keeper = &mut self.service.keeper;
        if !keeper.unsaved && !keeper.permissions_unsaved {
            return;
        }
        let Some(mut directory) = store(&mut self.service.owners.view) else { return };
        if keeper.unsaved && write(&mut directory, store::SETTINGS, &keeper.settings.text()) {
            keeper.unsaved = false;
        }
        if keeper.permissions_unsaved && write(&mut directory, store::PERMISSIONS, &keeper.permissions.text()) {
            keeper.permissions_unsaved = false;
        }
        if keeper.unsaved || keeper.permissions_unsaved {
            println!("settingsd: the store didn't take a change; it is tried again");
        }
    }

    fn accept(&mut self) {
        let Some(provider) = &self.provider else { return };
        while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let room = self.clients.len() < MAX_CLIENTS;
            if room {
                self.clients.push(Client { endpoint: offer.endpoint, watching: false });
            }
            if let Ok(reply) = directory::offer_reply(offer.id, if room { 0 } else { schema::STATUS_UNAVAILABLE }) {
                let _ = owned::try_send(provider.as_handle(), reply);
            }
        }
        self.bind();
    }
    fn bind(&self) {
        for (i, client) in self.clients.iter().enumerate() {
            let _ = sys::channel_bind(client.endpoint.as_handle().as_raw(), self.notify, 1 << (CLIENT_BITS + i as u64));
        }
    }
    fn install_wallpaper(&mut self, endpoint: OwnedHandle) -> Option<()> {
        let mut selected = filesystem::File::new(endpoint).ok()?;
        let bytes = selected
            .read_to_end(oscar_image::MAX_FILE, soon(10000))
            .ok()?;
        // Check that the old, working wallpaper can be replaced before changing the store.
        oscar_image::decode(&bytes, 1, 1)?;
        let mut fs = store(&mut self.service.owners.view)?;
        let mut f = fs
            .open(
                "wallpaper.pending",
                open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
                soon(STORE_MS),
            )
            .ok()?;
        f.write_all(0, &bytes, soon(10000)).ok()?;
        f.sync(soon(STORE_MS)).ok()?;
        drop(f);
        fs.rename("wallpaper.pending", "wallpaper", soon(STORE_MS))
            .ok()?;
        fs.sync(soon(STORE_MS)).ok()
    }
    fn serve(&mut self) {
        let mut bytes = alloc::vec![0u8; wire::HEADER_BYTES + wire::MAX_BODY];
        let mut handles = [Handle(0); 4];
        let mut gone = Vec::new();
        for i in 0..self.clients.len() {
            let raw = self.clients[i].endpoint.as_handle().as_raw();
            loop {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        // SAFETY: each received handle has just been transferred to this service.
                        let mut attachments=handles[..nh].iter().map(|&h|unsafe{OwnedHandle::from_raw(h)}).collect::<Vec<_>>();
                        let reply = match Message::decode(&bytes[..n], nh).filter(|m| m.magic == *wire::REQUEST) {
                            Some(request) if request.word as u32 == wire::op::APP_ACCESS && !self.loaded => {
                                Message::reply(wire::status::FAILED, request.id, "")
                            }
                            Some(request) if matches!(request.word as u32, wire::op::GRANT | wire::op::REVOKE) && request.body.starts_with("app ") => {
                                // A restriction must survive a settingsd restart once its switch reports success.
                                let old = self.service.keeper.permissions.clone();
                                let changed = self.service.handle(Authority::Change, &request);
                                self.save();
                                if changed.word == wire::status::DONE && self.service.keeper.permissions_unsaved {
                                    self.service.keeper.permissions = old;
                                    Message::reply(wire::status::FAILED, request.id, "")
                                } else { changed }
                            }
                            Some(request) if request.word as u32==wire::op::WALLPAPER => {
                                if attachments.pop().and_then(|f|self.install_wallpaper(f)).is_some() {
                                    self.service.handle(Authority::Change,&Message::request(wire::op::SET,request.id,"background fit"))
                                }else{Message::reply(wire::status::FAILED,request.id,"")}
                            }
                            Some(request) => {
                                if request.word as u32 == wire::op::WATCH {
                                    self.clients[i].watching = true;
                                }
                                self.service.handle(Authority::Change, &request)
                            }
                            None => Message::reply(wire::status::INVALID, 0, ""),
                        };
                        if sys::channel_write(raw, &reply.encode(), &[]).is_err() {
                            gone.push(i);
                            break;
                        }
                    }
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => {
                        gone.push(i);
                        break;
                    }
                }
            }
        }
        for i in gone.into_iter().rev() {
            self.clients.remove(i);
        }
        if !self.clients.is_empty() {
            self.bind();
        }
        self.tell();
        self.save();
    }
    /// Tells the watchers what changed.
    fn tell(&mut self) {
        for event in core::mem::take(&mut self.service.events) {
            let bytes = Message::event(&event).encode();
            for client in self.clients.iter().filter(|c| c.watching) {
                // A watcher too slow to read misses a change, and reads it at its next Describe.
                let _ = sys::channel_write(client.endpoint.as_handle().as_raw(), &bytes, &[]);
            }
        }
    }
    /// Reads the audio service's answers. One that refused, or no answer at all, has the volume sent again.
    fn audio(&mut self) {
        let Some(volume) = self.service.owners.volume else { return };
        let mut bytes = [0u8; MESSAGE_BYTES];
        loop {
            let n = match sys::channel_read(volume, &mut bytes, &mut [], 0) {
                Ok((n, _)) => n,
                Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                Err(_) => {
                    // The audio service lets go when the speakers can't be used: no volume to set.
                    println!("settingsd: the audio service closed its control");
                    let _ = sys::close(volume);
                    self.service.owners.volume = None;
                    self.retry.retain(|o| *o != Owner::Audio);
                    break;
                }
            };
            if n == MESSAGE_BYTES && u32::from_le_bytes(bytes[..4].try_into().unwrap()) == VERSION {
                let status = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
                if status != 0 && !self.retry.contains(&Owner::Audio) {
                    self.retry.push(Owner::Audio);
                } else if status == 0 {
                    self.retry.retain(|o| *o != Owner::Audio);
                }
            }
        }
    }
    /// Tries again what didn't work: the store, owners that refused, Wi-Fi, and powerd's word on a battery.
    fn later(&mut self) {
        let now = sys::clock();
        if now < self.next_retry {
            return;
        }
        self.next_retry = sys::after_ms(RETRY_MS);
        if !self.loaded {
            self.load();
            if self.loaded {
                for owner in [Owner::Window, Owner::Audio, Owner::Display, Owner::Power] {
                    self.give(owner);
                }
            }
        } else if !self.service.keeper.settings.imported() {
            self.import();
            self.save();
        }
        if self.service.owners.connect_wifi() {
            // A new connection is a Wi-Fi service that has started, or started again: its radio as saved.
            self.give(Owner::Wifi);
        }
        if !self.battery_known {
            self.battery_known = self.service.owners.read_battery();
            if self.battery_known && self.service.owners.battery {
                let value = self.service.keeper.value_of("display-off-battery").unwrap_or_default();
                self.service.events.push(format!("display-off-battery {value}"));
            }
        }
        for owner in core::mem::take(&mut self.retry) {
            self.give(owner);
        }
        self.tell();
    }
    fn give(&mut self, owner: Owner) {
        let every = owner == Owner::Window;
        if !self.service.apply_all(owner, every) && !self.retry.contains(&owner) {
            self.retry.push(owner);
        }
    }
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("settingsd bootstrap");
    let _ = sys::close(bootstrap);
    let mut run = dross_rt::service::Service::from(&b);
    let resumed = run.start() > 1;
    let _ = run.handoff();
    let client = |handle: Handle| {
        // SAFETY: a bootstrap handle, which only this uses.
        let handle = unsafe { OwnedHandle::from_raw(handle) };
        if resumed { directory::Client::resumed(handle) } else { directory::Client::new(handle) }
    };
    let notify = sys::notify_create().expect("notification");
    // A run before this one may have left an answer on its broker view, to a request it didn't live to read. Taken as
    // this run's, it would end the view, and the store with it.
    if resumed && let Some(view) = b.handle("services") {
        let until = sys::after_ms(2500);
        loop {
            let mut bytes = [0u8; 512];
            let mut handles = [Handle(0); 4];
            match sys::channel_read(view, &mut bytes, &mut handles, until) {
                Ok((_, count)) => handles[..count].iter().for_each(|handle| {
                    let _ = sys::close(*handle);
                }),
                Err(_) => break,
            }
        }
    }
    let mut native = Native {
        window: b.handle("window"),
        volume: b.handle("volume"),
        next_volume: 0,
        brightness: b.handle("display-brightness"),
        power: b.handle("power-display"),
        battery: false,
        view: b.handle("services").map(client),
        wifi: None,
    };
    let reported = native.read_brightness();
    let boot = |name: &str| b.value(name).map(String::from);
    let mut keeper = Keeper::new(Settings::default(), Permissions::default(), boot);
    if let Some(percent) = reported {
        keeper.report("brightness", &format!("{percent}"));
    }
    let mut d = Settingsd {
        service: Service::new(keeper, native),
        loaded: false,
        provider: None,
        clients: Vec::new(),
        notify,
        retry: Vec::new(),
        next_retry: 0,
        battery_known: false,
    };
    // A store on a disk that's still coming up gets a little while before the owners hear the defaults.
    let until = sys::after_ms(10_000);
    loop {
        d.load();
        if d.loaded || sys::clock() >= until || d.service.owners.view.is_none() {
            break;
        }
        let _ = sys::notify_wait(notify, sys::after_ms(500));
    }
    // Wi-Fi after the store: a request to a busy provider must not keep the store from being read.
    d.service.owners.connect_wifi();
    d.battery_known = d.service.owners.read_battery();
    for owner in [Owner::Window, Owner::Audio, Owner::Display, Owner::Power, Owner::Wifi] {
        d.give(owner);
    }
    d.next_retry = sys::after_ms(RETRY_MS);
    // Registered last, so a client never sees the defaults before the saved values have gone to their owners.
    if let Some(admin) = b.handle("admin") {
        let mut admin = client(admin);
        if let Ok((ours, theirs)) = Channel::pair() {
            match admin.register(SERVICE, schema::PROTOCOL_SETTINGS, directory::ENDPOINT_RIGHTS, theirs.into_untyped(), soon(10_000)) {
                Ok(_) => {
                    let ours = ours.into_untyped();
                    let _ = sys::channel_bind(ours.as_handle().as_raw(), notify, 1 << PROVIDER_BIT);
                    d.provider = Some(ours);
                }
                Err(error) => println!("settingsd: the broker refused {SERVICE}: {error:?}"),
            }
        }
        // The admin connection stays open for as long as the service exists.
        core::mem::forget(admin);
    }
    if let Some(volume) = d.service.owners.volume {
        let _ = sys::channel_bind(volume, notify, 1 << AUDIO_BIT);
    }
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, notify, 1 << STOP_BIT);
    }
    println!(
        "settingsd: serving{}{}",
        if d.loaded { "" } else { ", without a store" },
        if resumed { format!(", run {}", run.start()) } else { String::new() }
    );
    let credential_channel = b.handle("window").filter(|c| sys::channel_bind(*c,notify,1 << 3).is_ok());
    let mut credential_gate = credential::Gate::default();
    loop {
        if run.stop_requested() {
            d.save();
            let _ = run.stopped(&[], &[]);
            return 0;
        }
        if let Some(channel) = credential_channel { credential_gate.poll(channel, &mut d.service.owners.view); }
        d.accept();
        d.serve();
        d.audio();
        d.later();
        let _ = sys::notify_wait(notify, d.next_retry);
    }
}
