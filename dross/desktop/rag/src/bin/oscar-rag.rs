//! oscar-rag: a newsreader for qoi, native on dross.
//!
//! Grants: `window` (the window server), `network` and `resolver` (TCP and names),
//! `ca` (PEM roots to trust: with them TLS 1.3 and only those roots, without them plain
//! HTTP), `proxy` (a SOCKS5 `ADDRESS:PORT` to connect through, which resolves names),
//! `epoch` (Unix time at boot: without it no certificate can be checked and no row says
//! an age), `files` (where settings and read state are kept), `rag` (qoi as `HOST` or
//! `HOST:PORT`; port 443 with `ca`, 80 without), `rag-at` (`ADDRESS:PORT` to connect to
//! instead of what `rag` names, which is still what's verified), `width`, `height`,
//! `locale`, and the fonts as `file/NAME`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sync::channel, sys};
use oscar_http::{native::NativeNetwork, socks::Socks5};
use oscar_intl::Intl;
use oscar_rag::{
    App, HEIGHT, MIN_HEIGHT, MIN_WIDTH, WIDTH,
    net::{Client, Net},
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_ui::{AnyWindow, Event, Ui, UiOptions};
use oscar_ui_native::{Waker, WindowBackend, preferences};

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

/// Talking to qoi: TLS only with certificates to trust, and then only those (2.5).
fn connector(b: &Bootstrap, network: &NativeNetwork) -> MaybeTls<Socks5<NativeNetwork>> {
    let inner = Socks5 {
        inner: network.clone(),
        proxy: b.value("proxy").map(String::from),
    };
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
    let Ok(backend) = WindowBackend::open(window, width, height, "Rag") else {
        println!("rag: the window server refused the window");
        return 1;
    };
    let waker: Waker = backend.waker();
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
        println!("rag: can't open the window");
        return 1;
    };
    let _ = ui.set_resizable(MIN_WIDTH, MIN_HEIGHT);
    BOOT_EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);

    let mut app = App::build(&mut ui, height);
    app.set_clock(now());
    // Where qoi is, if the launcher knows. Without it every ask says what it couldn't
    // reach, and File > Server is where a person puts it (1.11).
    let tls = b.handle("ca").is_some();
    let where_ = b
        .value("rag")
        .filter(|at| !at.is_empty())
        .map(|at| address(at, tls))
        .unwrap_or_default();
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let client = Client::new(connector(&b, &network), where_);
    let (replies, arrivals) = channel();
    let net = Net::start(client, move |reply| {
        let _ = replies.send(reply);
        waker.wake();
    });

    app.start();
    send(&mut app, &net);
    let _ = ui.frame();
    println!("rag: ready");
    // A picture a person clicked is a window of its own, and stays open beside this one (1.7).
    let mut picture: Option<Ui<WindowBackend>> = None;
    // So is the list of keys (1.9).
    let mut keys: Option<Ui<WindowBackend>> = None;
    let mut waiter = AnyWindow::new();
    loop {
        // Which window is which is said by where it is in this list, so it is worked out
        // each time rather than remembered: a window that isn't open isn't in it.
        let mut open: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(3);
        open.push(&mut ui);
        let at_picture = open.len();
        open.extend(picture.as_mut());
        let at_keys = open.len();
        open.extend(keys.as_mut());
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
            // What came is what the picture window has been waiting to show (1.7).
            if came {
                if let Some(window) = picture.as_mut() {
                    app.picture_refresh(window);
                }
            }
        } else if from == at_picture {
            if let Some(window) = picture.as_mut() {
                app.picture_event(window, event);
            }
        } else if from == at_keys {
            if let Some(window) = keys.as_mut() {
                app.keys_event(window, event);
            }
        } else if event == Event::CloseRequested {
            app.closed = true;
        } else {
            app.handle(&mut ui, event);
        }
        // Opening and closing the other windows is the driver's, because they're windows.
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
        if app.closed {
            break;
        }
    }
    println!("rag: closed");
    // The thread stops when this goes, and nothing is left waiting for an answer.
    drop(net);
    0
}

/// What the window has decided to ask, to the thread that asks it.
fn send(app: &mut App, net: &Net) {
    for job in app.take_jobs() {
        net.ask(job);
    }
}
