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
    let boot = Bootstrap::read(handle).expect("network test bootstrap");
    sys::close(handle).unwrap();
    let (driver, nic) = sys::channel_create().unwrap();
    sys::close(driver).unwrap();
    let (tcp, tcp_factory) = sys::channel_create().unwrap();
    let (udp, udp_factory) = sys::channel_create().unwrap();
    let (resolver, resolver_factory) = sys::channel_create().unwrap();
    let (ready, report) = sys::channel_create().unwrap();
    let request_mode = boot.handle("request-image").is_some();
    let (worker_connect, worker_connect_factory) = sys::channel_create().unwrap();
    let (worker_network, worker_network_factory) = sys::channel_create().unwrap();
    let mut seed = Builder::default()
        .handle("ethernet", nic)
        .handle("native/datagram", udp_factory)
        .handle("native/resolver", resolver_factory)
        .handle("ready", report)
        .value("dns-hosts", "fixture.test=127.0.0.1");
    if request_mode {
        seed = seed
            .handle("native/listen", tcp_factory)
            .handle("native/connect", worker_connect_factory)
            .handle("native/network", worker_network_factory);
    } else {
        seed = seed.handle("native/network", tcp_factory);
        for handle in [
            worker_connect,
            worker_connect_factory,
            worker_network,
            worker_network_factory,
        ] {
            sys::close(handle).unwrap();
        }
    }
    let netd = bootstrap::spawn(
        boot.handle("netd-image").unwrap(),
        "ladybird-network-test-netd",
        seed,
        u64::MAX,
    )
    .unwrap();
    let mut ready_bytes = [0; 64];
    let (n, h) =
        sys::channel_read(ready, &mut ready_bytes, &mut [], sys::after_ms(10_000)).unwrap();
    assert_eq!((&ready_bytes[..n], h), (&b"ready"[..], 0));
    sys::close(ready).unwrap();
    let mut seed = Builder::default()
        .handle("network-tcp", tcp)
        .handle("network", udp)
        .handle("resolver", resolver)
        .value(
            "boot-epoch",
            boot.value("boot-epoch").expect("delegated wall clock"),
        )
        .value("program", "ladybird-network-probe");
    if let Some(files) = boot.handle("files") {
        seed = seed.handle("files", files);
    }
    if request_mode {
        seed = seed
            .handle("request-image", boot.handle("request-image").unwrap())
            .handle("worker-connect", worker_connect)
            .handle("worker-network", worker_network);
    }
    let child = bootstrap::spawn(
        boot.handle("app-image").unwrap(),
        "ladybird-network-probe",
        seed,
        u64::MAX,
    )
    .unwrap();
    let code =
        sys::process_wait(child, sys::after_ms(90_000)).expect("network acceptance completion");
    sys::close(child).unwrap();
    if sys::process_wait(netd, sys::after_ms(1000)).is_err() {
        sys::process_terminate(netd, 1).unwrap();
        sys::process_wait(netd, sys::after_ms(1000)).unwrap();
    }
    sys::close(netd).unwrap();
    dross_rt::println!("ladybird-network-supervisor: exit={code}");
    code as i32
}
