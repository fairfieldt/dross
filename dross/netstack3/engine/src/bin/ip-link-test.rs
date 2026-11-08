#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::Handle;
use oscar_netstack3_engine::{
    Endpoint, Endpoint6, Engine, Error, Family, IpConfig, IpEndpoint, Output, Shutdown, SocketId,
};
dross_rt::main!(main);
const MS: u64 = 1_000_000;
fn global(n: u8) -> [u8; 16] {
    [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n]
}
fn v6(a: [u8; 16], port: u16, scope: u32) -> IpEndpoint {
    IpEndpoint::V6(Endpoint6 {
        address: a,
        port,
        scope_id: scope,
    })
}
fn v4(n: u8, port: u16) -> IpEndpoint {
    IpEndpoint::V4(Endpoint {
        address: [192, 0, 2, n],
        port,
    })
}
struct Lab {
    e: [Engine; 2],
    now: u64,
    mtu: usize,
    drop_syn: bool,
    drop_data: bool,
}
impl Lab {
    fn new(families: u8, mtu: u32) -> Self {
        let make = |n| {
            Engine::new_ip(
                IpConfig {
                    address: if families & 1 != 0 {
                        Some([192, 0, 2, n])
                    } else {
                        None
                    },
                    address6: if families & 2 != 0 {
                        Some(global(n))
                    } else {
                        None
                    },
                    mtu,
                },
                0,
            )
            .unwrap()
        };
        Self {
            e: [make(1), make(2)],
            now: 0,
            mtu: mtu as usize,
            drop_syn: true,
            drop_data: true,
        }
    }
    fn step(&mut self) {
        for e in &mut self.e {
            assert!(!e.pump(self.now).failed);
        }
        for sender in 0..2 {
            for _ in 0..64 {
                let Some(out) = self.e[sender].take_output() else {
                    break;
                };
                let Output::Ip(version, p) = out else {
                    panic!("Ethernet output on IP link")
                };
                assert!(p.len() <= self.mtu);
                let family = match version {
                    net_types::ip::IpVersion::V4 => Family::Ipv4,
                    net_types::ip::IpVersion::V6 => Family::Ipv6,
                };
                assert!(oscar_netstack3_engine::valid_ip(family, &p));
                let (proto, at) = if family == Family::Ipv4 {
                    (p[9], (p[0] as usize & 15) * 4)
                } else {
                    (p[6], 40)
                };
                if sender == 0 && proto == 6 {
                    if self.drop_syn && p[at + 13] & 2 != 0 {
                        self.drop_syn = false;
                        continue;
                    }
                    let head = (p[at + 12] as usize >> 4) * 4;
                    if self.drop_data && p.len() > at + head {
                        self.drop_data = false;
                        continue;
                    }
                }
                self.e[1 - sender].receive_ip(family, &p).unwrap();
            }
        }
        self.now += MS;
    }
    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }
    fn receive(
        &mut self,
        n: usize,
        id: SocketId,
        out: &mut [u8],
        peek: bool,
    ) -> oscar_netstack3_engine::DatagramRead {
        for _ in 0..5000 {
            match self.e[n].recv_from(id, out, peek) {
                Ok(x) => return x,
                Err(Error::WouldBlock) => self.step(),
                other => panic!("datagram receive: {:?}", other),
            }
        }
        panic!("UDP deadline exceeded")
    }
    fn connect(
        &mut self,
        client: usize,
        server: usize,
        remote: IpEndpoint,
        port: u16,
    ) -> (SocketId, SocketId, SocketId) {
        let family = remote.family();
        let l = self.e[server].create_tcp(family).unwrap();
        let wildcard = match family {
            Family::Ipv4 => IpEndpoint::V4(Endpoint {
                address: [0; 4],
                port,
            }),
            Family::Ipv6 => v6([0; 16], port, 0),
        };
        self.e[server].bind_ip(l, wildcard).unwrap();
        self.e[server].listen(l, 2).unwrap();
        let c = self.e[client].create_tcp(family).unwrap();
        assert_eq!(self.e[client].connect_ip(c, remote), Err(Error::WouldBlock));
        let mut accepted = None;
        for _ in 0..5000 {
            self.step();
            if accepted.is_none() {
                match self.e[server].accept_ip(l) {
                    Ok((s, _)) => accepted = Some(s),
                    Err(Error::WouldBlock) => {}
                    x => panic!("accept: {:?}", x),
                }
            }
            if accepted.is_some() && self.e[client].connect_ip(c, remote) == Ok(()) {
                return (c, accepted.unwrap(), l);
            }
        }
        panic!("TCP6 deadline exceeded")
    }
}
fn udp(family: Family, families: u8, mtu: u32) {
    let mut lab = Lab::new(families, mtu);

    let a = lab.e[0].create_udp(family).unwrap();
    let b = lab.e[1].create_udp(family).unwrap();
    let wildcard = match family {
        Family::Ipv4 => IpEndpoint::V4(Endpoint {
            address: [0; 4],
            port: 24000,
        }),
        Family::Ipv6 => v6([0; 16], 24000, 0),
    };
    lab.e[1].udp_bind(b, wildcard).unwrap();
    let remote = match family {
        Family::Ipv4 => v4(2, 24000),
        Family::Ipv6 => v6(global(2), 24000, 0),
    };
    assert_eq!(lab.e[0].send_to(a, b"whole-datagram", Some(remote)), Ok(14));
    let mut buf = [0; 4];
    let m = lab.receive(1, b, &mut buf, true);
    assert_eq!(m.copied, 4);
    assert_eq!(m.original_len, 14);
    assert!(m.truncated);
    assert_eq!(&buf, b"whol");
    assert_eq!(m.local, remote);
    assert_eq!(m.interface, 1);
    let mut all = [0; 64];
    let m2 = lab.receive(1, b, &mut all, false);
    assert_eq!(m2.original_len, 14);
    assert!(!m2.truncated);
    assert_eq!(&all[..14], b"whole-datagram");
    assert_eq!(m2.sender, m.sender);
    assert_eq!(
        lab.e[1].recv_from(b, &mut all, false),
        Err(Error::WouldBlock)
    );
    assert_eq!(lab.e[1].send_to(b, b"", Some(m.sender)), Ok(0));
    let empty = lab.receive(0, a, &mut all, false);
    assert_eq!(empty.copied, 0);
    assert_eq!(empty.original_len, 0);
    assert!(!empty.truncated);
    assert_eq!(empty.sender, remote);
    lab.e[0].udp_connect(a, Some(remote)).unwrap();
    assert_eq!(lab.e[0].peer_addr_ip(a), Ok(remote));
    assert_eq!(lab.e[0].send_to(a, b"connected", None), Ok(9));
    assert_eq!(lab.receive(1, b, &mut all, false).copied, 9);
    lab.e[0].udp_connect(a, None).unwrap();
    assert_eq!(lab.e[0].send_to(a, b"x", None), Err(Error::NotConnected));
    let limit = mtu as usize - if family == Family::Ipv4 { 28 } else { 48 };
    let max = alloc::vec![0x59;limit];
    assert_eq!(lab.e[0].send_to(a, &max, Some(remote)), Ok(limit));
    let mut large = alloc::vec![0;limit];
    assert_eq!(lab.receive(1, b, &mut large, false).copied, limit);
    assert_eq!(large, max);
    assert_eq!(
        lab.e[0].send_to(a, &alloc::vec![0;limit+1], Some(remote)),
        Err(Error::MessageTooLarge)
    );
    let over = [0; 1501];
    assert_eq!(
        lab.e[0].send_to(a, &over, Some(remote)),
        Err(Error::MessageTooLarge)
    );
    for n in 0..40 {
        assert_eq!(lab.e[0].send_to(a, &[n], Some(remote)), Ok(1));
        lab.steps(2);
    }
    assert_eq!(lab.e[1].udp_queue_usage(b), Ok((16, 16, 24)));
    for n in 0..16 {
        let m = lab.receive(1, b, &mut all, false);
        assert_eq!(m.copied, 1);
        assert_eq!(all[0], n);
    }
    assert_eq!(
        lab.e[1].recv_from(b, &mut all, false),
        Err(Error::WouldBlock)
    );
    lab.e[1].shutdown(b, Shutdown::Read).unwrap();
    assert_eq!(lab.e[0].send_to(a, b"discard", Some(remote)), Ok(7));
    lab.steps(10);
    assert_eq!(lab.e[1].udp_queue_usage(b).unwrap().0, 0);
    assert_eq!(
        lab.e[1].recv_from(b, &mut all, false),
        Err(Error::BrokenPipe)
    );
    lab.e[0].abort(a).unwrap();
    lab.e[1].close(b).unwrap();
    dross_rt::println!(
        "ip-link-test: UDP {:?} linklocal={} packet metadata peek truncation empty connect disconnect RX cap shutdown PASS",
        family,
        false
    );
}
fn tcp(family: Family, families: u8, mtu: u32) {
    let mut lab = Lab::new(families, mtu);
    let remote = if family == Family::Ipv4 {
        v4(2, 23001)
    } else {
        v6(global(2), 23001, 0)
    };
    let (c, s, l) = lab.connect(0, 1, remote, 23001);
    let data: Vec<u8> = (0..100_003).map(|n| (n * 37) as u8).collect();
    let (mut sent, mut got) = (0, 0);
    let mut buf = [0; 997];
    for _ in 0..20000 {
        if sent < data.len() {
            match lab.e[0].write(c, &data[sent..]) {
                Ok(n) => sent += n,
                Err(Error::WouldBlock) => {}
                x => panic!("write {:?}", x),
            }
        }
        lab.step();
        match lab.e[1].read(s, &mut buf, false) {
            Ok(n) => {
                assert_eq!(&buf[..n], &data[got..got + n]);
                got += n;
            }
            Err(Error::WouldBlock) => {}
            x => panic!("read {:?}", x),
        }
        if got == data.len() {
            break;
        }
    }
    assert_eq!(got, data.len());
    assert!(!lab.drop_syn && !lab.drop_data);
    lab.e[0].shutdown(c, Shutdown::Write).unwrap();
    let mut eof = false;
    for _ in 0..5000 {
        lab.step();
        if lab.e[1].read(s, &mut buf, false) == Ok(0) {
            eof = true;
            break;
        }
    }
    assert!(eof);
    lab.e[0].set_link(false);
    assert!(lab.e[0].readiness(c).unwrap().error);
    assert!(lab.e[0].take_output().is_none());
    // Provider-assigned self addresses still deliver locally while external link is down.
    let local = match family {
        Family::Ipv4 => v4(1, 24111),
        Family::Ipv6 => v6(global(1), 24111, 0),
    };
    let u = lab.e[0].create_udp(family).unwrap();
    lab.e[0].udp_bind(u, local).unwrap();
    lab.e[0].send_to(u, b"self", Some(local)).unwrap();
    let m = lab.receive(0, u, &mut buf, false);
    assert_eq!(&buf[..m.copied], b"self");
    assert_eq!(m.interface, if family == Family::Ipv4 { 1 } else { 2 });
    lab.e[0].close(u).unwrap();
    lab.e[0].set_link(true);
    lab.e[1].close(s).unwrap();
    lab.e[0].close(c).unwrap();
    lab.e[1].close(l).unwrap();
    let next = match remote {
        IpEndpoint::V4(mut e) => {
            e.port = 23002;
            IpEndpoint::V4(e)
        }
        IpEndpoint::V6(mut e) => {
            e.port = 23002;
            IpEndpoint::V6(e)
        }
    };
    let (c, s, l) = lab.connect(0, 1, next, 23002);
    lab.e[0].abort(c).unwrap();
    lab.e[1].abort(s).unwrap();
    lab.e[1].close(l).unwrap();
    dross_rt::println!(
        "ip-link-test: TCP {:?} families={} mtu={} 100003 bytes loss half-close link-down PASS",
        family,
        families,
        mtu
    );
}
fn pending_link(family: Family) {
    let mut lab = Lab::new(3, 1500);
    lab.drop_syn = false;
    lab.drop_data = false;
    let remote = if family == Family::Ipv4 {
        v4(2, 25111)
    } else {
        v6(global(2), 25111, 0)
    };
    let l = lab.e[1].create_tcp(family).unwrap();
    lab.e[1].bind_ip(l, remote).unwrap();
    lab.e[1].listen(l, 2).unwrap();
    let c = lab.e[0].create_tcp(family).unwrap();
    assert_eq!(lab.e[0].connect_ip(c, remote), Err(Error::WouldBlock));
    lab.steps(20);
    assert!(lab.e[1].readiness(l).unwrap().accept);
    lab.e[1].set_link(false);
    lab.e[1].set_link(true);
    lab.steps(20);
    assert_eq!(lab.e[1].accept_ip(l), Err(Error::WouldBlock));
    lab.e[0].abort(c).unwrap();
    let c = lab.e[0].create_tcp(family).unwrap();
    assert_eq!(lab.e[0].connect_ip(c, remote), Err(Error::WouldBlock));
    lab.steps(20);
    let (s, _) = lab.e[1].accept_ip(l).unwrap();
    lab.e[0].abort(c).unwrap();
    lab.e[1].abort(s).unwrap();
    lab.e[1].close(l).unwrap();
    dross_rt::println!(
        "ip-link-test: {:?} generation retires unaccepted children and preserves listener PASS",
        family
    );
}

