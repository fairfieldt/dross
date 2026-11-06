//! oscar-webb3: a native program on dross. Bootstrap: `window`, `network` and `resolver` (the network service),
//! `key` (a memory object holding the device key), `ca` (one holding PEM certificates to trust, for TLS), fonts as
//! `file/NAME`, values `webb3` (the server, HOST:PORT), `webb3-at` (with TLS, where to connect if not HOST; the server must
//! still prove it is HOST), `epoch` (the time at boot, for checking certificates), `open` (a task's number, to open once
//! the list comes), `width`, `height`, `locale`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sync::channel, sys};
use oscar_http::native::NativeNetwork;
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_webb3::{App, HEIGHT, Net, News, WIDTH, http::Client, m};

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    sys::random(&mut bytes).expect("random bytes");
    bytes
}

/// What a memory object holds, up to the padding of a boot module, which is whole pages.
fn read_text(memory: Handle) -> Option<String> {
    let size = sys::mem_size(memory).ok()?;
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped readable for `size` bytes just now, and unmapped after this copy.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(at, size);
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty()).then(|| text.to_string())
}

/// Seconds since 1970 when the machine booted, from `epoch`. No clock is set until it's known.
static BOOT_EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let boot = BOOT_EPOCH.load(Ordering::Relaxed);
    (boot != 0).then(|| boot + sys::clock() / 1_000_000_000)
}
/// The same in milliseconds, for the window, once `now` works.
fn now_ms() -> i64 {
    (BOOT_EPOCH.load(Ordering::Relaxed) * 1000 + sys::clock() / 1_000_000) as i64
}

/// TLS if the program was given certificates to trust. Certificates that can't be read mean no connections.
fn connector(b: &Bootstrap) -> Result<MaybeTls<NativeNetwork>, String> {
    let inner = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let Some(ca) = b.handle("ca") else { return Ok(MaybeTls::Plain(inner)) };
    let roots = read_text(ca).ok_or(String::from("no certificates"))?;
    let peer = b.value("webb3-at").map(String::from);
    Ok(MaybeTls::Tls(TlsConnector { inner, config: oscar_tls::config(roots.as_bytes(), now)?, peer }))
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("webb3 bootstrap");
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
    let waker = backend.waker();
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = App::build(&mut ui, random);
    BOOT_EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    if now().is_some() {
        app.set_clock(now_ms);
    }
    let _ = ui.set_resizable(oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    let key = b.handle("key").and_then(read_text).unwrap_or_default();
    let address = b.value("webb3").map(String::from).unwrap_or_default();
    let mut net = None;
    let connector = connector(&b);
    let mut open = b.value_u64("open");
    if key.is_empty() || address.is_empty() {
        app.say(&mut ui, m::no_key());
    } else if let Err(why) = connector {
        println!("webb3: {why}");
        app.say(&mut ui, m::no_certificates());
    } else if let Ok(connector) = connector {
        let (news, arrivals) = channel();
        net = Some((
            Net::start(Client { connector, address, key }, move |item| {
                let _ = news.send(item);
                waker.wake();
            }),
            arrivals,
        ));
    }
    loop {
        if let Some((net, _)) = &mut net {
            for request in app.take_requests() {
                net.request(request);
            }
        }
        if app.closed {
            return 0;
        }
        let event = match ui.wait(app.wake_at()) {
            Ok(event) => event,
            Err(e) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        match event {
            Event::Woken => {
                if let Some((_, arrivals)) = &net {
                    let news: Vec<_> = arrivals.try_iter().collect();
                    for item in news {
                        // How the connection is doing, for the log: counts and errors, not what the tasks say.
                        match &item {
                            News::Lists { sessions, machines, .. } => {
                                println!("webb3: {} tasks, {} machines", sessions.len(), machines.len());
                            }
                            News::Page { page, .. } => println!("webb3: a page of {} items", page.items.len()),
                            News::Image { picture, .. } => println!("webb3: a picture, shown: {}", picture.is_some()),
                            News::Offline(why) | News::Failed(why) | News::Refused(why) => println!("webb3: {why}"),
                            News::SignedOut => println!("webb3: the server refused the key"),
                            _ => {}
                        }
                        let task = match (&item, open) {
                            (News::Lists { sessions, .. }, Some(number)) => {
                                sessions.iter().find(|s| s.number == number as i64).map(|s| s.id.clone())
                            }
                            _ => None,
                        };
                        app.news(&mut ui, item);
                        if let Some(task) = task {
                            open = None;
                            app.open_task(&mut ui, &task);
                        }
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
