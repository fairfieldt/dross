//! One engine with two Ethernet links, as wired and Wi-Fi, and a server behind a router on both networks.
//! Checks the default route prefers the first link, moves to the second while the first is down and back when it
//! returns; that connections keep the link whose address they use; and that a link going down stops only its own.
#![no_std]
#![recursion_limit = "256"]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::Handle;
use oscar_netstack3_engine::{
    Config, Endpoint, Engine, Error, Family, IpEndpoint, Ipv4Settings, SocketId,
};
dross_rt::main!(main);
#[path = "two-link-test/same_subnet.rs"]
mod same_subnet;
const WIRED_MAC: [u8; 6] = [2, 0, 0, 0, 1, 10];
const WIFI_MAC: [u8; 6] = [2, 0, 0, 0, 2, 10];
const SERVER_MAC: [u8; 6] = [2, 0, 0, 0, 3, 5];
/// The router's MAC on each network: wired, Wi-Fi, the server's.
const ROUTER_MAC: [[u8; 6]; 3] = [[2, 0, 0, 0, 1, 1], [2, 0, 0, 0, 2, 1], [2, 0, 0, 0, 3, 1]];
const ROUTER_IP: [[u8; 4]; 3] = [[192, 0, 2, 1], [198, 51, 100, 1], [203, 0, 113, 1]];
const WIRED_IP: [u8; 4] = [192, 0, 2, 10];
const WIFI_IP: [u8; 4] = [198, 51, 100, 10];
const SERVER_IP: [u8; 4] = [203, 0, 113, 5];
const SERVER: Endpoint = Endpoint { address: SERVER_IP, port: 7000 };

