// SPDX-License-Identifier: GPL-2.0-or-later
//! Serves `camera` and `camera/status` with the fake camera. Bootstrap: `services`, a broker admin
//! connection. As a `service` it stops when init asks. For tests, `%quit-after-ms=N` makes its first start exit
//! after that long, as a crash would.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, owned::OwnedHandle, println, sys};
use oscar_camera::{fake::Fake, server::Server};
dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("camera-fake bootstrap");
    let Some(services) = boot.handle("services") else {
        println!("camera-fake: no services connection");
        return 1;
    };
    // SAFETY: the bootstrap's handle, used only here.
    let Ok(mut server) = Server::register(unsafe { OwnedHandle::from_raw(services) }) else {
        println!("camera-fake: could not register");
        return 1;
    };
    println!("camera-fake: serving a 640x480 test pattern");
    let (mut camera, pause) = (Fake::new(), sys::notify_create().expect("notification"));
    // Idle, it sleeps until a client offers itself or sends a request.
    if server.bind(pause, 1).is_err() {
        println!("camera-fake: could not watch its clients");
        return 1;
    }
    let mut streaming = false;
    let service = dross_rt::service::Service::from(&boot);
    let quit = boot.value_u64("quit-after-ms").filter(|_| service.start() == 1).map(sys::after_ms);
    loop {
        if service.stop_requested() {
            println!("camera-fake: stopping as asked");
            return 0;
        }
        if quit.is_some_and(|at| sys::clock() >= at) {
            println!("camera-fake: quitting for the test");
            return 3;
        }
        server.poll(&mut camera);
        if server.streaming() != streaming {
            streaming = server.streaming();
            println!("camera-fake: {}", if streaming { "streaming" } else { "stopped" });
        }
        let idle = server.deadline().unwrap_or(u64::MAX).min(quit.unwrap_or(u64::MAX)).min(sys::after_ms(1_000));
        let _ = sys::notify_wait(pause, if streaming { sys::after_ms(2) } else { idle });
    }
}
