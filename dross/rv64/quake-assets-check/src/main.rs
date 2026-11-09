#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../../user/rv-desktop/src/assets.rs"]
mod assets;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::{self, OwnedHandle},
    protocol::{bootstrap::Builder, datagram, directory, network::{Endpoint, Network}, filesystem::{Directory, FileError, open_flags}, schema}, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    dross_rt::println!("quake-assets-check: source {}", option_env!("DROSS_BUILD_SHA").unwrap_or("unknown"));
    let soon = || Deadline::from_now(Duration::from_secs(10));
    let (admin, admin_broker) = owned::Channel::pair().unwrap();
    let (home, home_broker) = owned::Channel::pair().unwrap();
    let (netadmin, net_broker) = owned::Channel::pair().unwrap();
    let (view, view_broker) = owned::Channel::pair().unwrap();
    let mut seed = Builder::new();
    seed.try_handle("admin/assets", schema::PROTOCOL_DIRECTORY, admin_broker.into_untyped()).ok().unwrap();
    seed.try_handle("admin/home", schema::PROTOCOL_DIRECTORY, home_broker.into_untyped()).ok().unwrap();
    seed.try_handle("admin/network", schema::PROTOCOL_DIRECTORY, net_broker.into_untyped()).ok().unwrap();
    seed.try_handle("view/check", schema::PROTOCOL_DIRECTORY, view_broker.into_untyped()).ok().unwrap();
    let rules = [("assets", schema::PROTOCOL_FILES), ("files", schema::PROTOCOL_FILES), ("net/datagram", schema::PROTOCOL_NETWORK)].map(|(name, protocol)| directory::Rule { name: name.into(), protocol, rights: directory::ENDPOINT_RIGHTS });
    seed.try_value("rules/check", &directory::encode_rules(&rules).unwrap()).unwrap();
    let image = unsafe { OwnedHandle::from_raw(sys::dup(b.handle("module/serviced").unwrap(), dross_abi::rights::READ).unwrap()) }.try_into_memory().ok().unwrap();
    let broker = dross_rt::launch::spawn(image.as_handle(), "asset-check-broker", seed.build().ok().unwrap(), Default::default()).ok().unwrap();
    // Reserve the existing home service before the asset fsd registers.
    let (provider, registered) = owned::Channel::pair().unwrap();
    directory::Client::new(home.into_untyped()).register("files", schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, registered.into_untyped(), soon()).unwrap();
    let assets = assets::Assets::start(&b, admin.into_raw());
    let mut client = directory::Client::new(view.into_untyped());
    for round in 0..2 {
        let connected = client.connect("assets", schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, soon()).unwrap();
        let mut root = Directory::new(connected.endpoint).unwrap();
        let mut pak = root.open("id1/pak0.pak", open_flags::READ, soon()).unwrap();
        assert_eq!(pak.read(0, 4, soon()).unwrap(), b"PACK");
        assert!(matches!(root.open("id1/denied", open_flags::WRITE | open_flags::CREATE, soon()), Err(FileError::Denied)));
        assert!(root.open("../home/private", open_flags::READ, soon()).is_err());
        let mut sub = root.open_directory("id1", true, soon()).unwrap();
        assert!(matches!(sub.open("denied", open_flags::WRITE | open_flags::CREATE, soon()), Err(FileError::Denied)));
        dross_rt::println!("ok: native RAM assets round {round}: PAK readable, confined and read-only");
    }
    // The same broker grant used by the native game reaches real Netstack3 UDP.
    let (driver, ethernet) = sys::channel_create().unwrap();
    sys::channel_write(driver, &[b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0], &[]).unwrap();
    let (peer, service) = sys::channel_create().unwrap();
    let (ready, report) = sys::channel_create().unwrap();
    let netd = dross_rt::bootstrap::spawn(b.handle("module/unix-netd").unwrap(), "asset-check-netd",
        dross_rt::bootstrap::Builder::default().handle("ethernet", ethernet).handle("service", service)
            .handle("services", netadmin.into_raw()).handle("ready", report), u64::MAX).unwrap();
    let mut packet = [0; 64];
    sys::channel_read(ready, &mut packet, &mut [], sys::after_ms(10_000)).unwrap();
    sys::close(ready).unwrap();
    {
        let connection = client.connect("net/datagram", schema::PROTOCOL_NETWORK, directory::ENDPOINT_RIGHTS, soon()).unwrap();
        let mut factory = Network::new(connection.endpoint).unwrap();
        let local = Endpoint::v4([127, 0, 0, 1], 0);
        let mut sender = factory.open_datagram(local, datagram::rights::ALL, soon()).unwrap();
        let mut receiver = factory.open_datagram(local, datagram::rights::ALL, soon()).unwrap();
        let destination = receiver.info(soon()).unwrap().local.unwrap();
        assert_eq!(sender.send_to(destination, b"native Quake UDP", soon()).unwrap(), 16);
        assert_eq!(receiver.receive_wait(64, soon()).unwrap().bytes(), b"native Quake UDP");
    }
    dross_rt::println!("ok: native Quake broker datagram grant exchanges loopback UDP");
    // Match rv-desktop's CPU-only netd shutdown; a closed Ethernet peer is an error exit.
    sys::process_terminate(netd, 0).unwrap();
    assert_eq!(sys::process_wait(netd, sys::after_ms(5000)), Ok(0));
    sys::close(driver).unwrap();
    sys::close(netd).unwrap();
    sys::close(peer).unwrap();
    // The original provider must still receive this offer, rather than the asset fsd.
    let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        let message = owned::receive(provider.as_handle().as_untyped(), Deadline::from_now(Duration::from_secs(10))).unwrap();
        let offer = directory::decode_offer(message).unwrap();
        owned::try_send(provider.as_handle().as_untyped(), directory::offer_reply(offer.id, 0).unwrap()).unwrap();
    }).unwrap();
    drop(client.connect("files", schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, soon()).unwrap());
    worker.join().unwrap();
    assert!(assets.stop());
    sys::process_terminate(broker.as_handle().as_raw(), 0).unwrap();
    assert_eq!(sys::process_wait(broker.as_handle().as_raw(), sys::after_ms(5000)), Ok(0));
    dross_rt::println!("ok: RAM assets preserve home registration and reap fsd/block worker");
    0
}
