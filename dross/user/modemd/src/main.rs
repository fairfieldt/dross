//! modemd: the SDM845 modem service, an init `service`.
//!
//! Bootstrap: `services` (a broker admin connection) to register `location/control` on; `resource/qcom-mss-power`,
//! `resource/qcom-mss-firmware` and `resource/qcom-ipc-modem` (the kernel's modem grants); `files`, the channel to
//! the UFS owner that sends the modem's firmware and NV images (src/files.rs); optionally `qrtr`, a client's
//! channel to the QRTR endpoint (`qcom_ipc::client`). `%backend=fake` serves the scripted fake instead, needing
//! only `services`, so the GPS app runs where there is no modem.
//!
//! The modem starts the first time a location client asks, or at once with `%modem-start=boot` (for Wi-Fi). On `service/stop` a running modem is handed to the next
//! run (src/handoff.rs): the session, the SMEM windows, the link's state. A crash is a stop without a handoff: the
//! modem is then lost until the device restarts, as TrustZone's assignments can't be taken back.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, println};
dross_rt::main!(main);

#[cfg(target_arch = "aarch64")]
fn main(handle: Handle) -> i32 {
    use dross_rt::{bootstrap::Bootstrap, deadline::Duration, owned::OwnedHandle, service::Service, sys, thread};
    use modemd::{handoff, modem::{Grants, Modem}};
    use oscar_location_control::{fake::Fake, server::Server, service::Controller};
    use qcom_ipc::client::Endpoint;
    let Ok(boot) = Bootstrap::read(handle) else { return 1 };
    let mut service = Service::from(&boot);
    let fake = boot.value("backend") == Some("fake");
    let Some(services) = boot.handle("services") else {
        println!("modemd: no services grant");
        return 1;
    };
    // SAFETY: the bootstrap handed this process the handle; nothing else owns it.
    let Ok(mut server) = Server::register(unsafe { OwnedHandle::from_raw(services) }) else {
        println!("modemd: location/control not registered");
        return 1;
    };
    if fake {
        // As an init `service`, the fake stops when asked: VM tests restart it under its clients (test-virtio.py
        // location-restart, aarch64/phone.py --check).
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
    }
    let grants = match (
        boot.handle("resource/qcom-mss-power"),
        boot.handle("resource/qcom-mss-firmware"),
        boot.handle("resource/qcom-ipc-modem"),
        boot.handle("files"),
    ) {
        (Some(power), Some(firmware), Some(ipc), Some(files)) => Some(Grants { power, firmware, ipc, files }),
        _ => None,
    };
    let modem = match (service.handoff(), grants) {
        (Some(left), Some(grants)) => match handoff::resume(&left, grants.ipc) {
            Ok(up) => {
                println!("modemd: run {} took over the running modem", service.start());
                Modem::resumed(up)
            }
            Err(why) => {
                // The modem is the last run's; without its state it can't be served, nor started again.
                println!("modemd: handoff refused: {why}; the modem is lost until restart");
                Modem::new(None)
            }
        },
        (None, grants) => Modem::new(grants),
        (Some(_), None) => Modem::new(None),
    };
    let mut controller = Controller::new(modem);
    // `%modem-start=boot`: the modem at once rather than at the first location client, for a QRTR client (Wi-Fi's
    // WLFW). A run that took over a running modem has nothing to start.
    if boot.value("modem-start") == Some("boot") {
        controller.backend().power_on(sys::clock());
    }
    // The QRTR endpoint's one client channel, if init gave one. Its first message is HELLO with this run's
    // generation, so a client that held ports knows they are gone.
    let qrtr = boot.handle("qrtr");
    let mut cellular = modemd::cellular::Monitor::default();
    let observer = boot.handle("cellular-status");
    let mut endpoint = Endpoint::new();
    let generation = service.generation(1);
    if let Some(channel) = qrtr {
        if let Ok(hello) = endpoint.connect(1, generation) {
            let _ = sys::channel_write(channel, &hello, &[]);
        }
    }
    let mut message = alloc::vec![0u8; qcom_ipc::client::MESSAGE_MAX];
    loop {
        server.poll(&mut controller);
        let busy = controller.backend().pump(sys::clock());
        if let (Some(observer), Some(up)) = (observer, controller.backend().up())
            && let Some(report) = cellular.poll(&mut up.link.protocol, sys::clock())
        {
            let _ = sys::channel_write(observer, &report, &[]);
        }
        if let (Some(channel), Some(up)) = (qrtr, controller.backend().up()) {
            let ports = &mut up.link.protocol;
            while let Ok((n, _)) = sys::channel_read(channel, &mut message, &mut [], 0) {
                if let Ok(Some(reply)) = endpoint.request(ports, 1, &message[..n]) {
                    let _ = sys::channel_write(channel, &reply, &[]);
                }
            }
            let _ = endpoint.pump(ports, 1, 16, &mut |m| {
                let _ = sys::channel_write(channel, &m, &[]);
            });
        }
        if service.stop_requested() {
            return handoff::stop(&service, controller.backend());
        }
        // While a session runs or the modem starts, step about every 5 ms; an idle modem still has its link served
        // whenever it rings, and at least ten times a second.
        controller.backend().wait(if busy { 5_000_000 } else { 100_000_000 });
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn main(_: Handle) -> i32 {
    println!("modemd: SDM845 only");
    1
}