/// Ports of the router: 0 and 1 are the host's links, 2 the server's.
struct Lab {
    host: Engine,
    server: Engine,
    now: u64,
    steps: usize,
    /// IPv4 packets the router forwarded: ingress port, source, destination.
    forwarded: Vec<(usize, [u8; 4], [u8; 4])>,
    /// Frames the host refused, as its link was down.
    refused: usize,
}
fn arp_reply(request: &[u8], mac: [u8; 6]) -> Vec<u8> {
    let mut f = Vec::with_capacity(42);
    f.extend_from_slice(&request[6..12]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 2]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&request[38..42]);
    f.extend_from_slice(&request[22..28]);
    f.extend_from_slice(&request[28..32]);
    f
}
impl Lab {
    fn new() -> Self {
        let mut host = Engine::new(
            Config { mac: WIRED_MAC, address: WIRED_IP, prefix: 24, gateway: Some(ROUTER_IP[0]), mtu: 1500 },
            0,
        )
        .unwrap();
        assert_eq!(host.links(), 1);
        host.add_ethernet(WIFI_MAC, 1500).unwrap();
        assert_eq!(host.add_ethernet([2, 0, 0, 0, 9, 9], 1500), Err(Error::Invalid));
        assert_eq!(host.links(), 2);
        assert!(!host.interface_on(1).unwrap().up);
        // No address shared between links.
        assert_eq!(
            host.set_ipv4_on(1, Some(Ipv4Settings { address: WIRED_IP, prefix: 24, gateway: None })),
            Err(Error::Invalid)
        );
        host.set_ipv4_on(1, Some(Ipv4Settings { address: WIFI_IP, prefix: 24, gateway: Some(ROUTER_IP[1]) }))
            .unwrap();
        let server = Engine::new(
            Config { mac: SERVER_MAC, address: SERVER_IP, prefix: 24, gateway: Some(ROUTER_IP[2]), mtu: 1500 },
            0,
        )
        .unwrap();
        Self { host, server, now: 0, steps: 0, forwarded: Vec::new(), refused: 0 }
    }
    fn deliver(&mut self, port: usize, frame: &[u8]) {
        match port {
            2 => self.server.receive_ethernet(frame).unwrap(),
            link => match self.host.receive_ethernet_on(link, frame) {
                Ok(()) => {}
                Err(Error::Invalid) if !self.host.interface_on(link).unwrap().up => self.refused += 1,
                e => panic!("host refused a frame on link {link}: {e:?}"),
            },
        }
    }
    /// What the router does with a frame from one port.
    fn route(&mut self, port: usize, frame: Vec<u8>) {
        if frame[12..14] == [8, 6] {
            if frame[20..22] == [0, 1] && frame[38..42] == ROUTER_IP[port] {
                let reply = arp_reply(&frame, ROUTER_MAC[port]);
                self.deliver(port, &reply);
            }
            return;
        }
        assert_eq!(frame[12..14], [8, 0], "port {port} sent a frame that isn't IPv4 or ARP");
        assert_eq!(frame[..6], ROUTER_MAC[port], "port {port} sent to a host on its network, not the router");
        let source: [u8; 4] = frame[26..30].try_into().unwrap();
        let destination: [u8; 4] = frame[30..34].try_into().unwrap();
        self.forwarded.push((port, source, destination));
        let (out, mac) = match destination {
            WIRED_IP => (0, WIRED_MAC),
            WIFI_IP => (1, WIFI_MAC),
            SERVER_IP => (2, SERVER_MAC),
            _ => panic!("nowhere to forward {destination:?}"),
        };
        let mut f = frame;
        f[..6].copy_from_slice(&mac);
        f[6..12].copy_from_slice(&ROUTER_MAC[out]);
        // A link that's down from the host's side is down from the router's as well.
        if out < 2 && !self.host.interface_on(out).unwrap().up {
            return;
        }
        self.deliver(out, &f);
    }
    fn step(&mut self) -> bool {
        self.steps += 1;
        assert!(self.steps < 100_000, "two-link test exceeded event budget");
        let mut more = false;
        for e in [&mut self.host, &mut self.server] {
            let p = e.pump(self.now);
            assert!(!p.failed);
            more |= p.more_work;
        }
        for port in 0..3 {
            let frame = match port {
                2 => self.server.take_ethernet(),
                link => self.host.take_ethernet_on(link),
            };
            if let Some(frame) = frame {
                // netd drops what the stack sends to a link that is down.
                if port == 2 || self.host.interface_on(port).unwrap().up {
                    self.route(port, frame);
                }
                return true;
            }
        }
        if more {
            return true;
        }
        let next = [self.host.next_deadline(), self.server.next_deadline()].into_iter().flatten().min();
        match next {
            Some(next) => {
                assert!(next >= self.now);
                self.now = next;
                true
            }
            None => false,
        }
    }
    #[track_caller]
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..100_000 {
            if done(self) {
                return;
            }
            assert!(self.step(), "engines stalled without a deadline");
        }
        panic!("condition never held")
    }
    fn connect(&mut self) -> SocketId {
        let client = self.host.create().unwrap();
        assert_eq!(self.host.connect(client, SERVER), Err(Error::WouldBlock));
        self.until(|lab| lab.host.connect(client, SERVER) == Ok(()));
        client
    }
    fn accept(&mut self, listener: SocketId) -> SocketId {
        let mut accepted = None;
        self.until(|lab| {
            if lab.server.readiness(listener).unwrap().accept {
                accepted = Some(lab.server.accept(listener).unwrap().0);
                true
            } else {
                false
            }
        });
        accepted.unwrap()
    }
    /// Sends from one side to the other and returns the ports that carried it.
    fn exchange(&mut self, client: SocketId, server: SocketId, tag: u8) -> Vec<usize> {
        let first = self.forwarded.len();
        let request = [tag; 300];
        assert_eq!(self.host.write(client, &request), Ok(request.len()));
        self.read(false, server, &request);
        let reply = [tag ^ 0xff; 200];
        assert_eq!(self.server.write(server, &reply), Ok(reply.len()));
        self.read(true, client, &reply);
        let mut ports: Vec<usize> = self.forwarded[first..].iter().map(|f| f.0).filter(|&p| p < 2).collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }
    fn read(&mut self, host: bool, socket: SocketId, expected: &[u8]) {
        let mut got = Vec::new();
        let mut scratch = [0; 2048];
        self.until(|lab| {
            let e = if host { &mut lab.host } else { &mut lab.server };
            match e.read(socket, &mut scratch, false) {
                Ok(n) => {
                    assert!(n > 0, "unexpected end of stream");
                    got.extend_from_slice(&scratch[..n]);
                }
                Err(Error::WouldBlock) => {}
                e => panic!("read failed: {e:?}"),
            }
            got.len() >= expected.len()
        });
        assert_eq!(got, expected);
    }
    fn local(&mut self, socket: SocketId) -> [u8; 4] {
        self.host.local_addr(socket).unwrap().address
    }
}

