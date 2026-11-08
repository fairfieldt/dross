//! Test-only inert Ethernet link; UDP packets stay in the real Netstack3 service.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    sys,
};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("fixture bootstrap");
    let _ = sys::close(handle);
    let (driver, ethernet) = sys::channel_create().unwrap();
    let info = [
        b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0,
    ];
    sys::channel_write(driver, &info, &[]).unwrap();
    let (network, factory) = sys::channel_create().unwrap();
    let (ready, report) = sys::channel_create().unwrap();
    let netd = bootstrap::spawn(
        boot.handle("netd-image").unwrap(),
        "std-netd",
        Builder::default()
            .handle("ethernet", ethernet)
            .handle("native/datagram", factory)
            .handle("ready", report)
            .value("ip", "10.0.0.1")
            .value("prefix", "24"),
        u64::MAX,
    )
    .unwrap();
    let mut bytes = [0; 64];
    let (count, handles) =
        sys::channel_read(ready, &mut bytes, &mut [], sys::after_ms(10_000)).expect("netd ready");
    assert!(count > 0 && handles == 0);
    sys::close(ready).unwrap();
    let app = bootstrap::spawn(
        boot.handle("app-image").unwrap(),
        "std-udp-smoke",
        Builder::default()
            .handle("network", network)
            .value("program", "std-udp-smoke"),
        u64::MAX,
    )
    .unwrap();
    let code = sys::process_wait(app, sys::after_ms(60_000)).expect("smoke completion");
    let _ = sys::close(app);
    let _ = sys::close(driver);
    // This isolated network service has no GPU/DMA or external-network authority.
    if sys::process_wait(netd, sys::after_ms(3000)).is_err() {
        sys::process_terminate(netd, 1).unwrap();
        sys::process_wait(netd, sys::after_ms(1000)).unwrap();
    }
    let _ = sys::close(netd);
    dross_rt::println!("std-network-fixture: exit={code}");
    code as i32
}
