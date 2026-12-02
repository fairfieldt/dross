//! Bootstrap: window, network, resolver, resources (the fonts and the CA roots), epoch; optional proxy.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_http::{native::NativeNetwork, socks::Socks5};
use oscar_lichess::{
    App, HEIGHT, WIDTH,
    net::{Client, Command, News},
};
use oscar_tls::TlsConnector;
use oscar_ui::{Event, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
#[path = "../credentials.rs"]
mod credentials;

static EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let epoch = EPOCH.load(Ordering::Relaxed);
    (epoch != 0).then(|| epoch + sys::clock() / 1_000_000_000)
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
            scale: Scale::ONE,
            text,
            intl,
        },
    ) else {
        return 1;
    };
    let _ = ui.set_resizable(600, 640);
    let mut app = App::build(&mut ui);
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let config =
        oscar_resources::client::ca_roots(&b).and_then(|pem| oscar_tls::config(pem, now).ok());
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
    let mut files = credentials::directory(&b);
    let mut pending_token = None;
    if let (Some(token), Some(client)) = (credentials::load(&mut files), client.as_mut()) {
        println!("lichess: saved sign-in loaded");
        if let Err(why) = client.command(Command::Login(token), sys::clock() / 1_000_000) {
            app.news(&mut ui, News::Failed(why), 0);
        }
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
            match &command {
                Command::Login(token) => pending_token = Some(token.clone()),
                Command::Logout => {
                    pending_token = None;
                    credentials::clear(&mut files);
                }
                _ => {}
            }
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
                if matches!(&news, News::Account(_)) {
                    println!("lichess: account authenticated");
                    if let Some(token) = pending_token.take() {
                        if credentials::save(&mut files, &token).is_err() {
                            println!("lichess: sign-in could not be saved");
                        }
                    }
                }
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