fn switching() {
    let mut lab = Lab::new();
    let listener = lab.server.create().unwrap();
    lab.server.bind(listener, Endpoint { address: [0; 4], port: SERVER.port }).unwrap();
    lab.server.listen(listener, 8).unwrap();

    // Wired is up, Wi-Fi is still joining: everything goes by wired.
    assert_eq!(lab.host.active_link(), Some(0));
    let wired = lab.connect();
    let wired_server = lab.accept(listener);
    assert_eq!(lab.local(wired), WIRED_IP);
    assert_eq!(lab.exchange(wired, wired_server, 1), [0]);

    // Wi-Fi comes up. Wired stays the default.
    lab.host.set_link_on(1, true);
    assert_eq!(lab.host.active_link(), Some(0));
    assert_eq!(lab.host.preferred_link(), Some(0));
    assert_eq!(lab.exchange(wired, wired_server, 2), [0]);
    let second = lab.connect();
    let second_server = lab.accept(listener);
    assert_eq!(lab.local(second), WIRED_IP);
    assert_eq!(lab.exchange(second, second_server, 9), [0]);

    // A socket bound to the Wi-Fi address leaves by Wi-Fi while wired is the default.
    let bound = lab.host.create().unwrap();
    lab.host.bind(bound, Endpoint { address: WIFI_IP, port: 0 }).unwrap();
    assert_eq!(lab.host.connect(bound, SERVER), Err(Error::WouldBlock));
    lab.until(|lab| lab.host.connect(bound, SERVER) == Ok(()));
    let bound_server = lab.accept(listener);
    assert_eq!(lab.exchange(bound, bound_server, 3), [1]);

    // Wired goes down: its connections stop, the Wi-Fi one goes on, and new ones go by Wi-Fi.
    lab.host.set_link_on(0, false);
    assert_eq!(lab.host.active_link(), Some(1));
    assert_eq!(lab.host.preferred_link(), Some(1));
    assert!(lab.host.readiness(wired).unwrap().error);
    assert_eq!(lab.host.take_error(wired), Ok(Some(Error::NoRoute)));
    assert_eq!(lab.host.take_error(second), Ok(Some(Error::NoRoute)));
    assert_eq!(lab.exchange(bound, bound_server, 4), [1]);
    let wifi = lab.connect();
    let wifi_server = lab.accept(listener);
    assert_eq!(lab.local(wifi), WIFI_IP);
    assert_eq!(lab.exchange(wifi, wifi_server, 5), [1]);

    // Wired returns: it is the default again, and the Wi-Fi connection keeps to Wi-Fi.
    lab.host.set_link_on(0, true);
    assert_eq!(lab.host.active_link(), Some(0));
    assert_eq!(lab.exchange(wifi, wifi_server, 6), [1]);
    let back = lab.connect();
    let back_server = lab.accept(listener);
    assert_eq!(lab.local(back), WIRED_IP);
    assert_eq!(lab.exchange(back, back_server, 7), [0]);

    // Wi-Fi goes down: only its connections stop.
    lab.host.set_link_on(1, false);
    assert_eq!(lab.host.take_error(wifi), Ok(Some(Error::NoRoute)));
    assert_eq!(lab.host.take_error(bound), Ok(Some(Error::NoRoute)));
    assert_eq!(lab.exchange(back, back_server, 8), [0]);

    // Both down: nothing leaves, as with one link.
    lab.host.set_link_on(0, false);
    assert_eq!(lab.host.take_error(back), Ok(Some(Error::NoRoute)));
    let none = lab.host.create().unwrap();
    assert_eq!(lab.host.connect(none, SERVER), Err(Error::NoRoute));
    assert_eq!(lab.host.active_link(), Some(0));
    assert_eq!(lab.host.preferred_link(), Some(0));
    dross_rt::println!("two-link-test: PASS switching, {} frames refused while down", lab.refused);
}

/// The server connects in to the Wi-Fi address while wired is the default: the answers leave by Wi-Fi.
fn inbound() {
    let mut lab = Lab::new();
    lab.host.set_link_on(1, true);
    let listener = lab.host.create().unwrap();
    lab.host.bind(listener, Endpoint { address: [0; 4], port: 8000 }).unwrap();
    lab.host.listen(listener, 4).unwrap();
    for (address, port) in [(WIFI_IP, 1), (WIRED_IP, 0)] {
        let first = lab.forwarded.len();
        let client = lab.server.create().unwrap();
        let remote = Endpoint { address, port: 8000 };
        assert_eq!(lab.server.connect(client, remote), Err(Error::WouldBlock));
        let mut accepted = None;
        lab.until(|lab| {
            if lab.host.readiness(listener).unwrap().accept {
                accepted = Some(lab.host.accept(listener).unwrap().0);
                true
            } else {
                false
            }
        });
        let accepted = accepted.unwrap();
        lab.until(|lab| lab.server.connect(client, remote) == Ok(()));
        assert_eq!(lab.local(accepted), address);
        let request = [port as u8 + 40; 100];
        assert_eq!(lab.host.write(accepted, &request), Ok(100));
        lab.read(false, client, &request);
        assert!(
            lab.forwarded[first..].iter().filter(|f| f.0 < 2).all(|f| f.0 == port && f.1 == address),
            "answers to {address:?} left by another link"
        );
    }
    dross_rt::println!("two-link-test: PASS inbound");
}

