//! A Wi-Fi control service with fixed networks, for VMs: registers
//! `wifi/control` on the broker admin connection `services`.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, println, sys};
use oscar_wifi_control::{fake::Fake, server::Server, service::Controller};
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
    println!("wifi-fake: serving wifi/control");
    loop {
        if server.poll(&mut controller).requests == 0 {
            dross_rt::thread::sleep(Duration::from_millis(20));
        }
    }
}
