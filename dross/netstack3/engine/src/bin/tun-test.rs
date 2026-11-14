//! Raw-IP links added at run time (netd/LINKS.md), as tailscaled's TUN device: two engines joined only by such a
//! link, each with an Ethernet link that goes nowhere. Checks what the link accepts before it is up, its addresses and
//! routes, a 1 MiB TCP transfer and a UDP exchange over IPv6 through it, that taking the link down fails the
//! connections that used it, the limit of four, and that removal leaves nothing behind.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::Handle;
use oscar_netstack3_engine::{
    Config, Endpoint, Endpoint6, Engine, Error, Family, IpEndpoint, Ipv6Config, LinkAddress, Output,
};
use oscar_netstack3_native::TUN_LINKS;
dross_rt::main!(main);
const MS: u64 = 1_000_000;
const BYTES: usize = 1 << 20;
const TAILNET: LinkAddress = LinkAddress::V4([100, 64, 0, 0], 10);
const TAILNET6: LinkAddress = LinkAddress::V6([0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 48);
fn tailnet6(n: u8) -> [u8; 16] {
    [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n]
}

struct Lab {
    e: [Engine; 2],
    now: u64,
    /// IP packets each engine sent on its raw-IP link, and the source addresses they carried.
    carried: usize,
    foreign_source: usize,
}
impl Lab {
    fn new() -> Self {
        let config = |i: u8| Config { mac: [2, 0, 0, 0, 0, i], address: [10, 9, i, 1], prefix: 24, gateway: None, mtu: 1500 };
        let mut e = [Engine::new(config(1), 0).unwrap(), Engine::new(config(2), 0).unwrap()];
        for (n, e) in e.iter_mut().enumerate() {
            let mut a = [0xfd, 0, 0, n as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
            a[3] = n as u8 + 1;
            e.configure_ipv6(Ipv6Config { address: Some(a), prefix: 64, gateway: None }).unwrap();
        }
        Self { e, now: 0, carried: 0, foreign_source: 0 }
    }
    fn step(&mut self) -> bool {
        let mut moved = false;
        for e in &mut self.e {
            let p = e.pump(self.now);
            assert!(!p.failed);
            moved |= p.more_work;
            // The Ethernet links have no peer.
            while e.take_ethernet().is_some() {}
        }
        for from in 0..2 {
            while let Some(output) = self.e[from].tun_take_output(0) {
                let Output::Ip(version, packet) = output else { panic!("an Ethernet frame on a raw-IP link") };
                self.carried += 1;
                let family = match version {
                    net_types::ip::IpVersion::V4 => {
                        if packet[12] != 100 || packet[13] & 0xc0 != 64 {
                            self.foreign_source += 1;
                        }
                        Family::Ipv4
                    }
                    net_types::ip::IpVersion::V6 => {
                        if packet[8..14] != tailnet6(0)[..6] {
                            self.foreign_source += 1;
                        }
                        Family::Ipv6
                    }
                };
                let _ = self.e[1 - from].tun_receive(0, family, &packet);
                moved = true;
            }
        }
        if moved {
            return true;
        }
        match [self.e[0].next_deadline(), self.e[1].next_deadline()].into_iter().flatten().min() {
            Some(t) => {
                self.now = self.now.max(t);
                true
            }
            None => false,
        }
    }
    #[track_caller]
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..5_000_000 {
            if done(self) {
                return;
            }
            assert!(self.step(), "stalled");
        }
        panic!("too many steps")
    }
}

fn main(_bootstrap: Handle) -> i32 {
    let mut lab = Lab::new();
    // A link before it is up, and what it refuses.
    assert_eq!(lab.e[0].tun_add(500), Err(Error::Invalid), "an MTU under 576");
    for (n, e) in lab.e.iter_mut().enumerate() {
        assert_eq!(e.tun_add(1280), Ok(0));
        let me = n as u8 + 1;
        assert_eq!(e.tun_receive(0, Family::Ipv4, &[0x45; 40]), Err(Error::Invalid), "a link that is down takes nothing");
        e.tun_add_address(0, LinkAddress::V4([100, 64, 0, me], 32)).unwrap();
        assert_eq!(e.tun_add_address(0, LinkAddress::V4([100, 64, 0, me], 32)), Err(Error::AddressInUse));
        assert_eq!(e.tun_add_address(0, LinkAddress::V4([10, 9, me, 1], 32)), Err(Error::AddressInUse), "the Ethernet's");
        e.tun_add_address(0, LinkAddress::V6(tailnet6(me), 128)).unwrap();
        assert_eq!(e.tun_add_route(0, LinkAddress::V4([0; 4], 0), 0), Err(Error::Unsupported), "no default route");
        e.tun_add_route(0, TAILNET, 0).unwrap();
        e.tun_add_route(0, TAILNET6, 0).unwrap();
        e.tun_add_route(0, TAILNET, 5).unwrap();
        assert_eq!(e.tun_routes(0).len(), 2, "the same destination again replaces its metric");
        assert_eq!(e.tun_del_route(0, LinkAddress::V4([100, 100, 0, 0], 16)), Err(Error::AddressUnavailable));
        assert_eq!(e.tun_del_address(0, LinkAddress::V4([100, 64, 0, 9], 32)), Err(Error::AddressUnavailable));
        let info = e.links_info();
        let link = info.iter().find(|l| l.index == 4).expect("index 4 for the first raw-IP link");
        assert!(link.raw && !link.up && link.mtu == 1280 && link.addresses.len() == 2, "{:?}", link.addresses);
        e.tun_set_link(0, true).unwrap();
    }

    // TCP from 100.64.0.1 to 100.64.0.2, through the link and not the Ethernet.
    let listener = lab.e[1].create().unwrap();
    lab.e[1].bind(listener, Endpoint { address: [0; 4], port: 80 }).unwrap();
    lab.e[1].listen(listener, 2).unwrap();
    let client = lab.e[0].create().unwrap();
    let remote = Endpoint { address: [100, 64, 0, 2], port: 80 };
    assert_eq!(lab.e[0].connect(client, remote), Err(Error::WouldBlock));
    let mut server = None;
    lab.until(|l| {
        if server.is_none() && l.e[1].readiness(listener).unwrap().accept {
            server = Some(l.e[1].accept(listener).unwrap());
        }
        server.is_some() && l.e[0].connect(client, remote) == Ok(())
    });
    let (server, peer) = server.unwrap();
    assert_eq!(peer.address, [100, 64, 0, 1], "the source is the link's address");
    let data: Vec<u8> = (0..BYTES).map(|n| (n * 13 + 5) as u8).collect();
    let (mut sent, mut got, mut ok) = (0, 0, true);
    let mut scratch = alloc::vec![0u8; 64 << 10];
    lab.until(|l| {
        while sent < BYTES {
            match l.e[0].write(client, &data[sent..]) {
                Ok(n) => sent += n,
                Err(Error::WouldBlock) => break,
                e => panic!("write {e:?}"),
            }
        }
        loop {
            match l.e[1].read(server, &mut scratch, false) {
                Ok(0) => panic!("eof"),
                Ok(n) => {
                    ok &= scratch[..n] == data[got..got + n];
                    got += n;
                }
                Err(Error::WouldBlock) => break,
                e => panic!("read {e:?}"),
            }
        }
        got == BYTES
    });
    assert!(ok, "the bytes differ");
    dross_rt::println!("tun-test: 1 MiB over the link in {} ms, {} packets", lab.now / MS, lab.carried);

    // UDP over IPv6, as a DNS question to a server on the tailnet.
    let a = lab.e[0].create_udp(Family::Ipv6).unwrap();
    let b = lab.e[1].create_udp(Family::Ipv6).unwrap();
    let at = |n: u8, port: u16| IpEndpoint::V6(Endpoint6 { address: tailnet6(n), port, scope_id: 0 });
    lab.e[1].udp_bind(b, at(2, 53)).unwrap();
    assert_eq!(lab.e[0].send_to(a, b"question", Some(at(2, 53))), Ok(8));
    let mut question = None;
    lab.until(|l| {
        question = l.e[1].recv_from(b, &mut scratch, false).ok();
        question.is_some()
    });
    let question = question.unwrap();
    assert!(matches!(question.sender, IpEndpoint::V6(s) if s.address == tailnet6(1)), "{:?}", question.sender);
    assert_eq!(&scratch[..question.copied], b"question");
    assert_eq!(lab.e[1].send_to(b, b"answer", Some(question.sender)), Ok(6));
    let mut answer = None;
    lab.until(|l| {
        answer = l.e[0].recv_from(a, &mut scratch, false).ok();
        answer.is_some()
    });
    assert_eq!(&scratch[..answer.unwrap().copied], b"answer");
    assert_eq!(lab.foreign_source, 0, "every packet on the link came from its addresses");

    // A full raw-IP link holds up no datagram to another link. tailscaled reads its TUN device and sends WireGuard
    // packets out of the Ethernet link through a UDP socket: if those sends waited on the TUN queue, a full one would
    // stop the sends that let tailscaled go on reading it, for good.
    let u = lab.e[0].create_udp(Family::Ipv4).unwrap();
    let peer = IpEndpoint::V4(Endpoint { address: [100, 64, 0, 2], port: 9 });
    for _ in 0..oscar_netstack3_native::MAX_FRAMES + 16 {
        let _ = lab.e[0].send_to(u, b"fill", Some(peer));
        let _ = lab.e[0].pump(lab.now);
    }
    let wired = IpEndpoint::V4(Endpoint { address: [10, 9, 1, 7], port: 9 });
    assert_eq!(lab.e[0].send_to(u, b"wired", Some(wired)), Ok(5), "a full raw-IP link stops a send out of the Ethernet");
    while lab.e[0].tun_take_output(0).is_some() {}
    let _ = lab.e[0].close(u);

    // Down: the connection from its address fails, and nothing more goes out.
    lab.e[0].tun_set_link(0, false).unwrap();
    assert!(!lab.e[0].tun_up(0));
    let carried = lab.carried;
    let mut failed = None;
    lab.until(|l| {
        let _ = l.e[0].write(client, b"after");
        match l.e[0].read(client, &mut scratch, false) {
            Err(Error::WouldBlock) => l.now > 120_000 * MS,
            other => {
                failed = Some(other);
                true
            }
        }
    });
    let failed = failed.expect("the connection fails when its link goes down");
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(lab.carried, carried, "a link that is down sends nothing");
    for id in [client, a] {
        let _ = lab.e[0].close(id);
    }
    for id in [server, listener, b] {
        let _ = lab.e[1].close(id);
    }

    // Four at most; a removed one's number comes back, without its addresses or routes.
    let e = &mut lab.e[0];
    for n in 1..TUN_LINKS {
        assert_eq!(e.tun_add(1500), Ok(n));
    }
    assert_eq!(e.tun_add(1500), Err(Error::NoResources));
    e.tun_remove(0).unwrap();
    assert_eq!(e.tun_add(1280), Ok(0));
    assert!(e.tun_routes(0).is_empty());
    assert!(e.links_info().iter().all(|l| l.index < 4 || l.addresses.is_empty()));
    e.tun_add_address(0, LinkAddress::V4([100, 64, 0, 1], 32)).expect("the address is free again");
    for n in 0..TUN_LINKS {
        e.tun_remove(n).unwrap();
    }
    assert_eq!(e.tun_remove(0), Err(Error::BadSocket));
    lab.now += 60_000 * MS;
    for e in &mut lab.e {
        let _ = e.pump(lab.now);
    }
    drop(lab);
    assert_eq!(oscar_netstack3_native::buffers::grown_bytes(), 0);
    dross_rt::println!("tun-test: ALL PASSED");
    0
}
