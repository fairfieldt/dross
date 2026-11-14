//! Both links on one switched /24, as wired and Wi-Fi on a home network, with a peer on the same subnet. Every frame
//! from the host must leave by the link that owns its source address, with that link's MAC; ARP for an address must
//! be answered only by the link that owns it; and the peer must reach each address at that link's MAC.
use alloc::vec::Vec;
use oscar_netstack3_engine::{Config, Endpoint, Engine, Error, Ipv4Settings, SocketId};

const WIRED_MAC: [u8; 6] = [2, 0, 0, 0, 0xa, 1];
const WIFI_MAC: [u8; 6] = [2, 0, 0, 0, 0xa, 2];
const PEER_MAC: [u8; 6] = [2, 0, 0, 0, 0xa, 9];
const WIRED_IP: [u8; 4] = [192, 168, 0, 206];
const WIFI_IP: [u8; 4] = [192, 168, 0, 27];
const PEER_IP: [u8; 4] = [192, 168, 0, 10];
const ROUTER_IP: [u8; 4] = [192, 168, 0, 1];
const MACS: [[u8; 6]; 3] = [WIRED_MAC, WIFI_MAC, PEER_MAC];

/// A learning switch with three ports: the host's two links and the peer.
pub struct Lan {
    pub host: Engine,
    pub peer: Engine,
    now: u64,
    steps: usize,
    /// Which port each MAC was last seen on.
    learned: Vec<([u8; 6], usize)>,
    /// What went wrong, as found.
    pub faults: Vec<alloc::string::String>,
    /// IPv4 frames from the host: port, source address.
    pub sent: Vec<(usize, [u8; 4])>,
}
impl Lan {
    pub fn new() -> Self {
        let mut host = Engine::new(
            Config { mac: WIRED_MAC, address: WIRED_IP, prefix: 24, gateway: Some(ROUTER_IP), mtu: 1500 },
            0,
        )
        .unwrap();
        host.add_ethernet(WIFI_MAC, 1500).unwrap();
        host.set_ipv4_on(1, Some(Ipv4Settings { address: WIFI_IP, prefix: 24, gateway: Some(ROUTER_IP) })).unwrap();
        host.set_link_on(1, true);
        let peer = Engine::new(
            Config { mac: PEER_MAC, address: PEER_IP, prefix: 24, gateway: Some(ROUTER_IP), mtu: 1500 },
            0,
        )
        .unwrap();
        Self { host, peer, now: 0, steps: 0, learned: Vec::new(), faults: Vec::new(), sent: Vec::new() }
    }
    fn up(&self, port: usize) -> bool {
        port == 2 || self.host.interface_on(port).unwrap().up
    }
    /// Checks one frame from the host against the link it left by.
    fn inspect(&mut self, port: usize, f: &[u8]) {
        let fault = |s: &mut Self, what: alloc::string::String| {
            if s.faults.len() < 16 {
                s.faults.push(what);
            }
        };
        if f[6..12] != MACS[port] {
            fault(self, alloc::format!("link {port} sent from MAC {:02x?}", &f[6..12]));
        }
        let owner = |ip: &[u8]| match ip {
            a if a == WIRED_IP => Some(0),
            a if a == WIFI_IP => Some(1),
            _ => None,
        };
        if f[12..14] == [8, 6] {
            // The sender of any ARP, and the hardware address in it, belong to the link it leaves by.
            if f[22..28] != MACS[port] {
                fault(self, alloc::format!("link {port} ARP names MAC {:02x?}", &f[22..28]));
            }
            if let Some(o) = owner(&f[28..32]).filter(|&o| o != port) {
                fault(self, alloc::format!("link {port} ARP speaks for link {o}'s address {:?}", &f[28..32]));
            }
        } else if f[12..14] == [8, 0] {
            let source: [u8; 4] = f[26..30].try_into().unwrap();
            self.sent.push((port, source));
            if let Some(o) = owner(&source).filter(|&o| o != port) {
                fault(self, alloc::format!("link {port} sent IPv4 from link {o}'s address {source:?}"));
            }
        }
    }
    /// Frames from the peer: those to one of the host's addresses must go to the MAC of the link that owns it.
    fn inspect_peer(&mut self, f: &[u8]) {
        if f[12..14] == [8, 0] {
            let to = &f[30..34];
            let want = if to == WIRED_IP { Some(WIRED_MAC) } else if to == WIFI_IP { Some(WIFI_MAC) } else { None };
            if want.is_some_and(|m| f[..6] != m) && self.faults.len() < 16 {
                self.faults.push(alloc::format!("peer sent {to:?} to MAC {:02x?}", &f[..6]));
            }
        }
    }
    fn deliver(&mut self, port: usize, f: &[u8]) {
        if !self.up(port) {
            return;
        }
        let result = match port {
            2 => self.peer.receive_ethernet(f),
            link => self.host.receive_ethernet_on(link, f),
        };
        // Frames for another MAC on a flooded segment, and IPv6, are refused as a NIC would; nothing else.
        if let Err(e) = result {
            let ours = f[..6] == MACS[port] || f[0] & 1 != 0;
            if ours && f[12..14] != [0x86, 0xdd] && e != Error::Invalid {
                panic!("port {port} refused a frame: {e:?}");
            }
        }
    }
    fn switch(&mut self, from: usize, f: Vec<u8>) {
        let src: [u8; 6] = f[6..12].try_into().unwrap();
        self.learned.retain(|(m, _)| *m != src);
        self.learned.push((src, from));
        let dst: [u8; 6] = f[..6].try_into().unwrap();
        match self.learned.iter().find(|(m, _)| *m == dst).map(|(_, p)| *p) {
            Some(p) if p != from => self.deliver(p, &f),
            Some(_) => {}
            None => {
                for p in (0..3).filter(|&p| p != from) {
                    self.deliver(p, &f);
                }
            }
        }
    }
    fn step(&mut self) -> bool {
        self.steps += 1;
        assert!(self.steps < 400_000, "same-subnet test exceeded event budget");
        let mut more = false;
        for e in [&mut self.host, &mut self.peer] {
            let p = e.pump(self.now);
            assert!(!p.failed);
            more |= p.more_work;
        }
        for port in 0..3 {
            let frame = match port {
                2 => self.peer.take_ethernet(),
                link => self.host.take_ethernet_on(link),
            };
            if let Some(frame) = frame {
                if port < 2 && !self.up(port) {
                    return true;
                }
                if port < 2 {
                    self.inspect(port, &frame);
                } else {
                    self.inspect_peer(&frame);
                }
                self.switch(port, frame);
                return true;
            }
        }
        if more {
            return true;
        }
        match [self.host.next_deadline(), self.peer.next_deadline()].into_iter().flatten().min() {
            Some(next) => {
                self.now = self.now.max(next);
                true
            }
            None => false,
        }
    }
    #[track_caller]
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..400_000 {
            if done(self) {
                return;
            }
            assert!(self.step(), "stalled without a deadline");
        }
        panic!("condition never held")
    }
    fn accept(&mut self, host_side: bool, listener: SocketId) -> SocketId {
        let mut got = None;
        self.until(|lab| {
            let e = if host_side { &mut lab.host } else { &mut lab.peer };
            if e.readiness(listener).unwrap().accept {
                got = Some(e.accept(listener).unwrap().0);
                true
            } else {
                false
            }
        });
        got.unwrap()
    }
    /// Moves `bytes` from one socket to the other in whatever pieces the buffers take.
    fn transfer(&mut self, from_host: bool, from: SocketId, to: SocketId, bytes: usize) {
        let data: Vec<u8> = (0..bytes).map(|n| (n * 7 + 3) as u8).collect();
        let mut sent = 0;
        let mut got = Vec::new();
        let mut scratch = [0; 4096];
        self.until(|lab| {
            let (tx, rx) = if from_host { (&mut lab.host, &mut lab.peer) } else { (&mut lab.peer, &mut lab.host) };
            if sent < data.len() {
                match tx.write(from, &data[sent..]) {
                    Ok(n) => sent += n,
                    Err(Error::WouldBlock) => {}
                    e => panic!("write: {e:?}"),
                }
            }
            loop {
                match rx.read(to, &mut scratch, false) {
                    Ok(0) => panic!("end of stream"),
                    Ok(n) => got.extend_from_slice(&scratch[..n]),
                    Err(Error::WouldBlock) => break,
                    e => panic!("read: {e:?}"),
                }
            }
            got.len() == data.len()
        });
        assert!(got == data, "transfer differs");
    }
    #[track_caller]
    fn clean(&mut self, what: &str) {
        if !self.faults.is_empty() {
            panic!("{what}: {:?}", self.faults);
        }
    }
}

