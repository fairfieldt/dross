//! oscar-rag: a newsreader for qoi, native on dross.
//!
//! Grants: `window` (the window server), `network` and `resolver` (TCP and names),
//! `ca` (PEM roots to trust: with them TLS 1.3 and only those roots, without them plain
//! HTTP),
//! `epoch` (Unix time at boot: without it no certificate can be checked and no row says
//! an age), `files` (where settings and read state are kept), `rag` (qoi as `HOST` or
//! `HOST:PORT`; port 443 with `ca`, 80 without), `rag-at` (`ADDRESS:PORT` to connect to
//! instead of what `rag` names, which is still what's verified), `width`, `height`,
//! `locale`, and the fonts as `file/NAME`.
//!
//! It asks for a name and opens a TCP connection to what it resolves to, as every other
//! program does. It used to go through a SOCKS5 proxy the launcher named, because names
//! didn't reach the tailnet without it; Tailscale is a link now and they do, so that is
//! gone — and a Rag that isn't given `proxy` works on an image that still passes it.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{self as files},
    sync::channel,
    sys,
};
use oscar_http::native::NativeNetwork;
use oscar_intl::Intl;
use oscar_rag::{
    App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, WIDTH,
    net::{Client, Net},
    store,
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_ui::{AnyWindow, Event, Ui, UiOptions};
use oscar_ui_native::{Waker, WindowBackend, preferences};

/// The program's own files (2.6). What it remembers goes in them; with no `files` grant
/// there is nowhere to put it, and it lasts for the session (1.11).
struct Keeping {
    at: Option<files::Directory>,
}

impl Keeping {
    /// The files directory, if the launcher gave one. One that can't be talked to is the
    /// same as none: there is nowhere to keep anything.
    fn open(b: &Bootstrap) -> Self {
        Self {
            at: b.handle("files").and_then(|handle| {
                // SAFETY: the bootstrap gave this one handle to this program.
                files::Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok()
            }),
        }
    }

    /// What's in one of its files, if it can be read. A file that isn't there, or that
    /// can't be opened, says the same thing as a first run (2.6).
    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let mut file = self
            .at
            .as_mut()?
            .open(&at(name), files::open_flags::READ, soon())
            .ok()?;
        // What a settings file can be, at most. The read state is bounded by the posts it
        // keeps (2.6); this is room for every one of them said at its longest.
        file.read_to_end(1 << 20, soon()).ok()
    }

    /// Writes one whole, to a name beside the real one, and renames it (2.6). A file
    /// that was only half-written is a file the next run reads as broken, and a broken
    /// file is one that gets ignored: nothing must ever be half-there.
    fn write(&mut self, name: &str, bytes: &[u8]) {
        let Some(dir) = self.at.as_mut() else {
            return;
        };
        // The folder is made the first time anything is kept, and already being there is
        // not a reason to stop.
        let _ = dir.create_directory(store::DIR, soon());
        let temp = format!("{}/{}.tmp", store::DIR, name);
        let flags =
            files::open_flags::CREATE | files::open_flags::TRUNCATE | files::open_flags::WRITE;
        let Ok(mut file) = dir.open(&temp, flags, soon()) else {
            return;
        };
        if file.write_all(0, bytes, soon()).is_err() {
            return;
        }
        // Saying the bytes are there is what the rename is for.
        let _ = file.sync(soon());
        let _ = dir.rename(&temp, &at(name), soon());
    }
}

/// Where one of the program's files is, under its own folder (2.6).
fn at(name: &str) -> String {
    format!("{}/{}", store::DIR, name)
}

/// A moment to wait for the file service. It is a disk; nothing else in the program
/// depends on how long it takes (2.6).
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(10))
}

/// Unix time at boot, from `epoch`. Nothing is said about age without it (2.5).
static BOOT_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Seconds since 1970, once the machine has been told.
fn unix() -> Option<u64> {
    let boot = BOOT_EPOCH.load(Ordering::Relaxed);
    (boot != 0).then(|| boot + sys::clock() / 1_000_000_000)
}

/// The same, for the rows that say how old a post is (1.5).
fn now() -> Option<i64> {
    unix().map(|at| at as i64)
}

/// What a memory object holds, for the roots to trust.
fn read_text(memory: Handle) -> Option<Vec<u8>> {
    let size = sys::mem_size(memory).ok()?;
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped readable just above, and unmapped after this copy.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(at, size);
    Some(bytes)
}

/// Where qoi is, with the port the value left out: 443 with certificates, 80 without (2.5).
fn address(value: &str, tls: bool) -> String {
    let named = value
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()));
    if named {
        return value.to_string();
    }
    format!("{value}:{}", if tls { 443 } else { 80 })
}

