//! An interactive OpenStreetMap client. One visible tile is in flight at a time; its DNS,
//! TLS, cache I/O and decoding run off the UI thread, so the user can pan or close immediately.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::Deadline,
    owned::OwnedHandle,
    protocol::filesystem::{Directory, open_flags},
    sync, sys, thread,
};
use oscar_desktop::canvas::Canvas;
use oscar_http::{Connector, Request, Timeouts, native::NativeNetwork, socks::Socks5};
use oscar_maps::{MAX_ZOOM, Map, Tile, m};
use oscar_ui::{
    Event, Ui, UiOptions,
    widgets::{Button, Column, Label, Row},
};
use oscar_ui_native::{WindowBackend, preferences};

const LIMIT: usize = 256 << 10;
const WEEK: u64 = 604800;
const SERVER: &str = "tile.openstreetmap.org:443";
const AGENT: &str = "OscarMaps/0.1 (+https://github.com/fairfieldt/dross)";
static EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let epoch = EPOCH.load(Ordering::Relaxed);
    (epoch != 0).then(|| epoch + sys::clock() / 1_000_000_000)
}
fn deadline() -> Deadline {
    Deadline::from_now(dross_rt::deadline::Duration::from_secs(4))
}
fn canvas(bytes: &[u8]) -> Option<Canvas> {
    // Check the PNG's original dimensions before invoking any allocator in the decoder.
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(16..24)? != [0, 0, 1, 0, 0, 0, 1, 0] {
        return None;
    }
    let picture = oscar_image::decode(bytes, 256, 256)?;
    let mut canvas = Canvas::new(256, 256).ok()?;
    canvas.pixels_mut().copy_from_slice(picture.pixels());
    Some(canvas)
}
struct Entry {
    expires: u64,
    etag: String,
    png: Vec<u8>,
}
impl Entry {
    fn load(files: &mut Directory, name: &str) -> Option<Self> {
        let mut bytes = files
            .open(name, open_flags::READ, deadline())
            .ok()?
            .read_to_end(LIMIT + 266, deadline())
            .ok()?;
        let expires = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
        let n = u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?) as usize;
        if n > 256 {
            return None;
        }
        let etag = core::str::from_utf8(bytes.get(10..10 + n)?).ok()?;
        if !etag.bytes().all(|b| (32..127).contains(&b)) {
            return None;
        }
        let etag = String::from(etag);
        Some(Self {
            expires,
            etag,
            png: bytes.split_off(10 + n),
        })
    }
    fn store(&self, files: &mut Directory, name: &str) -> bool {
        let pending = format!(".{name}.{}.tmp", sys::clock());
        let saved = (|| {
            let mut file = files
                .open(
                    &pending,
                    open_flags::CREATE | open_flags::WRITE | open_flags::EXCLUSIVE,
                    deadline(),
                )
                .ok()?;
            let mut head = self.expires.to_le_bytes().to_vec();
            head.extend_from_slice(&(self.etag.len() as u16).to_le_bytes());
            head.extend_from_slice(self.etag.as_bytes());
            file.write_all(0, &head, deadline()).ok()?;
            file.write_all(head.len() as u64, &self.png, deadline())
                .ok()?;
            file.sync(deadline()).ok()?;
            drop(file);
            files.rename(&pending, name, deadline()).ok()
        })();
        if saved.is_none() {
            let _ = files.remove(&pending, deadline());
        }
        saved.is_some()
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Storage,
    Offline,
    Tile,
    Backoff,
}
fn load<C: Connector>(
    files: &mut Directory,
    connector: Option<&mut C>,
    tile: Tile,
) -> Result<Canvas, Failure> {
    let name = format!("{}-{}-{}.tile", tile.zoom, tile.x, tile.y);
    let cached = Entry::load(files, &name);
    let time = now().unwrap_or(0);
    if let Some(cached) = &cached
        && cached.expires > time
        && let Some(image) = canvas(&cached.png)
    {
        return Ok(image);
    }
    let fallback = || cached.as_ref().and_then(|e| canvas(&e.png));
    let Some(connector) = connector else {
        return fallback().ok_or(Failure::Offline);
    };
    let path = format!("/{}/{}/{}.png", tile.zoom, tile.x, tile.y);
    let mut headers = alloc::vec![("User-Agent", AGENT), ("Accept", "image/png")];
    if let Some(e) = &cached
        && !e.etag.is_empty()
    {
        headers.push(("If-None-Match", e.etag.as_str()));
    }
    let req = Request {
        method: "GET",
        path: &path,
        headers: &headers,
        body: None,
    };
    let timeout = Duration::from_secs(8);
    let Ok(mut response) = oscar_http::send(
        connector,
        SERVER,
        &req,
        Timeouts {
            connect: timeout,
            read: timeout,
            write: timeout,
        },
    ) else {
        return fallback().ok_or(Failure::Offline);
    };
    let (tag, age, no_store) = response.cache_policy();
    let tag = tag.map(String::from);
    let expires = time.saturating_add(age.unwrap_or(WEEK));
    let entry = match response.status() {
        304 => {
            let mut entry = cached.ok_or(Failure::Tile)?;
            entry.expires = expires;
            if let Some(tag) = tag {
                entry.etag = tag;
            }
            entry
        }
        200 => Entry {
            expires,
            etag: tag.unwrap_or_default(),
            png: response.read_to_end(LIMIT).map_err(|_| Failure::Tile)?,
        },
        429 | 503 => return Err(Failure::Backoff),
        _ => return fallback().ok_or(Failure::Tile),
    };
    let image = canvas(&entry.png).ok_or(Failure::Tile)?;
    if no_store {
        let _ = files.remove(&name, deadline());
    } else if !entry.store(files, &name) {
        return Err(Failure::Storage);
    }
    Ok(image)
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let Ok(b) = Bootstrap::read(bootstrap) else {
        return 1;
    };
    let _ = sys::close(bootstrap);
    let (width, height) = (
        b.value_u64("width").unwrap_or(640) as u32,
        b.value_u64("height").unwrap_or(480) as u32,
    );
    let mut text = oscar_text::TextSystem::new(4 << 20);
    let _ = oscar_text_native::register_fonts(&mut text, &b);
    let tags = preferences(&b);
    let intl = oscar_intl::Intl::new(&tags.iter().map(String::as_str).collect::<Vec<_>>());
    let Some(window) = b.handle("window") else {
        return 1;
    };
    let Ok(backend) = WindowBackend::open(window, width, height, &intl.format(&m::title())) else {
        return 1;
    };
    let waker = backend.waker();
    let Ok(mut ui) = Ui::open(
        backend,
        UiOptions {
            width,
            height,
            scale: 1,
            text,
            intl,
        },
    ) else {
        return 1;
    };
    let _ = ui.set_resizable(280, 220);
    let body = ui.add(ui.root(), Column::new().padding(4).gap(2));
    ui.set_flex(body, 1);
    let map = ui.add(body, Map::default());
    ui.set_flex(map, 1);
    let row = ui.add(body, Row::new().gap(4));
    let minus = ui.add(row, Button::new(m::zoom_out()));
    let plus = ui.add(row, Button::new(m::zoom_in()));
    let retry = ui.add(row, Button::new(m::retry()));
    for button in [minus, plus, retry] {
        ui.set_min_size(button, 68, 44);
    }
    ui.set_visible(retry, false);
    let status = ui.add(body, Label::new(m::loading()));
    ui.add(body, Label::new(m::credit()));
    ui.add(body, Label::new(m::licence()));
    ui.focus(map);
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let mut connector = oscar_resources::client::ca_roots(&b)
        .and_then(|bytes| oscar_tls::config(bytes, now).ok())
        .map(|config| oscar_tls::TlsConnector {
            inner: Socks5 {
                inner: network,
                proxy: b.value("proxy").map(String::from),
            },
            config,
            peer: None,
        });
    let dir = b.handle("files").and_then(|h| {
        // The launcher's Maps folder belongs to this program.
        Directory::new(unsafe { OwnedHandle::from_raw(h) }).ok()
    });
    let (send, recv) = sync::channel::<Tile>();
    let (done, answers) = sync::channel();
    if thread::spawn_with(
        thread::Options {
            stack_bytes: 1 << 20,
            ..Default::default()
        },
        move || {
            let mut cache = dir.and_then(|mut d| {
                let _ = d.create_directory(".tiles", deadline());
                d.open_directory(".tiles", true, deadline()).ok()
            });
            for tile in recv.iter() {
                let result = match cache.as_mut() {
                    Some(dir) => load(dir, connector.as_mut(), tile),
                    None => Err(Failure::Storage),
                };
                if done.send((tile, result)).is_err() {
                    break;
                }
                waker.wake();
            }
        },
    )
    .map(|h| h.detach())
    .is_err()
    {
        return 1;
    }
    let mut busy = false;
    let mut failed = BTreeSet::new();
    let mut last = None;
    let mut backoff_until = 0;
    let mut shown = None;
    loop {
        if ui.frame().is_err() {
            break;
        }
        for (id, result) in answers.try_iter() {
            busy = false;
            match result {
                Ok(tile) => {
                    ui.update_in_place(map, |m, cx| {
                        m.install(id, tile);
                        cx.repaint();
                    });
                }
                Err(why) => {
                    failed.insert(id);
                    last = Some(why);
                    if why == Failure::Backoff {
                        backoff_until = sys::after_ms(60000);
                    }
                }
            }
        }
        let model = ui.get(map).unwrap();
        let missing = model.missing();
        let level = model.level();
        failed.retain(|id| missing.contains(id));
        if failed.is_empty() {
            last = None;
        }
        if !busy
            && sys::clock() >= backoff_until
            && let Some(id) = missing.iter().find(|id| !failed.contains(id))
        {
            busy = send.send(*id).is_ok();
        }
        let state = (last, busy, level);
        if shown != Some(state) {
            ui.update(status, |label, _| match state {
                (Some(Failure::Storage), _, _) => label.set_message(m::no_storage()),
                (Some(Failure::Offline), _, _) => label.set_message(m::no_network()),
                (Some(_), _, _) => label.set_message(m::unavailable()),
                (None, true, _) => label.set_message(m::loading()),
                _ => label.set_plain(""),
            });
            ui.set_visible(retry, last.is_some());
            ui.set_enabled(minus, level > 0);
            ui.set_enabled(plus, level < MAX_ZOOM);
            shown = Some(state);
        }
        let wait = if backoff_until > sys::clock() {
            backoff_until
        } else {
            u64::MAX
        };
        match ui.wait(wait) {
            Ok(Event::CloseRequested) | Err(_) => break,
            Ok(Event::Activated(id)) if id == minus || id == plus => {
                ui.update(map, |m, _| m.zoom(if id == plus { 1 } else { -1 }, None));
            }
            Ok(Event::Activated(id)) if id == retry => {
                failed.clear();
                last = None;
            }
            _ => {}
        }
    }
    0
}