fn main(_: Handle) -> i32 {
    let mut lab = Lab::new(2, 1280);
    let addr = |n| [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n];
    for n in 0..2 {
        lab.e[n] = Engine::new_ip(
            IpConfig {
                address: None,
                address6: Some(addr(n as u8 + 1)),
                mtu: 1280,
            },
            0,
        )
        .unwrap();
        assert_eq!(
            lab.e[n].ipv6_link_local().unwrap().address,
            addr(n as u8 + 1)
        );
    }
    let a = lab.e[0].create_udp(Family::Ipv6).unwrap();
    let b = lab.e[1].create_udp(Family::Ipv6).unwrap();
    lab.e[1].udp_bind(b, v6(addr(2), 26001, 1)).unwrap();
    lab.e[0]
        .send_to(a, b"scope", Some(v6(addr(2), 26001, 1)))
        .unwrap();
    let mut bytes = [0; 8];
    let m = lab.receive(1, b, &mut bytes, false);
    assert!(
        matches!(m.sender,IpEndpoint::V6(e) if e.address==addr(1) && e.scope_id==1 && e.port!=0)
    );
    assert_eq!(&bytes[..m.copied], b"scope");
    lab.e[0].close(a).unwrap();
    lab.e[1].close(b).unwrap();
    pending_link(Family::Ipv4);
    pending_link(Family::Ipv6);
    assert!(
        Engine::new_ip(
            IpConfig {
                address: None,
                address6: None,
                mtu: 1500
            },
            0
        )
        .is_err()
    );
    assert!(
        Engine::new_ip(
            IpConfig {
                address: None,
                address6: Some(global(1)),
                mtu: 1279
            },
            0
        )
        .is_err()
    );
    for family in [Family::Ipv4, Family::Ipv6] {
        let mut lab = Lab::new(3, 1500);
        assert!(lab.e[0].receive_ip(family, &[]).is_err());
        let mut p = alloc::vec![0; if family==Family::Ipv4 {20}else{48}];
        if family == Family::Ipv4 {
            p[0] = 0x45;
            p[3] = 20;
            p[6] = 0x20;
        } else {
            p[0] = 0x60;
            p[5] = 8;
            p[6] = 44;
        }
        assert!(lab.e[0].receive_ip(family, &p).is_err());
    }
    for mtu in [1280, 1500] {
        for families in [1, 2, 3] {
            for family in [Family::Ipv4, Family::Ipv6] {
                if (family == Family::Ipv4 && families & 1 == 0)
                    || (family == Family::Ipv6 && families & 2 == 0)
                {
                    continue;
                }
                tcp(family, families, mtu);
                udp(family, families, mtu);
            }
        }
    }
    dross_rt::println!("ip-link-test: ALL PASSED");
    0
}
