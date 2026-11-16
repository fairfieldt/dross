//! Real service checks for an absent driver, a down link, and malformed OETH.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{datagram, network::{Endpoint, Network, NetworkError, ReadResult,
        listener_rights as lr, stream_rights as sr}},
    sys,
};
dross_rt::main!(main);
#[derive(Debug)]
enum Failure { Sys(Error), Network(NetworkError), Check(&'static str) }
impl From<Error> for Failure { fn from(e: Error) -> Self { Self::Sys(e) } }
impl From<NetworkError> for Failure { fn from(e: NetworkError) -> Self { Self::Network(e) } }
fn check(ok: bool, name: &'static str) -> Result<(), Failure> {
    if ok { Ok(()) } else { Err(Failure::Check(name)) }
}
fn own(h: Handle) -> OwnedHandle { unsafe { OwnedHandle::from_raw(h) } }
fn udp(network: &mut Network, local: Endpoint) -> Result<(), Failure> {
    let d = Deadline::from_now(Duration::from_secs(5));
    let mut a = network.open_datagram(local, datagram::rights::ALL, d)?;
    let mut b = network.open_datagram(local, datagram::rights::ALL, d)?;
    let aa = a.info(d)?.local.ok_or(Failure::Check("UDP address a"))?;
    let ba = b.info(d)?.local.ok_or(Failure::Check("UDP address b"))?;
    let payload = b"offline\0real-Netstack3\xff";
    check(a.send_to(ba, payload, d)? == payload.len(), "UDP send length")?;
    let got = b.receive_wait(256, d)?;
    check(got.bytes() == payload && got.metadata().sender == aa
        && got.metadata().local == ba && got.metadata().interface == 2,
        "UDP exact loopback packet and interface")?;
    let outside = Endpoint::v4([192, 0, 2, 99], 26000);
    if matches!(local.address, dross_rt::protocol::network::Address::V4(_)) {
        check(matches!(a.send_to(outside, payload, d), Err(NetworkError::Unreachable)),
            "external UDP has no route")?;
    }
    Ok(())
}
fn tcp(network: &mut Network) -> Result<(dross_rt::protocol::network::TcpStream, dross_rt::protocol::network::TcpStream), Failure> {
    let d = Deadline::from_now(Duration::from_secs(5));
    let mut listener = network.listen_tcp(Endpoint::v4([127, 0, 0, 1], 0), lr::ALL, sr::ALL, 4, d)?;
    let address = listener.info(d)?.local.ok_or(Failure::Check("TCP address"))?;
    let mut client = network.connect_tcp(address, sr::ALL, d)?;
    let mut server = listener.accept_wait(sr::ALL, d)?;
    let payload = b"offline TCP";
    check(client.write(payload, d)? == payload.len(), "TCP write")?;
    match server.read_wait(256, d)? {
        ReadResult::Data(data) => check(data.bytes() == payload, "TCP exact bytes")?,
        ReadResult::Eof => return Err(Failure::Check("TCP premature EOF")),
    }
    Ok((client, server))
}
fn one(image: Handle, mode: u8) -> Result<(), Failure> {
    let (driver, nic) = sys::channel_create()?;
    let mut driver = Some(own(driver));
    if mode == 0 {
        drop(driver.take());
    } else if mode < 3 {
        let bytes: &[u8] = if mode == 1 {
            &[b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 0, 0, 0, 0, 0, 0, 0, 0]
        } else { b"OETH\x01\0\x02\0not-an-info" };
        sys::channel_write(driver.as_ref().unwrap().as_handle().as_raw(), bytes, &[])?;
    }
    let (ready, report) = sys::channel_create()?;
    let ready = own(ready);
    let (datagram, datagram_factory) = sys::channel_create()?;
    let (network, network_factory) = sys::channel_create()?;
    let mut datagram = Network::new(own(datagram))?;
    let mut network = Network::new(own(network))?;
    let (second_driver, second_nic) = sys::channel_create()?;
    let second_driver = own(second_driver);
    let process = bootstrap::spawn(image, "loopback-netd",
        Builder::default().handle("ethernet", nic).handle("ethernet2", second_nic).value("dhcp2", "1").handle("ready", report)
            .handle("native/datagram", datagram_factory).handle("native/network", network_factory)
            .value("ip", "192.168.0.206").value("prefix", "24").value("gateway", "192.168.0.1"),
        u64::MAX)?;
    let mut bytes = [0; 64];
    let start = sys::clock();
    let response = sys::channel_read(ready.as_handle().as_raw(), &mut bytes, &mut [], sys::after_ms(10_000));
    let result: Result<(), Failure> = (|| {
        if mode == 2 {
            check(matches!(response, Err(Error::PeerClosed)), "malformed OETH must not become loopback")?;
            return Ok(());
        }
        let (n, nh) = response?;
        check(&bytes[..n] == b"ready" && nh == 0, "real service ready")?;
        dross_rt::println!("loopback-net-test: mode={mode} ready_ns={}", sys::clock()-start);
        udp(&mut datagram, Endpoint::v4([127, 0, 0, 1], 0))?;
        let mut v6 = [0; 16]; v6[15] = 1;
        udp(&mut datagram, Endpoint::v6(v6, 0, 0))?;
        let (mut held_client, mut held_server) = tcp(&mut network)?;
        if mode == 4 {
            let info = [b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 0, 0, 0, 0, 0, 0, 0, 0];
            sys::channel_write(driver.as_ref().unwrap().as_handle().as_raw(), &info, &[])?;
            dross_rt::thread::sleep(Duration::from_millis(50));
            udp(&mut datagram, Endpoint::v4([127, 0, 0, 1], 0))?;
            udp(&mut datagram, Endpoint::v6(v6, 0, 0))?;
            tcp(&mut network)?;
            held_client.write(b"after discovery", Deadline::from_now(Duration::from_secs(5)))?;
            match held_server.read_wait(256, Deadline::from_now(Duration::from_secs(5)))? {
                ReadResult::Data(data) => check(data.bytes() == b"after discovery", "existing TCP survives discovery")?,
                _ => return Err(Failure::Check("existing TCP closed on discovery")),
            }
        }
        Ok(())
    })();
    drop(network); drop(datagram); drop(ready);
    let code = sys::process_wait(process, sys::after_ms(3000));
    // Test-only child has no hardware or DMA grants. Always reap it on failure.
    let code = match code {
        Ok(code) => code,
        Err(error) => {
            sys::process_terminate(process, 1)?;
            sys::process_wait(process, sys::after_ms(1000))?;
            sys::close(process)?;
            result?;
            return Err(Failure::Sys(error));
        }
    };
    sys::close(process)?;
    drop(driver);
    drop(second_driver);
    result?;
    check(code == if mode == 2 { 1 } else { 0 }, "service expected exit and cleanup")?;
    dross_rt::println!("loopback-net-test: mode={mode} PASS child_reaped=1");
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("loopback fixture bootstrap");
    let _ = sys::close(handle);
    dross_rt::println!("loopback-net-test: source={}", option_env!("DROSS_SOURCE_SHA").unwrap_or("UNSTAMPED"));
    if boot.value("mode") == Some("close-ethernet") {
        let driver = boot.handle("ethernet").expect("test driver endpoint");
        sys::close(driver).expect("close absent driver endpoint");
        dross_rt::println!("loopback-net-test: absent Ethernet endpoint closed");
        return 0;
    }
    let image = boot.handle("netd-image").expect("netd module");
    for mode in 0..5 {
        if let Err(error) = one(image, mode) {
            dross_rt::println!("loopback-net-test: FAILED mode={mode}: {error:?}");
            return 1;
        }
    }
    dross_rt::println!("loopback-net-test: ALL PASSED");
    0
}
