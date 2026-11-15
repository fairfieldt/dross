//! phone-modemd: the SDM845 modem owner and the `location/control` service.
//!
//! Bootstrap: `services` (a broker admin connection) to register on; the grants
//! `ufsd::rfsa::Inputs` takes plus the UFS power, registers and DMA grants and
//! values, and the board data module firmware/bdwlan. The MBA, modem and
//! wlanmdsp are read from the active slot's modem partition and sealed, unless
//! the image carries them as boot modules (test images). `%backend=fake` serves the scripted fake instead, needing only
//! `services`, so the GPS app can be run where there is no modem. `%modem-start=boot` starts the modem at once rather
//! than at the first location client: Wi-Fi's WLFW start-up runs inside the modem's (qcom-wland waits for it).
//!
//! With `disk` (fsd's `block`), it also serves Dross's own disk, LUN 0's `dross` partition (src/storage.rs): this
//! process owns UFS, and the modem's start-up borrows the controller from the disk.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::{bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, sys, thread};
    use oscar_location_control::{fake::Fake, server::Server, service::Controller};
    use phone_modemd::{modem::Modem, storage};
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let services = boot.handle("services");
    let fake = boot.value("backend") == Some("fake");
    let boot_start = boot.value("modem-start") == Some("boot");
    // The UFS lease and Apps/UFS domain before anything that can wait or fail: the USB console's bank goes beside
    // that domain, and dwc3d waits for it only a few seconds. Should the service not come up, the process stays,
    // and the domain with it.
    let ufs = if fake { None } else { storage::take(&boot) };
    // The disk: through the broker as block/userdata (`disk-services`, an admin connection), so a restarted fsd
    // connects again; or on a fixed init channel (`disk`), which serves only the first fsd.
    if let Some((_, owner)) = &ufs {
        if let Some(admin) = boot.handle("disk-services") {
            // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
            storage::provide(owner.clone(), unsafe { OwnedHandle::from_raw(admin) });
        } else if let Some(disk) = boot.handle("disk") {
            storage::serve(owner.clone(), disk);
        }
    }
    // The boot slot marked successful once init says the boot is good (`@bootgood`, and the bootloader's slot as
    // `%boot-slot`), as Android's boot control HAL does: the bootloader stops counting the slot's retries down.
    if let Some((_, owner)) = &ufs {
        match (boot.handle("bootgood"), boot.value("boot-slot")) {
            (Some(channel), Some("a")) => { let _ = storage::mark_when_good(owner.clone(), channel, 'a'); }
            (Some(channel), Some("b")) => { let _ = storage::mark_when_good(owner.clone(), channel, 'b'); }
            (Some(_), slot) => println!("modemd: boot slot {slot:?} unknown; it won't be marked successful"),
            (None, _) => {}
        }
    }
    let service = dross_rt::service::Service::from(&boot);
    let modem = (!fake).then(|| Modem::new(boot, ufs));
    let keep = || -> ! {
        println!("modemd: location unavailable; the process stays for the USB console's sake");
        loop {
            thread::sleep(Duration::from_secs(60));
        }
    };
    let Some(services) = services else {
        println!("modemd: no services grant");
        return if fake { 1 } else { keep() };
    };
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let Ok(mut server) = Server::register(unsafe { OwnedHandle::from_raw(services) }) else {
        println!("modemd: location/control not registered");
        return if fake { 1 } else { keep() };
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
    // `%modem-start=boot`: the modem (and with it WLFW's start-up to WLAN mission mode) at once, for Wi-Fi.
    if boot_start {
        controller.backend().power_on(sys::clock());
    }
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
