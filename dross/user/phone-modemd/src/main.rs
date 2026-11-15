//! phone-modemd: the SDM845 modem owner and the `location/control` service.
//!
//! Bootstrap: `services` (a broker admin connection) to register on; `modem-storage`, a broker view whose rules name
//! ufsd's `block/modem`; the MSS and WLFW grants `ufsd::rfsa::Inputs` takes and the board data module firmware/bdwlan.
//! ufsd owns UFS: the MBA, modem and wlanmdsp are read through `block/modem` (the active slot's modem partition, read-
//! only) and sealed here, unless the image carries them as boot modules (test images), and ufsd seals the NV snapshot
//! as RMTFS backing and sends it. `%backend=fake` serves the scripted fake instead, needing only `services`, so the GPS
//! app can be run where there is no modem.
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
    let services = boot.handle("services");
    let fake = boot.value("backend") == Some("fake");
    let service = dross_rt::service::Service::from(&boot);
    let modem = (!fake).then(|| Modem::new(boot));
    let Some(services) = services else {
        println!("modemd: no services grant");
        return 1;
    };
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let Ok(mut server) = Server::register(unsafe { OwnedHandle::from_raw(services) }) else {
        println!("modemd: location/control not registered");
        return 1;
    };
    let Some(modem) = modem else {
        // As an init `service`, the fake stops when asked: VM tests restart it under its clients (test-virtio.py
        // location-restart). The real modem's session is the hardware's and isn't handed over yet.
        println!("modemd: serving the fake location backend, run {}", service.start());
        let mut controller = Controller::new(Fake::new(8_000_000_000, Some(40_000_000_000)));
        loop {
            if service.stop_requested() {
                let _ = service.stopped(&[], &[]);
                println!("modemd: fake backend stopped");
                return 0;
            }
            server.poll(&mut controller);
            thread::sleep(Duration::from_nanos(20_000_000));
        }
    };
    let mut controller = Controller::new(modem);
    loop {
        if service.stop_requested() {
            if controller.backend().started() {
                // TrustZone started the modem for this process's session, which can't be handed to another run yet:
                // the modem and location stay down until the phone restarts.
                println!("modemd: stopping with the modem started; its session can't pass to the next run");
            }
            return 0;
        }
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
