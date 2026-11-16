//! A Wi-Fi control service with fixed networks, for VMs: registers
//! `wifi/control` on the broker admin connection `services`. With `store` (a
//! broker view with the rule `wifi:files`) it keeps saved networks in the
//! private store as a radio's owner does (oscar_wifi_control::owner).
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, println, sys};
use oscar_wifi_control::{fake::Fake, owner, server::Server, service::Controller};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("wifi-fake bootstrap");
    let _ = sys::close(boot);
    let Some(services) = b.handle("services") else {
        println!("wifi-fake: no services connection");
        return 1;
    };
    // SAFETY: the bootstrap's handle, used only here.
    let mut server = match Server::register(unsafe { OwnedHandle::from_raw(services) }) {
        Ok(s) => s,
        Err(e) => {
            println!("wifi-fake: register {e:?}");
            return 1;
        }
    };
    let mut controller = Controller::new(Fake::default());
    // SAFETY: the bootstrap's handle, used only here.
    let mut store = b.handle("store").map(|view| owner::Store::new(Some(unsafe { OwnedHandle::from_raw(view) }), false));
    let mut loaded = store.is_none();
    let mut tried = 0u64;
    println!("wifi-fake: serving wifi/control");
    loop {
        // The store's fsd may come up after this service: read it once it answers.
        if !loaded && sys::clock() - tried > 1_000_000_000 && let Some(store) = store.as_mut() {
            tried = sys::clock();
            match store.load() {
                Ok(networks) => {
                    println!("wifi-fake: {} saved networks", networks.len());
                    owner::provision(&mut controller, &networks);
                    loaded = true;
                }
                // No file yet, or fsd not up: asked again in a second.
                Err(_) => {}
            }
        }
        let served = server.poll(&mut controller);
        if served.networks_changed && let Some(store) = store.as_mut() {
            match store.save(&controller) {
                Ok(()) => {
                    loaded = true;
                    println!("wifi-fake: saved networks written");
                }
                Err(e) => println!("wifi-fake: saved networks not written: {e}"),
            }
        }
        if served.requests == 0 {
            dross_rt::thread::sleep(Duration::from_millis(20));
        }
    }
}
