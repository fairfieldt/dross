//! oscar-webb3: a native program on dross. Bootstrap: `window`, `network` and `resolver` (the network service),
//! `key` (a memory object holding the device key), fonts as `file/NAME`, values `webb3` (the server, HOST:PORT),
//! `width`, `height`, `locale`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sync::channel, sys};
use oscar_http::native::NativeNetwork;
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_webb3::{App, HEIGHT, Net, WIDTH, http::Client, m};

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    sys::random(&mut bytes).expect("random bytes");
    bytes
}

/// The key in a memory object, which may hold more than it: a boot module is whole pages.
fn read_key(memory: Handle) -> Option<String> {
    let size = sys::mem_size(memory).ok()?;
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped readable for `size` bytes just now, and unmapped after this copy.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(at, size);
    let text = String::from_utf8(bytes).ok()?;
    let key = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!key.is_empty()).then(|| key.to_string())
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
    let _ = ui.set_resizable(oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    let key = b.handle("key").and_then(read_key).unwrap_or_default();
    let address = b.value("webb3").map(String::from).unwrap_or_default();
    let mut net = None;
    if key.is_empty() || address.is_empty() {
        app.say(&mut ui, m::no_key());
    } else {
        let connector = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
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
        let event = match ui.wait(u64::MAX) {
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
                        app.news(&mut ui, item);
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
