#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::ToString, vec};
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    sys,
};
use dross_rt::{
    owned::Channel,
    protocol::{
        directory::{ENDPOINT_RIGHTS, Rule, Server},
        schema::{PROTOCOL_NETWORK, PROTOCOL_RESOLVER},
    },
};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("network test bootstrap");
    sys::close(handle).unwrap();
    let webrtc_mode = boot.handle("webrtc-image").is_some();
    let browser_mode = boot.handle("ladybird-browser-image").is_some();
    let scoped_mode = webrtc_mode || browser_mode;
    let (driver, nic) = sys::channel_create().unwrap();
    let mut broker = Server::new().unwrap();
    let (directory, directory_server) = Channel::pair().unwrap();
    let (admin, admin_server) = Channel::pair().unwrap();
    if scoped_mode {
        let rules = ["net/connect", "net/listen", "net/datagram", "net/resolve"]
            .into_iter()
            .map(|name| Rule {
                name: name.to_string(),
                protocol: if name == "net/resolve" {
                    PROTOCOL_RESOLVER
                } else {
                    PROTOCOL_NETWORK
                },
                rights: ENDPOINT_RIGHTS,
            })
            .collect();
        broker
            .add_view(directory_server.into_untyped(), rules, false)
            .unwrap();
        broker
            .add_view(admin_server.into_untyped(), vec![], true)
            .unwrap();
        let hello = oscar_ethernet::encode(oscar_ethernet::Packet::Info(oscar_ethernet::Info {
            mac: [2, 0, 0, 0, 0, 1],
            mtu: 1500,
            link: oscar_ethernet::Link {
                up: true,
                mbps: 1000,
            },
        }))
        .unwrap();
        sys::channel_write(driver, &hello, &[]).unwrap();
    } else {
        sys::close(driver).unwrap();
    }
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
    if scoped_mode {
        seed = seed
            .handle("services", admin.into_raw())
            .value("ip", "192.0.2.1")
            .value("prefix", "24");
    }
    let netd = bootstrap::spawn(
        boot.handle("netd-image").unwrap(),
        "ladybird-network-test-netd",
        seed,
        u64::MAX,
    )
    .unwrap();
    let mut ready_bytes = [0; 64];
    let deadline = sys::after_ms(10_000);
    let (n, h) = loop {
        broker.step();
        match sys::channel_read(ready, &mut ready_bytes, &mut [], 0) {
            Ok(value) => break value,
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                assert!(sys::clock() < deadline, "network fixture readiness");
                sys::yield_now();
            }
            Err(error) => panic!("network readiness: {error:?}"),
        }
    };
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
    if scoped_mode {
        seed = seed
            .handle("services", directory.into_raw())
            .handle("fixture-ethernet", driver);
        if webrtc_mode {
            seed = seed.handle("webrtc-image", boot.handle("webrtc-image").unwrap());
        }
        if browser_mode {
            for (name, handle) in &boot.handles {
                if name.starts_with("ladybird-") {
                    seed = seed.handle(name, *handle);
                }
            }
        }
    }
    let child = bootstrap::spawn(
        boot.handle("app-image").unwrap(),
        "ladybird-network-probe",
        seed,
        u64::MAX,
    )
    .unwrap();
    let deadline = sys::after_ms(if browser_mode { 300_000 } else { 90_000 });
    let code = loop {
        broker.step();
        match sys::process_wait(child, 0) {
            Ok(code) => break code,
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                assert!(sys::clock() < deadline, "network acceptance completion");
                sys::yield_now();
            }
            Err(error) => panic!("network child wait: {error:?}"),
        }
    };
    sys::close(child).unwrap();
    if sys::process_wait(netd, sys::after_ms(1000)).is_err() {
        sys::process_terminate(netd, 1).unwrap();
        sys::process_wait(netd, sys::after_ms(1000)).unwrap();
    }
    sys::close(netd).unwrap();
    dross_rt::println!("ladybird-network-supervisor: exit={code}");
    code as i32
}
