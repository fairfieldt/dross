//! Bootstrap: window, network, resolver, ca (PEM memory), epoch, file/* fonts; optional proxy.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_http::{native::NativeNetwork, socks::Socks5};
use oscar_lichess::{
    App, HEIGHT, WIDTH,
    net::{Client, News},
};
use oscar_tls::TlsConnector;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
static EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let epoch = EPOCH.load(Ordering::Relaxed);
    (epoch != 0).then(|| epoch + sys::clock() / 1_000_000_000)
}
fn roots(memory: Handle) -> Option<Vec<u8>> {
    let size = sys::mem_size(memory).ok()?;
    if size > 1 << 20 {
        return None;
    }
    let address = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: readable memory mapped above, copied before unmapping.
    let bytes =
        unsafe { core::slice::from_raw_parts(address as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(address, size);
    Some(bytes.into_iter().take_while(|b| *b != 0).collect())
}
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("lichess bootstrap");
    let _ = sys::close(bootstrap);
    EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    let mut text = oscar_text::TextSystem::new(4 << 20);
    let _ = oscar_text_native::register_fonts(&mut text, &b);
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = oscar_intl::Intl::new(&tags);
    let width = b.value_u64("width").map_or(WIDTH, |w| w as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |h| h as u32);
    let Some(window) = b.handle("window") else {
        return 1;
    };
    let Ok(backend) = WindowBackend::open(window, width, height, "Lichess") else {
        return 1;
    };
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
    let _ = ui.set_resizable(600, 640);
    let mut app = App::build(&mut ui);
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let config = b
        .handle("ca")
        .and_then(roots)
        .and_then(|pem| oscar_tls::config(&pem, now).ok());
    let mut client = config.map(|config| {
        Client::new(TlsConnector {
            inner: Socks5 {
                inner: network,
                proxy: b.value("proxy").map(String::from),
            },
            config,
            peer: None,
        })
    });
    if client.is_none() {
        app.news(
            &mut ui,
            News::Failed("Trusted certificates are required to connect.".into()),
            0,
        );
    }
    let mut second = 0;
    println!("lichess: ready");
    loop {
        let event = match ui.wait(sys::clock() + 50_000_000) {
            Ok(e) => e,
            Err(_) => break,
        };
        if matches!(event, Event::CloseRequested) {
            break;
        }
        let millis = sys::clock() / 1_000_000;
        if let Some(command) = app.event(&mut ui, event) {
            let result = match client.as_mut() {
                Some(client) => client.command(command, millis),
                None => Err("Trusted certificates are required to connect.".into()),
            };
            if let Err(why) = result {
                app.news(&mut ui, News::Failed(why), millis);
            }
        }
        if let Some(client) = &mut client {
            for news in client.poll(millis) {
                app.news(&mut ui, news, millis);
            }
        }
        if millis / 1000 != second {
            second = millis / 1000;
            app.tick(&mut ui, millis);
        }
    }
    println!("lichess: closed");
    0
}