pub fn run() {
    let mut lan = Lan::new();
    // The peer reaches each address, as pinkerton reaches hallow's wired and Wi-Fi addresses.
    let listener = lan.host.create().unwrap();
    lan.host.bind(listener, Endpoint { address: [0; 4], port: 22 }).unwrap();
    lan.host.listen(listener, 4).unwrap();
    for (address, link) in [(WIRED_IP, 0), (WIFI_IP, 1), (WIRED_IP, 0)] {
        let first = lan.sent.len();
        let client = lan.peer.create().unwrap();
        let remote = Endpoint { address, port: 22 };
        assert_eq!(lan.peer.connect(client, remote), Err(Error::WouldBlock));
        let accepted = lan.accept(true, listener);
        lan.until(|lab| lab.peer.connect(client, remote) == Ok(()));
        assert_eq!(lan.host.local_addr(accepted).unwrap().address, address);
        // 3 MB from the host, as the hallow probe pulls, and a little back.
        lan.transfer(true, accepted, client, 3 << 20);
        lan.transfer(false, client, accepted, 64 << 10);
        lan.clean("inbound");
        // `inspect` holds every frame to its link's own address; here, this connection's went by its link.
        let carried = lan.sent[first..].iter().filter(|&&(p, s)| p == link && s == address).count();
        assert!(carried > 1000, "{carried} frames from {address:?} by link {link}");
        let _ = lan.peer.close(client);
        let _ = lan.host.close(accepted);
    }
    // The host connects out: from the wired address, by wired.
    let listener = lan.peer.create().unwrap();
    lan.peer.bind(listener, Endpoint { address: [0; 4], port: 9 }).unwrap();
    lan.peer.listen(listener, 4).unwrap();
    let client = lan.host.create().unwrap();
    let remote = Endpoint { address: PEER_IP, port: 9 };
    assert_eq!(lan.host.connect(client, remote), Err(Error::WouldBlock));
    let accepted = lan.accept(false, listener);
    lan.until(|lab| lab.host.connect(client, remote) == Ok(()));
    assert_eq!(lan.host.local_addr(client).unwrap().address, WIRED_IP);
    lan.transfer(true, client, accepted, 256 << 10);
    lan.clean("outbound");
    // Wired is up but far worse (netd's probe): new connections leave from the Wi-Fi address, by Wi-Fi, and the
    // connection already made keeps to wired. Then wired is good again, and new ones go by wired.
    let wired = (client, accepted);
    lan.host.avoid_link(Some(0));
    assert_eq!((lan.host.active_link(), lan.host.preferred_link()), (Some(1), Some(1)));
    for (expected, link) in [(WIFI_IP, 1), (WIRED_IP, 0)] {
        let first = lan.sent.len();
        let client = lan.host.create().unwrap();
        assert_eq!(lan.host.connect(client, remote), Err(Error::WouldBlock));
        let accepted = lan.accept(false, listener);
        lan.until(|lab| lab.host.connect(client, remote) == Ok(()));
        assert_eq!(lan.host.local_addr(client).unwrap().address, expected);
        lan.transfer(true, client, accepted, 256 << 10);
        let carried = lan.sent[first..].iter().filter(|&&(p, s)| p == link && s == expected).count();
        assert!(carried > 100, "{carried} frames from {expected:?} by link {link}");
        let first = lan.sent.len();
        lan.transfer(true, wired.0, wired.1, 64 << 10);
        assert!(lan.sent[first..].iter().all(|&(p, s)| p == 0 && s == WIRED_IP), "the older connection moved");
        lan.clean("outbound with wired avoided, then not");
        lan.host.avoid_link(None);
        assert_eq!(lan.host.active_link(), Some(0));
    }
    // Wired goes down: new connections leave from the Wi-Fi address, by Wi-Fi.
    lan.host.set_link_on(0, false);
    let client = lan.host.create().unwrap();
    assert_eq!(lan.host.connect(client, remote), Err(Error::WouldBlock));
    let accepted = lan.accept(false, listener);
    lan.until(|lab| lab.host.connect(client, remote) == Ok(()));
    assert_eq!(lan.host.local_addr(client).unwrap().address, WIFI_IP);
    lan.transfer(true, client, accepted, 256 << 10);
    lan.clean("outbound with wired down");
    dross_rt::println!("two-link-test: PASS same subnet, {} host frames checked", lan.sent.len());
}