/// Talking to qoi: TLS only with certificates to trust, and then only those (2.5). The
/// address is connected to as it is: names go to the resolver and the socket is plain TCP,
/// which is what a Tailscale-as-link host expects (2.4).
fn connector(b: &Bootstrap, network: &NativeNetwork) -> MaybeTls<NativeNetwork> {
    let inner = network.clone();
    match b
        .handle("ca")
        .and_then(read_text)
        .and_then(|pem| oscar_tls::config(&pem, unix).ok())
    {
        Some(config) => MaybeTls::Tls(TlsConnector {
            inner,
            config,
            peer: b.value("rag-at").map(String::from),
        }),
        None => MaybeTls::Plain(inner),
    }
}

dross_rt::main!(main);
/// The line the network thread keeps for one exchange (2.4).
fn note(line: &str) {
    println!("{line}");
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("rag bootstrap");
    let _ = sys::close(bootstrap);
    let Some(window) = b.handle("window") else {
        println!("rag: no window server");
        return 1;
    };
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("rag: no fonts: pass them as file/NAME");
        return 1;
    }
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    // What was asked for and what came back. This line used to be a fixed sentence about
    // the window server refusing the window, and that cost two measurement slots on hallow:
    // a GPU that had gone away, a window wider than a scaled screen, and a surface this
    // client wouldn't map (before 290998784, which takes surfaces in 16 KiB granules) all
    // printed the same words, so the log said nothing about which of them had happened.
    let backend = match WindowBackend::open(window, width, height, "Rag") {
        Ok(at) => at,
        Err(why) => {
            println!("rag: no window {width}x{height}: {why:?}");
            return 1;
        }
    };
    let waker: Waker = backend.waker();
    let mut ui = match Ui::open(
        backend,
        UiOptions {
            width,
            height,
            scale: 1,
            text,
            intl,
        },
    ) {
        Ok(at) => at,
        Err(why) => {
            println!("rag: no UI in a {width}x{height} window: {why:?}");
            return 1;
        }
    };
    // The desktop layout stops being readable below 640x420, so that is what it offers to
    // be shrunk to (1.3). The window server refuses a minimum bigger than the window
    // (`core/src/server.rs`: a `SetResizable` over the front is a Geometry fault), and the
    // window is smaller than what was asked for by whatever the shell keeps for itself, so
    // a program can't offer a minimum it hasn't been given room for. A window that small is
    // a small one: it keeps the size it was given and asks for nothing (1.13). A phone
    // changes size by rotating, which is not something a minimum governs.
    if width >= MIN_WIDTH && height >= MIN_HEIGHT {
        let _ = ui.set_resizable(MIN_WIDTH, MIN_HEIGHT);
    }
    BOOT_EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);

    let mut app = App::build(&mut ui, width, height);
    app.set_clock(now());
    // What the last run left, if there is somewhere to have left it (2.6).
    let mut keep = Keeping::open(&b);
    let said = keep.read(store::SETTINGS).unwrap_or_default();
    let mut settings = store::Settings::parse(&said);
    // Where qoi is (1.11): what the last run's Server dialog settled on is what this one
    // asks at, and what the launcher passed as `rag` is what it falls back to. With
    // neither the window asks, before anything else, where to ask; with either it opens
    // the groups. The port is the one the address implies: 443 with certificates to
    // trust, 80 without.
    let tls = b.handle("ca").is_some();
    if settings.server.is_none() {
        settings.server = b.value("rag").filter(|at| !at.is_empty()).map(String::from);
    }
    let read = keep.read(store::READ).unwrap_or_default();
    let drafts = keep.read(store::DRAFTS).unwrap_or_default();
    app.restore(&mut ui, &settings);
    // The read state is the model's own; it is given to it once, before anything asks (2.6).
    if let Ok(text) = core::str::from_utf8(&read) {
        app.load_read(text);
    }
    // What was being written when the program was last closed comes back with the
    // window that was writing it (1.8, 2.6).
    if let Ok(text) = core::str::from_utf8(&drafts) {
        app.load_drafts(text);
    }
    // Where to ask, from the above; what is already on its way keeps the address it was
    // asked at (1.11).
    let where_ = settings
        .server
        .as_deref()
        .map(|at| address(at, tls))
        .unwrap_or_default();
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let mut client = Client::new(connector(&b, &network), where_);
    // One line per exchange: what was asked, what came back, how much, how long (2.4).
    // Nothing else here writes to the log, and none of these lines carries a title, a
    // name, a body or the query of an address.
    client.log = Some(note);
    let (replies, arrivals) = channel();
    let net = Net::start(client, move |reply| {
        let _ = replies.send(reply);
        waker.wake();
    });

    app.start();
    send(&mut app, &net);
    let _ = ui.frame();
    println!("rag: ready");
    // What the person is reading, and when it was last written down (2.6).
    let mut next_save = 0;
    // A picture a person clicked is a window of its own, and stays open beside this one (1.7).
    let mut picture: Option<Ui<WindowBackend>> = None;
    // So is the list of keys (1.9).
    let mut keys: Option<Ui<WindowBackend>> = None;
    // And a reply window per thing being answered: several at once is the point (1.8).
    let mut replies: Vec<(String, Ui<WindowBackend>)> = Vec::new();
    let mut waiter = AnyWindow::new();
    loop {
        // Which window is which is said by where it is in this list, so it is worked out
        // each time rather than remembered: a window that isn't open isn't in it.
        let mut open: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(3 + replies.len());
        open.push(&mut ui);
        let at_picture = open.len();
        open.extend(picture.as_mut());
        let at_keys = open.len();
        open.extend(keys.as_mut());
        let at_replies = open.len();
        open.extend(replies.iter_mut().map(|(_, window)| window));
        let (from, event) = match waiter.wait(&mut open, sys::clock() + 50_000_000) {
            Ok(answer) => answer,
            // A window that's gone is one the person closed; the program is told, and
            // forgets it, which is what ends it.
            // The main window's error is the end of the program; any other window's is
            // one the person closed.
            Err((0, why)) => {
                println!("rag: lost the window server: {why:?}");
                return 1;
            }
            Err((at, _)) => (at, Event::CloseRequested),
        };
        drop(open);
        if event == Event::Woken {
            let mut came = false;
            for reply in arrivals.try_iter() {
                app.news(&mut ui, reply);
                came = true;
            }
            // What came is what the other windows have been waiting to say (1.7, 1.8).
            if came {
                if let Some(window) = picture.as_mut() {
                    app.picture_refresh(window);
                }
                for (parent, window) in replies.iter_mut() {
                    let parent = parent.clone();
                    app.reply_refresh(&parent, window);
                }
            }
        } else if picture.is_some() && from == at_picture {
            if let Some(window) = picture.as_mut() {
                app.picture_event(window, event);
            }
        } else if keys.is_some() && from == at_keys {
            if let Some(window) = keys.as_mut() {
                app.keys_event(window, event);
            }
        } else if from >= at_replies {
            // Which reply it is, is which window it came from (1.8).
            let here = from - at_replies;
            let Some((parent, window)) = replies.get_mut(here) else {
                continue;
            };
            let parent = parent.clone();
            app.reply_event(&parent, window, event);
        } else if event == Event::CloseRequested {
            app.closed = true;
        } else {
            app.handle(&mut ui, event);
        }
        // Opening and closing the other windows is the driver's, because they're windows.
        if let Some((parent, quote)) = app.take_reply() {
            if let Some(window) = app.show_reply(&mut ui, &parent, &quote) {
                replies.push((parent.id.clone(), window));
            }
        }
        for at in app.take_close_replies() {
            replies.retain(|(parent, _)| *parent != at);
        }
        // What was written and not sent is kept when its window is closed (1.8, 2.6).
        if let Some(text) = app.save_drafts() {
            keep.write(store::DRAFTS, text.as_bytes());
            app.drafts_saved();
        }
        if let Some(at) = app.take_picture() {
            picture = app.open_picture(&mut ui, at);
        }
        if app.take_close_picture() {
            picture = None;
        }
        if app.take_keys() {
            keys = app.show_keys(&mut ui);
        }
        if app.take_close_keys() {
            keys = None;
        }
        send(&mut app, &net);
        // Where to ask from now on, if the person named another server (1.11). What is
        // already on its way keeps the address it was asked at.
        if let Some(Some(where_)) = app.take_address() {
            net.set_address(where_);
        }
        // What has been read is written at most every 10 seconds while it keeps changing,
        // and again on the way out (2.6).
        if app.closed || next_save <= sys::clock() {
            save(&mut app, &mut keep, &mut next_save);
        }
        if app.closed {
            break;
        }
    }
    println!("rag: closed");
    // Where the window was, and how it was set, is what the next run starts from (2.6).
    let settings = app.settings(&mut ui);
    keep.write(store::SETTINGS, &settings.bytes());
    // The thread stops when this goes, and nothing is left waiting for an answer.
    drop(net);
    0
}

/// What has been read, written down if there's anything new to say (2.6). The next
/// chance to is 10 seconds away from this one, whether or not this one had anything.
fn save(app: &mut App, keep: &mut Keeping, next: &mut u64) {
    let Some(text) = app.save_read() else {
        return;
    };
    keep.write(store::READ, text.as_bytes());
    app.read_saved();
    *next = sys::clock() + 10_000_000_000;
}

/// What the window has decided to ask, to the thread that asks it.
fn send(app: &mut App, net: &Net) {
    for job in app.take_jobs() {
        net.ask(job);
    }
}
