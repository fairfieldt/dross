//! ICMP echo sockets between two engines on one Ethernet, and over loopback: requests leave with the socket's own
//! identifier and a good checksum, the peer's stack answers, replies reach only the socket they name, a socket holds
//! a bounded number of them, and closing one releases it.
#![no_std]
#![recursion_limit = "256"]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::Handle;
use oscar_netstack3_engine::{
    Config, DatagramRead, Endpoint, Engine, Error, Family, IpEndpoint, MAX_SOCKETS, SocketId,
};
dross_rt::main!(main);
const SECOND: u64 = 1_000_000_000;
const A: [u8; 4] = [192, 0, 2, 1];
const B: [u8; 4] = [192, 0, 2, 2];
/// The replies one socket holds before it drops more.
const QUEUE: usize = oscar_netstack3_native::datagrams::MAX_DATAGRAMS;
fn config(index: u8) -> Config {
    Config {
        mac: [2, 0, 0, 0, 0, index],
        address: [192, 0, 2, index],
        prefix: 24,
        gateway: None,
        mtu: 1500,
    }
}
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for pair in bytes.chunks(2) {
        sum += u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}
/// An echo request as a program writes it: type 8, code 0, no checksum, its own identifier.
fn request(identifier: u16, sequence: u16, data: &[u8]) -> Vec<u8> {
    let mut m = Vec::from([8, 0, 0, 0]);
    m.extend_from_slice(&identifier.to_be_bytes());
    m.extend_from_slice(&sequence.to_be_bytes());
    m.extend_from_slice(data);
    m
}
struct Lab {
    engines: [Engine; 2],
    now: u64,
    steps: usize,
    /// ICMP messages that left engine 0: destination, then the message.
    sent: Vec<([u8; 4], Vec<u8>)>,
}
impl Lab {
    fn new() -> Self {
        Self {
            engines: [
                Engine::new(config(1), 0).unwrap(),
                Engine::new(config(2), 0).unwrap(),
            ],
            now: 0,
            steps: 0,
            sent: Vec::new(),
        }
    }
    fn step(&mut self) -> bool {
        self.steps += 1;
        assert!(self.steps < 20000, "icmp-echo-test exceeded event budget");
        let mut more = false;
        for e in &mut self.engines {
            let p = e.pump(self.now);
            assert!(!p.failed);
            more |= p.more_work;
        }
        for sender in 0..2 {
            if let Some(frame) = self.engines[sender].take_ethernet() {
                if sender == 0 && frame[12..14] == [8, 0] && frame[23] == 1 {
                    let ip = usize::from(frame[14] & 15) * 4;
                    let total = usize::from(u16::from_be_bytes([frame[16], frame[17]]));
                    self.sent.push((
                        frame[30..34].try_into().unwrap(),
                        frame[14 + ip..14 + total].to_vec(),
                    ));
                }
                self.engines[1 - sender].receive_ethernet(&frame).unwrap();
                return true;
            }
        }
        if more {
            return true;
        }
        let next = self.engines.iter().filter_map(Engine::next_deadline).min();
        match next {
            Some(next) if next <= self.now + 2 * SECOND => {
                self.now = next.max(self.now);
                true
            }
            _ => false,
        }
    }
    /// Runs until nothing is left to send or due within two seconds.
    fn settle(&mut self) {
        while self.step() {}
    }
}
fn identifier(e: &mut Engine, s: SocketId) -> u16 {
    match e.local_addr_ip(s).unwrap() {
        IpEndpoint::V4(x) => x.port,
        _ => panic!("IPv4 echo socket with another address"),
    }
}
fn receive(e: &mut Engine, s: SocketId, out: &mut [u8]) -> DatagramRead {
    e.echo_recv_from(s, out, false).expect("echo reply")
}
/// Checks a reply: type 0, the socket's identifier, the request's sequence and data, a good checksum.
fn check_reply(reply: &[u8], identifier: u16, sequence: u16, data: &[u8]) {
    assert_eq!(reply[..2], [0, 0], "not an echo reply");
    assert_eq!(u16::from_be_bytes([reply[4], reply[5]]), identifier);
    assert_eq!(u16::from_be_bytes([reply[6], reply[7]]), sequence);
    assert_eq!(&reply[8..], data);
    assert_eq!(checksum(reply), 0, "reply checksum");
}
fn to_peer() {
    let mut lab = Lab::new();
    let e = 0;
    let s = lab.engines[e].create_echo(Family::Ipv4).unwrap();
    assert_eq!(
        lab.engines[e].local_addr_ip(s),
        Ok(IpEndpoint::V4(Endpoint::default()))
    );
    assert!(!lab.engines[e].readiness(s).unwrap().readable);
    assert!(lab.engines[e].readiness(s).unwrap().writable);
    let mut out = [0u8; 256];
    assert_eq!(
        lab.engines[e].echo_recv_from(s, &mut out, false),
        Err(Error::WouldBlock)
    );
    // The program's identifier isn't the socket's: the socket's goes out, chosen at the first send.
    let data = b"dross icmp echo";
    let message = request(0x1234, 1, data);
    assert_eq!(
        lab.engines[e].echo_send_to(s, &message, B),
        Ok(message.len())
    );
    let id = identifier(&mut lab.engines[e], s);
    assert_ne!(id, 0);
    lab.settle();
    let (to, wire) = lab.sent.last().expect("request on the wire").clone();
    assert_eq!(to, B);
    assert_eq!(wire[..2], [8, 0]);
    assert_eq!(
        u16::from_be_bytes([wire[4], wire[5]]),
        id,
        "socket identifier on the wire"
    );
    assert_eq!(u16::from_be_bytes([wire[6], wire[7]]), 1);
    assert_eq!(&wire[8..], data);
    assert_eq!(checksum(&wire), 0, "request checksum");
    assert!(lab.engines[e].readiness(s).unwrap().readable);
    let read = lab.engines[e].echo_recv_from(s, &mut out, true).unwrap();
    assert_eq!(read.copied, 8 + data.len());
    let read = receive(&mut lab.engines[e], s, &mut out);
    assert_eq!(
        read.sender,
        IpEndpoint::V4(Endpoint {
            address: B,
            port: 0
        })
    );
    assert_eq!(
        read.local,
        IpEndpoint::V4(Endpoint {
            address: A,
            port: id
        })
    );
    assert!(!read.truncated);
    check_reply(&out[..read.copied], id, 1, data);
    assert!(!lab.engines[e].readiness(s).unwrap().readable);
    dross_rt::println!(
        "icmp-echo-test: request with the socket's identifier {id}, reply from the peer PASS"
    );

    // A chosen identifier, and only its replies.
    let mine = lab.engines[e].create_echo(Family::Ipv4).unwrap();
    lab.engines[e]
        .echo_bind(
            mine,
            Endpoint {
                address: [0; 4],
                port: 4321,
            },
        )
        .unwrap();
    assert_eq!(identifier(&mut lab.engines[e], mine), 4321);
    assert_eq!(
        lab.engines[e].echo_bind(
            mine,
            Endpoint {
                address: [0; 4],
                port: 4322
            }
        ),
        Err(Error::WrongState)
    );
    let other = lab.engines[e].create_echo(Family::Ipv4).unwrap();
    assert_eq!(
        lab.engines[e].echo_bind(
            other,
            Endpoint {
                address: [0; 4],
                port: 4321
            }
        ),
        Err(Error::AddressInUse)
    );
    assert_eq!(
        lab.engines[e].echo_bind(
            other,
            Endpoint {
                address: [10, 9, 9, 9],
                port: 0
            }
        ),
        Err(Error::AddressUnavailable)
    );
    lab.engines[e]
        .echo_bind(
            other,
            Endpoint {
                address: A,
                port: 4323,
            },
        )
        .unwrap();
    let message = request(7, 2, b"chosen");
    lab.engines[e].echo_send_to(mine, &message, B).unwrap();
    lab.settle();
    let (_, wire) = lab.sent.last().unwrap().clone();
    assert_eq!(u16::from_be_bytes([wire[4], wire[5]]), 4321);
    let read = receive(&mut lab.engines[e], mine, &mut out);
    check_reply(&out[..read.copied], 4321, 2, b"chosen");
    assert_eq!(
        lab.engines[e].echo_recv_from(other, &mut out, false),
        Err(Error::WouldBlock)
    );
    assert_eq!(
        lab.engines[e].echo_recv_from(s, &mut out, false),
        Err(Error::WouldBlock)
    );
    // Cut short: what fits, and the rest of that reply is gone.
    lab.engines[e]
        .echo_send_to(mine, &request(7, 3, &[0x5a; 100]), B)
        .unwrap();
    lab.settle();
    let read = lab.engines[e]
        .echo_recv_from(mine, &mut out[..20], false)
        .unwrap();
    assert!(read.truncated && read.copied == 20 && read.original_len == 108);
    assert_eq!(
        lab.engines[e].echo_recv_from(mine, &mut out, false),
        Err(Error::WouldBlock)
    );
    dross_rt::println!(
        "icmp-echo-test: chosen identifier, replies only to their socket, truncation PASS"
    );

    // Only echo requests, IPv4 only.
    for bad in [
        &request(1, 1, b"x")[..4],
        &[13u8, 0, 0, 0, 0, 1, 0, 1][..],
        &[8u8, 1, 0, 0, 0, 1, 0, 1][..],
        &[0u8, 0, 0, 0, 0, 1, 0, 1][..],
    ] {
        assert_eq!(
            lab.engines[e].echo_send_to(mine, bad, B),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        lab.engines[e].echo_send_to(mine, &request(1, 1, b""), [0; 4]),
        Err(Error::Invalid)
    );
    assert_eq!(
        lab.engines[e].echo_send_to(mine, &request(1, 1, &[0; 1500]), B),
        Err(Error::MessageTooLarge)
    );
    assert_eq!(
        lab.engines[e].create_echo(Family::Ipv6),
        Err(Error::Unsupported)
    );
    dross_rt::println!(
        "icmp-echo-test: refuses other ICMP types, short and oversized messages, IPv6 PASS"
    );

    // A full queue drops the rest and counts them.
    let mut sent = 0;
    while sent < QUEUE + 4 {
        match lab.engines[e].echo_send_to(mine, &request(7, 100 + sent as u16, b"q"), B) {
            Ok(_) => sent += 1,
            Err(Error::WouldBlock) => assert!(lab.step()),
            other => panic!("queue send: {other:?}"),
        }
    }
    lab.settle();
    let (held, bytes, drops) = lab.engines[e].echo_queue_usage(mine).unwrap();
    assert_eq!((held, bytes, drops), (QUEUE, QUEUE * 9, 4));
    for n in 0..QUEUE {
        let read = receive(&mut lab.engines[e], mine, &mut out);
        check_reply(&out[..read.copied], 4321, 100 + n as u16, b"q");
    }
    assert_eq!(
        lab.engines[e].echo_recv_from(mine, &mut out, false),
        Err(Error::WouldBlock)
    );
    dross_rt::println!("icmp-echo-test: {QUEUE} replies held, 4 more dropped and counted PASS");

    // Closing releases it: its identifier is free, and a reply still on its way goes nowhere.
    lab.engines[e]
        .echo_send_to(mine, &request(7, 9, b"late"), B)
        .unwrap();
    lab.engines[e].close(mine).unwrap();
    lab.settle();
    assert_eq!(lab.engines[e].readiness(mine), Err(Error::BadSocket));
    assert_eq!(
        lab.engines[e].echo_recv_from(mine, &mut out, false),
        Err(Error::BadSocket)
    );
    let again = lab.engines[e].create_echo(Family::Ipv4).unwrap();
    lab.engines[e]
        .echo_bind(
            again,
            Endpoint {
                address: [0; 4],
                port: 4321,
            },
        )
        .unwrap();
    assert_eq!(
        lab.engines[e].echo_recv_from(again, &mut out, false),
        Err(Error::WouldBlock)
    );
    for x in [s, other, again] {
        lab.engines[e].close(x).unwrap();
    }
    dross_rt::println!("icmp-echo-test: close frees the identifier and drops late replies PASS");
}
fn local(address: [u8; 4]) {
    let mut e = Engine::new(config(1), 0).unwrap();
    let s = e.create_echo(Family::Ipv4).unwrap();
    e.echo_send_to(s, &request(1, 5, b"loop"), address).unwrap();
    let mut out = [0u8; 64];
    let mut read = None;
    for _ in 0..64 {
        assert!(!e.pump(0).failed);
        if let Ok(r) = e.echo_recv_from(s, &mut out, false) {
            read = Some(r);
            break;
        }
    }
    let read = read.expect("local echo reply");
    let id = identifier(&mut e, s);
    check_reply(&out[..read.copied], id, 5, b"loop");
    assert_eq!(read.sender, IpEndpoint::V4(Endpoint { address, port: 0 }));
    assert!(e.take_ethernet().is_none(), "a local echo left on the link");
    e.close(s).unwrap();
    dross_rt::println!("icmp-echo-test: local echo to {address:?} PASS");
}
fn admission() {
    let mut e = Engine::new(config(1), 0).unwrap();
    let mut held = Vec::new();
    loop {
        match e.create_echo(Family::Ipv4) {
            Ok(s) => held.push(s),
            Err(Error::NoResources) => break,
            other => panic!("admission: {other:?}"),
        }
    }
    assert_eq!(held.len(), MAX_SOCKETS);
    assert_eq!(e.create_udp(Family::Ipv4), Err(Error::NoResources));
    assert_eq!(e.create(), Err(Error::NoResources));
    for s in held.drain(..) {
        e.close(s).unwrap();
    }
    let s = e.create_echo(Family::Ipv4).unwrap();
    let t = e.create().unwrap();
    e.close(s).unwrap();
    e.close(t).unwrap();
    dross_rt::println!(
        "icmp-echo-test: {MAX_SOCKETS} sockets with TCP and UDP, released on close PASS"
    );
}
fn main(_bootstrap: Handle) -> i32 {
    dross_rt::println!("icmp-echo-test: ICMP echo sockets");
    to_peer();
    local([127, 0, 0, 1]);
    local([127, 0, 0, 2]);
    local(A);
    admission();
    dross_rt::println!("icmp-echo-test: ALL PASSED");
    0
}
