//! phone-modemd: the SDM845 modem owner and the `location/control` service.
//!
//! Bootstrap: `services` (a broker admin connection) to register on; the grants
//! `ufsd::rfsa::Inputs` takes plus the UFS power, registers and DMA grants and
//! values, and the board data module firmware/bdwlan. The MBA, modem and
//! wlanmdsp are read from the active slot's modem partition and sealed, unless
//! the image carries them as boot modules (test images). `%backend=fake` serves the scripted fake instead, needing only
//! `services`, so the GPS app can be run where there is no modem.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::{bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, sys, thread};
    use oscar_location_control::{fake::Fake, server::Server, service::Controller};
    use phone_modemd::modem::Modem;
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let Some(services) = boot.handle("services") else {
        println!("modemd: no services grant");
        return 1;
    };
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let Ok(mut server) = Server::register(unsafe { OwnedHandle::from_raw(services) }) else {
        println!("modemd: location/control not registered");
        return 1;
    };
    if boot.value("backend") == Some("fake") {
        println!("modemd: serving the fake location backend");
        let mut controller = Controller::new(Fake::new(8_000_000_000, Some(40_000_000_000)));
        loop {
            server.poll(&mut controller);
            thread::sleep(Duration::from_nanos(20_000_000));
        }
    }
    let mut controller = Controller::new(Modem::new(boot));
    loop {
        server.poll(&mut controller);
        let busy = controller.backend().pump(sys::clock());
        // While a session runs or the modem starts, step about every 25 ms; an idle
        // modem still has its file requests answered ten times a second.
        thread::sleep(Duration::from_nanos(if busy { 5_000_000 } else { 80_000_000 }));
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("modemd: SDM845 only");
    1
}