/// Unconnected UDP follows the default route; a lease lost on one link leaves the other alone.
fn datagrams_and_addresses() {
    let mut lab = Lab::new();
    lab.host.set_link_on(1, true);
    let target = IpEndpoint::V4(Endpoint { address: SERVER_IP, port: 9000 });
    let receiver = lab.server.create_udp(Family::Ipv4).unwrap();
    lab.server.udp_bind(receiver, IpEndpoint::V4(Endpoint { address: [0; 4], port: 9000 })).unwrap();
    let sender = lab.host.create_udp(Family::Ipv4).unwrap();
    for (link, expected) in [(None, WIRED_IP), (Some(0), WIFI_IP)] {
        if let Some(link) = link {
            lab.host.set_link_on(link, false);
        }
        lab.host.send_to(sender, b"ping", Some(target)).unwrap();
        let mut out = [0; 16];
        let mut from = None;
        lab.until(|lab| match lab.server.recv_from(receiver, &mut out, false) {
            Ok(read) => {
                from = Some(read.sender);
                true
            }
            Err(Error::WouldBlock) => false,
            e => panic!("receive failed: {e:?}"),
        });
        let Some(IpEndpoint::V4(from)) = from else { panic!("no sender") };
        assert_eq!(from.address, expected);
    }
    lab.host.set_link_on(0, true);
    // The Wi-Fi lease goes: the default stays on wired and a wired connection is untouched.
    let listener = lab.server.create().unwrap();
    lab.server.bind(listener, Endpoint { address: [0; 4], port: SERVER.port }).unwrap();
    lab.server.listen(listener, 4).unwrap();
    let wired = lab.connect();
    let wired_server = lab.accept(listener);
    lab.host.set_ipv4_on(1, None).unwrap();
    assert_eq!(lab.host.interface_on(1).unwrap().address, [0; 4]);
    assert_eq!(lab.exchange(wired, wired_server, 9), [0]);
    // Wired loses its lease while Wi-Fi has one: Wi-Fi takes the default.
    lab.host.set_ipv4_on(1, Some(Ipv4Settings { address: WIFI_IP, prefix: 24, gateway: Some(ROUTER_IP[1]) }))
        .unwrap();
    lab.host.set_ipv4_on(0, None).unwrap();
    assert_eq!(lab.host.take_error(wired), Ok(Some(Error::NoRoute)));
    assert_eq!(lab.host.active_link(), Some(1));
    let wifi = lab.connect();
    let wifi_server = lab.accept(listener);
    assert_eq!(lab.local(wifi), WIFI_IP);
    assert_eq!(lab.exchange(wifi, wifi_server, 10), [1]);
    // An IPv6 frame on the second link is refused: it carries IPv4 only.
    let mut v6 = [0u8; 54];
    v6[..6].copy_from_slice(&WIFI_MAC);
    v6[12..14].copy_from_slice(&[0x86, 0xdd]);
    v6[14] = 0x60;
    assert_eq!(lab.host.receive_ethernet_on(1, &v6), Err(Error::Invalid));
    assert_eq!(lab.host.receive_ethernet_on(2, &v6), Err(Error::Invalid));
    assert!(lab.host.take_ethernet_on(2).is_none());
    drop(lab);
    dross_rt::println!("two-link-test: PASS datagrams and addresses");
}

/// Without a second link, routing is as it always was: the one link keeps its routes while down.
fn one_link() {
    let mut e = Engine::new(
        Config { mac: WIRED_MAC, address: WIRED_IP, prefix: 24, gateway: Some(ROUTER_IP[0]), mtu: 1500 },
        0,
    )
    .unwrap();
    assert_eq!(e.links(), 1);
    assert_eq!(e.active_link(), Some(0));
    e.set_link(false);
    assert_eq!(e.active_link(), Some(0));
    let s = e.create().unwrap();
    assert_eq!(e.connect(s, SERVER), Err(Error::NoRoute));
    e.set_link(true);
    let s = e.create().unwrap();
    assert_eq!(e.connect(s, SERVER), Err(Error::WouldBlock));
    let frame = e.take_ethernet().expect("ARP for the router");
    assert_eq!(frame[12..14], [8, 6]);
    assert_eq!(frame[38..42], ROUTER_IP[0]);
    assert!(e.take_ethernet_on(1).is_none());
    dross_rt::println!("two-link-test: PASS one link");
}

fn main(_bootstrap: Handle) -> i32 {
    dross_rt::println!("two-link-test: wired and Wi-Fi links in one engine");
    one_link();
    switching();
    inbound();
    datagrams_and_addresses();
    same_subnet::run();
    dross_rt::println!("two-link-test: ALL PASSED");
    0
}
