#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let b = Bootstrap::read(handle).expect("unix bootstrap");
    // Start the native Unix environment before registering its backing services.
    let system = b.handle("resource/system").expect("system resource");
    let (personality, service) = sys::channel_create().expect("Unix service channel");
    let seed = Builder::default()
        .handle("service", service)
        .handle(
            "resource/system",
            sys::dup(
                system,
                dross_abi::rights::READ
                    | dross_abi::rights::WRITE
                    | dross_abi::rights::TRANSFER
                    | dross_abi::rights::DUPLICATE,
            )
            .unwrap(),
        )
        .handle(
            "rootfs",
            sys::dup(
                b.handle("module/rootfs.tar").expect("Unix rootfs"),
                dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::TRANSFER,
            )
            .unwrap(),
        )
        .value("boot-epoch", b.value("boot-epoch").unwrap_or("0"));
    bootstrap::spawn(
        b.handle("module/unixd").expect("native Unix server"),
        "unixd",
        seed,
        u64::MAX,
    )
    .expect("start Unix server");
    sys::raw(
        dross_abi::sys::PERSONALITY_REGISTER,
        [system.0 as u64, personality.0 as u64, 0, 0, 0, 0],
    )
    .expect("register Unix server");
    let pci_client = if b.handle("module/pcid").is_some() && b.value_u64("ecam").is_some() {
    let (pci_server, pci_client) = sys::channel_create().unwrap();
    let physical = b.handle("resource/physical").unwrap();
    let ecam = b.value_u64("ecam").expect("ECAM");
    let buses = b.value("ecam-buses").unwrap();
    let last: u64 = buses.split(' ').nth(1).unwrap().parse().unwrap();
    let dup = |name| sys::dup(b.handle(name).unwrap(), dross_abi::rights::ALL).unwrap();
    let pb = Builder::default()
        .handle(
            "resource/ecam",
            sys::resource_sub(physical, ecam, (last + 1) << 20).unwrap(),
        )
        .handle("resource/physical", dup("resource/physical"))
        .handle("resource/irq", dup("resource/irq"))
        .handle("resource/iommu", dup("resource/iommu"))
        .handle("client/netd", pci_server)
        .value("ecam", b.value("ecam").unwrap())
        .value("ecam-buses", buses);
    bootstrap::spawn(b.handle("module/pcid").unwrap(), "pcid", pb, u64::MAX).unwrap();
        Some(pci_client)
    } else {
        None
    };
    let (service, daemon) = sys::channel_create().unwrap();
    let (report, ready) = sys::channel_create().unwrap();
    // The supervisor authorizes registration; netd never receives the system resource.
    sys::unix_net_register(system, service).expect("register network service");
    let (driver, ethernet) = sys::channel_create().unwrap();
    let (connect_factory, connect_client) = sys::channel_create().unwrap();
    let (netd_admin, netd_admin_broker) = dross_rt::owned::Channel::pair().unwrap();
    let (view, view_broker) = dross_rt::owned::Channel::pair().unwrap();
    {
        use dross_rt::protocol::{bootstrap::Builder as Seed, directory, schema};
        let rules = [directory::Rule { name: "net/connect".into(), protocol: schema::PROTOCOL_NETWORK, rights: directory::ENDPOINT_RIGHTS }];
        let mut seed = Seed::new();
        seed.try_handle("admin/netd", schema::PROTOCOL_DIRECTORY, netd_admin_broker.into_untyped()).ok().unwrap();
        seed.try_handle("view/test", schema::PROTOCOL_DIRECTORY, view_broker.into_untyped()).ok().unwrap();
        seed.try_value("rules/test", &directory::encode_rules(&rules).unwrap()).unwrap();
        let image = unsafe { dross_rt::owned::OwnedHandle::from_raw(sys::dup(b.handle("module/serviced").expect("broker"), dross_abi::rights::READ).unwrap()) }.try_into_memory().ok().unwrap();
        core::mem::forget(dross_rt::launch::spawn(image.as_handle(), "serviced", seed.build().ok().unwrap(), Default::default()).ok().unwrap());
    }
    let (listen_factory, listen_client) = sys::channel_create().unwrap();
    let (datagram_factory, datagram_client) = sys::channel_create().unwrap();
    let (resolver_factory, resolver_client) = sys::channel_create().unwrap();
    let loopback_link = if let Some(pci_client) = pci_client {
        let db = Builder::default().handle("pci", pci_client).handle("ethernet", driver);
        bootstrap::spawn(b.handle("module/unix-nic").unwrap(), "nic", db, u64::MAX).unwrap();
        None
    } else {
        // The isolated network fixture needs no PCI/DMA authority. Local IP
        // traffic traverses the same Netstack3 loopback path as the NIC fixture.
        let info = [b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0];
        sys::channel_write(driver, &info, &[]).unwrap();
        Some(driver)
    };
    // A second link, eth1, whose address comes from a fake DHCP server and keeps changing (native-net-test
    // mode=leases): what netd changes by itself, which the probe checks rtnetlink announces (netd/LINKS.md, opcode 10).
    let (lease_driver, lease_link) = sys::channel_create().unwrap();
    let info2 = [b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 3, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0];
    sys::channel_write(lease_driver, &info2, &[]).unwrap();
    bootstrap::spawn(
        b.handle("module/native-net-test").expect("native network test"),
        "lease-server",
        Builder::default().handle("ethernet", lease_driver).value("mode", "leases"),
        u64::MAX,
    )
    .expect("lease server");
    let nb = Builder::default()
        .handle("ethernet", ethernet)
        .handle("ethernet2", lease_link)
        .handle("service", daemon)
        .handle("ready", ready)
        .handle("native/connect", connect_factory)
        .handle("services", netd_admin.into_raw())
        .handle("native/listen", listen_factory)
        .handle("native/datagram", datagram_factory)
        .handle("native/resolver", resolver_factory)
        .value("dhcp2", "1")
        .value("dns-server", "127.0.0.1")
        .value("dns-port", "53053");
    bootstrap::spawn(b.handle("module/unix-netd").unwrap(), "netd", nb, u64::MAX).unwrap();
    let mut bytes = [0; 64];
    sys::channel_read(report, &mut bytes, &mut [], sys::after_ms(10000)).expect("netd ready");
    // Any number of clients, each with a fresh connection, of only the services its view names.
    let second_client = {
        use dross_rt::{deadline::{Deadline, Duration}, protocol::{directory, schema}};
        let mut broker = directory::Client::new(view.into_untyped());
        let soon = || Deadline::from_now(Duration::from_secs(10));
        let rights = directory::ENDPOINT_RIGHTS;
        assert!(broker.connect("net/listen", schema::PROTOCOL_NETWORK, rights, soon()).is_err(), "a view only reaches its names");
        for _ in 0..8 {
            drop(broker.connect("net/connect", schema::PROTOCOL_NETWORK, rights, soon()).expect("connect"));
        }
        broker.connect("net/connect", schema::PROTOCOL_NETWORK, rights, soon()).expect("connect").endpoint.into_raw()
    };
    let test = bootstrap::spawn(
        b.handle("module/native-net-test")
            .expect("native network test"),
        "native-net-test",
        Builder::default()
            .handle("connect", connect_client)
            .handle("connect2", second_client)
            .handle("listen", listen_client)
            .handle("datagram", datagram_client)
            .handle("resolver", resolver_client)
            .value("dns-server", "127.0.0.1")
            .value("dns-port", "53053"),
        u64::MAX,
    )
    .expect("spawn native network test");
    assert_eq!(sys::process_wait(test, sys::after_ms(45000)), Ok(0));
    let _ = sys::close(test);
    println!("native networking passed");
    // A second process receives native factories and a fake OETH link only:
    // no legacy root, no PCI or system authority, and no Unix registration.
    let (fake_driver, fake_link) = sys::channel_create().unwrap();
    let info = [
        b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0,
    ];
    sys::channel_write(fake_driver, &info, &[]).unwrap();
    let (native_report, native_ready) = sys::channel_create().unwrap();
    let (connect_factory, connect_client) = sys::channel_create().unwrap();
    let (listen_factory, listen_client) = sys::channel_create().unwrap();
    let (datagram_factory, datagram_client) = sys::channel_create().unwrap();
    let (resolver_factory, resolver_client) = sys::channel_create().unwrap();
    let native_service = bootstrap::spawn(
        b.handle("module/unix-netd").unwrap(),
        "native-only-netd",
        Builder::default()
            .handle("ethernet", fake_link)
            .handle("ready", native_ready)
            .handle("native/connect", connect_factory)
            .handle("native/listen", listen_factory)
            .handle("native/datagram", datagram_factory)
            .handle("native/resolver", resolver_factory)
            .value("dns-server", "::1")
            .value("dns-port", "53053"),
        u64::MAX,
    )
    .expect("native-only service");
    sys::channel_read(native_report, &mut bytes, &mut [], sys::after_ms(10000))
        .expect("native-only service ready");
    sys::close(native_report).unwrap();
    // Keep one non-reading factory alias until link shutdown, so a fast daemon
    // cannot exit successfully on the client's last close before this test
    // exercises the explicit Ethernet PeerClosed failure path.
    let shutdown_anchor = sys::dup(connect_client, dross_abi::rights::ALL).unwrap();
    let native_client = bootstrap::spawn(
        b.handle("module/native-net-test").unwrap(),
        "native-only-net-test",
        Builder::default()
            .handle("connect", connect_client)
            .handle("listen", listen_client)
            .handle("datagram", datagram_client)
            .handle("resolver", resolver_client)
            .value("dns-server", "::1")
            .value("dns-port", "53053"),
        u64::MAX,
    )
    .expect("native-only client");
    assert_eq!(
        sys::process_wait(native_client, sys::after_ms(45000)),
        Ok(0)
    );
    sys::close(native_client).unwrap();
    // Link loss is an explicit finite service failure, not a Unix dependency.
    sys::close(fake_driver).unwrap();
    assert_eq!(
        sys::process_wait(native_service, sys::after_ms(5000)),
        Ok(1)
    );
    sys::close(native_service).unwrap();
    sys::close(shutdown_anchor).unwrap();
    println!("native-only networking and link-close cleanup passed");
    // A third, whose address comes from a fake DHCP server on another fake link.
    let (fake_driver, fake_link) = sys::channel_create().unwrap();
    sys::channel_write(fake_driver, &info, &[]).unwrap();
    let (address_report, address_ready) = sys::channel_create().unwrap();
    let (connect_factory, connect_client) = sys::channel_create().unwrap();
    let address_service = bootstrap::spawn(
        b.handle("module/unix-netd").unwrap(),
        "address-netd",
        Builder::default()
            .handle("ethernet", fake_link)
            .handle("ready", address_ready)
            .handle("native/connect", connect_factory)
            .value("dhcp", "1"),
        u64::MAX,
    )
    .expect("address service");
    let address_client = bootstrap::spawn(
        b.handle("module/native-net-test").unwrap(),
        "address-net-test",
        Builder::default()
            .handle("ethernet", fake_driver)
            .handle("ready", address_report)
            .handle("connect", connect_client)
            .value("mode", "address"),
        u64::MAX,
    )
    .expect("address client");
    assert_eq!(
        sys::process_wait(address_client, sys::after_ms(60000)),
        Ok(0)
    );
    sys::close(address_client).unwrap();
    assert!(sys::process_wait(address_service, sys::after_ms(5000)).is_ok());
    sys::close(address_service).unwrap();
    println!("DHCP and router advertisement address management passed");
    let mut bytes = [0; 4096];
    let (front, stream) = sys::channel_create().unwrap();
    let message = Builder::default()
        .handle("terminal", stream)
        .value("columns", "80")
        .value("rows", "24")
        .send()
        .unwrap();
    let local = sys::spawn_linux(
        b.handle("module/unix-terminal-bridge").unwrap(),
        &["unix-terminal-bridge"],
        &["PATH=/bin:/usr/bin", "HOME=/root", "TERM=xterm"],
        Some(message),
    )
    .unwrap();
    sys::channel_write(front, b"printf 'LOCAL_%s\\n' BRIDGE_OK\r", &[]).unwrap();
    let deadline = sys::after_ms(10000);
    let mut transcript = alloc::vec::Vec::new();
    loop {
        let (n, _) =
            sys::channel_read(front, &mut bytes, &mut [], deadline).expect("local terminal output");
        transcript.extend_from_slice(&bytes[..n]);
        assert!(transcript.len() < 8192);
        if transcript.windows(17).any(|v| v == b"LOCAL_BRIDGE_OK\r\n") {
            break;
        }
    }
    sys::channel_write(front, b"exit\r", &[]).unwrap();
    assert_eq!(sys::process_wait(local, sys::after_ms(5000)), Ok(0));
    let _ = sys::close(front);
    println!("local PTY bridge passed");
    let image = b.handle("module/unix-probe").expect("probe image");
    let probe_args: &[&str] = if loopback_link.is_some() { &["/bin/unix-probe", "--local"] } else { &["/bin/unix-probe"] };
    let p = sys::spawn_linux(
        image,
        probe_args,
        &[
            "PATH=/bin:/usr/bin:/sbin:/usr/sbin",
            "HOME=/root",
            "TERM=xterm",
        ],
        None,
    )
    .expect("spawn probe");
    let code = sys::process_wait(p, sys::after_ms(120000));
    println!("unix probe exited {code:?}");
    if let Some(link) = loopback_link { sys::close(link).unwrap(); }
    println!("{}", if code == Ok(0) { "all checks passed" } else { "checks FAILED" });
    sys::system_exit(
        b.handle("resource/system").unwrap(),
        if code == Ok(0) { 0 } else { 1 },
    )
}
