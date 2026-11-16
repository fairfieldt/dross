//! The client against a fake server, on a fake clock. Nothing leaves the process.
extern crate std;
use super::*;
use alloc::{vec, vec::Vec};
use wire::{arp_probe, build};
const MAC: [u8; 6] = [0x70, 0xb3, 0xd5, 0x92, 0xf4, 0xae];
const SERVER_MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
const SERVER: [u8; 4] = [192, 0, 2, 1];
const OTHER_SERVER: [u8; 4] = [192, 0, 2, 2];
const ADDRESS: [u8; 4] = [192, 0, 2, 9];
const ROUTER: [u8; 4] = [192, 0, 2, 254];
const S: u64 = SECOND;
/// What a request said, as a server reads it.
#[derive(Debug, PartialEq)]
struct Seen {
    xid: u32,
    kind: u8,
    ciaddr: [u8; 4],
    requested: Option<[u8; 4]>,
    server: Option<[u8; 4]>,
    unicast: bool,
    source_ip: [u8; 4],
    broadcast_flag: bool,
}
fn seen(b: &[u8]) -> Seen {
    assert_eq!(checksum_ok(b), true, "checksums of a request");
    assert_eq!(&b[6..12], &MAC);
    let p = &b[42..];
    assert_eq!(&p[..4], &[1, 1, 6, 0]);
    let mut at = 240;
    let (mut kind, mut requested, mut server) = (0, None, None);
    while p[at] != 255 {
        let (tag, n) = (p[at], p[at + 1] as usize);
        let value = &p[at + 2..at + 2 + n];
        match tag {
            53 => kind = value[0],
            50 => requested = Some(value.try_into().unwrap()),
            54 => server = Some(value.try_into().unwrap()),
            _ => {}
        }
        at += 2 + n;
    }
    Seen {
        xid: u32::from_be_bytes(p[4..8].try_into().unwrap()),
        kind,
        ciaddr: p[12..16].try_into().unwrap(),
        requested,
        server,
        unicast: b[..6] != [255; 6],
        source_ip: b[26..30].try_into().unwrap(),
        broadcast_flag: p[10] & 0x80 != 0,
    }
}
fn checksum_ok(b: &[u8]) -> bool {
    let ip = wire_sum(&b[14..34]);
    let udp = wire_sum(&b[26..34]) + 17 + (b.len() - 34) as u32 + wire_sum(&b[34..]);
    fold(ip) == 0xffff && fold(udp) == 0xffff
}
fn wire_sum(bytes: &[u8]) -> u32 {
    bytes.chunks(2).map(|p| u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)]) as u32).sum()
}
fn fold(mut n: u32) -> u16 {
    while n >> 16 != 0 {
        n = (n & 0xffff) + (n >> 16);
    }
    n as u16
}
struct Answer<'a> {
    kind: u8,
    xid: u32,
    address: [u8; 4],
    server: [u8; 4],
    options: &'a [(u8, &'a [u8])],
}
/// A server's reply, sent to the client's address.
fn answer(a: Answer) -> Vec<u8> {
    let mut b = vec![0; 42 + 240];
    b[..6].copy_from_slice(&MAC);
    b[6..12].copy_from_slice(&SERVER_MAC);
    b[12..14].copy_from_slice(&[8, 0]);
    b[14] = 0x45;
    b[22] = 64;
    b[23] = 17;
    b[26..30].copy_from_slice(&a.server);
    b[30..34].copy_from_slice(&a.address);
    b[34..38].copy_from_slice(&[0, 67, 0, 68]);
    b[42..46].copy_from_slice(&[2, 1, 6, 0]);
    b[46..50].copy_from_slice(&a.xid.to_be_bytes());
    b[58..62].copy_from_slice(&a.address);
    b[70..76].copy_from_slice(&MAC);
    b[278..282].copy_from_slice(&[99, 130, 83, 99]);
    b.extend_from_slice(&[53, 1, a.kind, 54, 4]);
    b.extend_from_slice(&a.server);
    for (tag, value) in a.options {
        b.push(*tag);
        b.push(value.len() as u8);
        b.extend_from_slice(value);
    }
    b.push(255);
    finish(&mut b);
    b
}
fn finish(b: &mut [u8]) {
    let len = b.len();
    b[16..18].copy_from_slice(&((len - 14) as u16).to_be_bytes());
    b[38..40].copy_from_slice(&((len - 34) as u16).to_be_bytes());
    b[24..26].fill(0);
    let c = !fold(wire_sum(&b[14..34]));
    b[24..26].copy_from_slice(&c.to_be_bytes());
    b[40..42].fill(0);
    let c = !fold(wire_sum(&b[26..34]) + 17 + (len - 34) as u32 + wire_sum(&b[34..]));
    b[40..42].copy_from_slice(&c.to_be_bytes());
}
fn lease_options(seconds: u32) -> [(u8, [u8; 4]); 3] {
    [(1, [255, 255, 255, 0]), (3, ROUTER), (51, seconds.to_be_bytes())]
}
/// A client with the link up and time on its side.
struct Fixture {
    client: Client,
    now: u64,
    entropy: u64,
    events: Vec<Event>,
}
impl Fixture {
    fn new(renew_after: Option<u32>) -> Self {
        let mut client = Client::new(MAC, renew_after);
        client.set_link(true, 1000, 1);
        Self { client, now: 1000, entropy: 0x1234_5678_0000_0001, events: vec![] }
    }
    fn next(&mut self) -> u64 {
        self.entropy = self.entropy.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
        self.entropy
    }
    /// Runs the clock up to `until`, handing what's sent to `server`, whose answers are delivered at once.
    fn run(&mut self, until: u64, server: &mut dyn FnMut(&[u8], u64) -> Option<Vec<u8>>) {
        loop {
            let entropy = self.next();
            let (event, frame) = self.client.poll(self.now, entropy);
            self.events.extend(event);
            if let Some(frame) = frame {
                self.deliver(frame, server);
                continue;
            }
            let at = self.client.deadline();
            if at > until {
                self.now = until;
                return;
            }
            self.now = self.now.max(at);
        }
    }
    fn deliver(&mut self, frame: Vec<u8>, server: &mut dyn FnMut(&[u8], u64) -> Option<Vec<u8>>) {
        if let Some(reply) = server(&frame, self.now) {
            let entropy = self.next();
            let (event, more) = self.client.receive(&reply, self.now, entropy);
            self.events.extend(event);
            if let Some(more) = more {
                self.deliver(more, server);
            }
        }
    }
}
fn is_arp(frame: &[u8]) -> bool {
    frame[12..14] == [8, 6]
}
/// Answers everything, and writes down what it's asked.
fn server<'a>(seconds: u32, log: &'a mut Vec<Seen>) -> impl FnMut(&[u8], u64) -> Option<Vec<u8>> + 'a {
    move |frame, _| {
        if is_arp(frame) {
            return None;
        }
        let s = seen(frame);
        let (xid, kind) = (s.xid, s.kind);
        log.push(s);
        let o = lease_options(seconds);
        let o = [(o[0].0, &o[0].1[..]), (o[1].0, &o[1].1[..]), (o[2].0, &o[2].1[..])];
        Some(answer(Answer {
            kind: if kind == 1 { 2 } else { 5 },
            xid,
            address: ADDRESS,
            server: SERVER,
            options: &o,
        }))
    }
}
fn bound(f: &mut Fixture, seconds: u32, log: &mut Vec<Seen>) -> Lease {
    let until = f.now + 3 * S;
    f.run(until, &mut server(seconds, log));
    let Some(Event::Bound(lease)) = f.events.last().copied() else {
        panic!("not bound: {:?}", f.events);
    };
    lease
}
#[test]
fn discovers_requests_probes_and_binds() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    assert_eq!(log[0].kind, 1);
    assert_eq!(log[1].kind, 3);
    assert_eq!(log[1].xid, log[0].xid, "an exchange keeps its transaction");
    assert_eq!(log[1].requested, Some(ADDRESS));
    assert_eq!(log[1].server, Some(SERVER));
    assert!(!log[1].unicast && log[1].broadcast_flag && log[1].ciaddr == [0; 4]);
    assert_eq!(lease.address, ADDRESS);
    assert_eq!(lease.prefix, 24);
    assert_eq!(lease.gateway, Some(ROUTER));
    assert_eq!(lease.server_mac, SERVER_MAC);
    // Half and seven eighths of the lease, from when the address was acknowledged.
    assert_eq!(lease.renew_at, 1000 + 1800 * S);
    assert_eq!(lease.rebind_at, 1000 + 3150 * S);
    assert_eq!(lease.expires_at, 1000 + 3600 * S);
}
#[test]
fn does_not_use_an_address_before_the_probe_ends() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    f.run(1000 + S / 2, &mut server(3600, &mut log));
    assert!(f.events.is_empty(), "told too soon: {:?}", f.events);
    assert!(!f.client.is_bound());
}
#[test]
fn declines_a_taken_address_and_waits() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    f.run(1000 + S / 2, &mut server(3600, &mut log));
    // Someone answers the probe.
    let mut arp = vec![0; 42];
    arp[12..20].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4]);
    arp[21] = 2;
    arp[22..28].copy_from_slice(&[2, 2, 2, 2, 2, 2]);
    arp[28..32].copy_from_slice(&ADDRESS);
    let (event, frame) = f.client.receive(&arp, f.now, 7);
    assert_eq!(event, None);
    let decline = seen(&frame.unwrap());
    assert_eq!(decline.kind, 4);
    assert_eq!(decline.requested, Some(ADDRESS));
    assert_eq!(decline.server, Some(SERVER));
    assert!(!f.client.is_bound() && f.client.lease().is_none());
    assert!(f.client.deadline() >= f.now + 10 * S, "RFC 2131 section 3.1.5");
    // Our own probe coming back means nothing.
    let mut f = Fixture::new(None);
    let mut log = vec![];
    f.run(1000 + S / 2, &mut server(3600, &mut log));
    assert_eq!(f.client.receive(&arp_probe(MAC, ADDRESS), f.now, 7), (None, None));
    assert!(!f.client.is_bound());
}
#[test]
fn renews_by_unicast_and_keeps_going() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let first = bound(&mut f, 3600, &mut log);
    log.clear();
    f.events.clear();
    let until = first.renew_at + S;
    f.run(until, &mut server(3600, &mut log));
    assert_eq!(log.len(), 1);
    let renew = &log[0];
    assert_eq!(renew.kind, 3);
    assert_eq!(renew.ciaddr, ADDRESS);
    assert_eq!(renew.source_ip, ADDRESS);
    assert!(renew.unicast && !renew.broadcast_flag);
    assert_eq!(renew.requested, None, "RFC 2131 table 4");
    assert_eq!(renew.server, None, "RFC 2131 table 4");
    let [Event::Bound(next)] = f.events[..] else { panic!("{:?}", f.events) };
    assert_eq!(next.renew_at, first.renew_at + 1800 * S);
    assert_eq!(next.address, ADDRESS);
    // Many in a row, far past when the first lease would have ended.
    let until = f.now + 100 * 3600 * S;
    f.run(until, &mut server(3600, &mut log));
    assert!(f.events.iter().all(|e| matches!(e, Event::Bound(l) if l.address == ADDRESS)));
    assert!(f.events.len() > 190);
}
#[test]
fn early_renewal_asks_again_sooner_without_shortening_the_lease() {
    let mut f = Fixture::new(Some(20));
    let mut log = vec![];
    let first = bound(&mut f, 86400, &mut log);
    assert_eq!(first.renew_at, 1000 + 20 * S);
    assert_eq!(first.rebind_at, 1000 + 75600 * S);
    assert_eq!(first.expires_at, 1000 + 86400 * S);
    log.clear();
    let until = f.now + 100 * S;
    f.run(until, &mut server(86400, &mut log));
    assert!(log.len() >= 4 && log.iter().all(|s| s.kind == 3 && s.unicast && s.ciaddr == ADDRESS));
    let Some(Event::Bound(last)) = f.events.last().copied() else { panic!() };
    assert_eq!(last.expires_at - last.renew_at, (86400 - 20) * S);
}
/// Stays silent, writing down what it's asked.
fn silent<'a>(log: &'a mut Vec<(u64, Seen)>) -> impl FnMut(&[u8], u64) -> Option<Vec<u8>> + 'a {
    move |frame, now| {
        if !is_arp(frame) {
            log.push((now, seen(frame)));
        }
        None
    }
}
#[test]
fn rebinds_then_loses_the_address_when_no_one_answers() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    let mut seen_requests = vec![];
    f.run(lease.expires_at - 1, &mut silent(&mut seen_requests));
    assert!(f.events.is_empty(), "held until it ends: {:?}", f.events);
    assert!(f.client.lease().is_some());
    let renewing: Vec<_> = seen_requests.iter().filter(|(_, s)| s.unicast).collect();
    let rebinding: Vec<_> = seen_requests.iter().filter(|(_, s)| !s.unicast).collect();
    assert!(renewing.iter().all(|(at, s)| *at < lease.rebind_at && s.ciaddr == ADDRESS));
    assert_eq!(renewing.first().unwrap().0, lease.renew_at);
    assert_eq!(rebinding.first().unwrap().0, lease.rebind_at);
    assert!(rebinding.iter().all(|(_, s)| s.kind == 3 && s.ciaddr == ADDRESS && s.server.is_none()));
    // No faster than RFC 2131 section 4.4.5 allows.
    for pair in seen_requests.windows(2) {
        let same_phase = pair[0].1.unicast == pair[1].1.unicast;
        assert!(!same_phase || pair[1].0 - pair[0].0 >= 60 * S, "{:?}", pair);
    }
    // And when it ends: gone, and looking for another.
    let until = lease.expires_at + S;
    f.run(until, &mut silent(&mut seen_requests));
    assert_eq!(f.events, [Event::Lost]);
    assert!(f.client.lease().is_none());
    assert_eq!(seen_requests.last().unwrap().1.kind, 1, "discovering again");
}
#[test]
fn another_server_can_answer_a_rebind() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    let mut requests = vec![];
    f.run(lease.rebind_at - 1, &mut silent(&mut requests));
    f.run(lease.rebind_at + S, &mut |frame, _| {
        let s = seen(frame);
        let o = lease_options(7200);
        let o = [(o[0].0, &o[0].1[..]), (o[2].0, &o[2].1[..])];
        Some(answer(Answer { kind: 5, xid: s.xid, address: ADDRESS, server: OTHER_SERVER, options: &o }))
    });
    let [Event::Bound(next)] = f.events[..] else { panic!("{:?}", f.events) };
    assert_eq!(next.server, OTHER_SERVER);
    assert_eq!(next.gateway, Some(ROUTER), "kept when the acknowledgement leaves it out");
    assert_eq!(next.seconds, 7200);
}
#[test]
fn nak_while_renewing_gives_up_the_address_at_once() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    f.run(lease.renew_at, &mut |frame, _| {
        let s = seen(frame);
        Some(answer(Answer { kind: 6, xid: s.xid, address: [0; 4], server: SERVER, options: &[] }))
    });
    assert_eq!(f.events[0], Event::Lost);
    assert!(f.client.lease().is_none());
}
#[test]
fn ack_for_another_address_is_a_loss() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    f.run(lease.renew_at, &mut |frame, _| {
        let s = seen(frame);
        let o = lease_options(3600);
        let o = [(o[0].0, &o[0].1[..]), (o[2].0, &o[2].1[..])];
        Some(answer(Answer { kind: 5, xid: s.xid, address: [192, 0, 2, 77], server: SERVER, options: &o }))
    });
    assert_eq!(f.events[0], Event::Lost);
}
#[test]
fn nak_while_requesting_starts_over_without_a_lost_event() {
    let mut f = Fixture::new(None);
    let mut naked = false;
    let mut discovers = 0;
    f.run(1000 + 5 * S, &mut |frame, _| {
        if is_arp(frame) {
            return None;
        }
        let s = seen(frame);
        let o = lease_options(3600);
        let o = [(o[0].0, &o[0].1[..]), (o[2].0, &o[2].1[..])];
        match s.kind {
            1 => {
                discovers += 1;
                Some(answer(Answer { kind: 2, xid: s.xid, address: ADDRESS, server: SERVER, options: &o }))
            }
            3 if !naked => {
                naked = true;
                Some(answer(Answer { kind: 6, xid: s.xid, address: [0; 4], server: SERVER, options: &[] }))
            }
            _ => Some(answer(Answer { kind: 5, xid: s.xid, address: ADDRESS, server: SERVER, options: &o })),
        }
    });
    assert_eq!(discovers, 2);
    assert!(matches!(f.events[..], [Event::Bound(_)]), "{:?}", f.events);
}
#[test]
fn ignores_other_transactions_clients_and_corruption() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    let mut xid = 0;
    f.run(lease.renew_at, &mut |frame, _| {
        xid = seen(frame).xid;
        None
    });
    let o = lease_options(3600);
    let o = [(o[0].0, &o[0].1[..]), (o[2].0, &o[2].1[..])];
    let good = answer(Answer { kind: 5, xid, address: ADDRESS, server: SERVER, options: &o });
    let wrong_xid = answer(Answer { kind: 6, xid: xid + 1, address: [0; 4], server: SERVER, options: &[] });
    assert_eq!(f.client.receive(&wrong_xid, f.now, 1), (None, None));
    let mut other_client = good.clone();
    other_client[70] ^= 1;
    finish(&mut other_client);
    assert_eq!(f.client.receive(&other_client, f.now, 1), (None, None));
    let mut corrupt = good.clone();
    let at = corrupt.len() - 3;
    corrupt[at] ^= 1;
    assert_eq!(f.client.receive(&corrupt, f.now, 1), (None, None));
    for n in 0..good.len() {
        assert_eq!(f.client.receive(&good[..n], f.now, 1), (None, None), "cut to {n}");
    }
    assert!(f.events.is_empty());
    assert!(matches!(f.client.receive(&good, f.now, 1), (Some(Event::Bound(_)), None)));
}
#[test]
fn zero_lease_and_bad_masks_are_refused() {
    let mut f = Fixture::new(None);
    let mut xid = 0;
    f.run(1000, &mut |frame, _| {
        xid = seen(frame).xid;
        None
    });
    let bad = answer(Answer {
        kind: 2,
        xid,
        address: ADDRESS,
        server: SERVER,
        options: &[(1, &[255, 255, 255, 0]), (51, &[0, 0, 0, 0])],
    });
    let noncontiguous = answer(Answer {
        kind: 2,
        xid,
        address: ADDRESS,
        server: SERVER,
        options: &[(1, &[255, 0, 255, 0]), (51, &[0, 0, 1, 0])],
    });
    let no_lease = answer(Answer { kind: 2, xid, address: ADDRESS, server: SERVER, options: &[(1, &[255, 0, 0, 0])] });
    for frame in [bad, noncontiguous, no_lease] {
        f.client.receive(&frame, f.now, 1);
        // Still waiting for a usable offer.
        assert!(matches!(f.client.state, State::Selecting { .. }));
    }
}
#[test]
fn server_chosen_times_are_used_and_kept_in_order() {
    let mut f = Fixture::new(None);
    let t1 = 100u32.to_be_bytes();
    let t2 = 50u32.to_be_bytes();
    let seconds = 1000u32.to_be_bytes();
    f.run(1000 + 3 * S, &mut |frame, _| {
        if is_arp(frame) {
            return None;
        }
        let s = seen(frame);
        Some(answer(Answer {
            kind: if s.kind == 1 { 2 } else { 5 },
            xid: s.xid,
            address: ADDRESS,
            server: SERVER,
            options: &[(1, &[255, 255, 255, 0]), (51, &seconds), (58, &t1), (59, &t2)],
        }))
    });
    let [Event::Bound(lease)] = f.events[..] else { panic!("{:?}", f.events) };
    assert!(lease.renew_at <= lease.rebind_at && lease.rebind_at <= lease.expires_at);
    assert_eq!(lease.expires_at, 1000 + 1000 * S);
}
#[test]
fn an_endless_lease_sets_no_timer() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, u32::MAX, &mut log);
    assert_eq!(lease.expires_at, u64::MAX);
    assert_eq!(f.client.deadline(), u64::MAX);
}
#[test]
fn link_loss_checks_the_lease_on_return() {
    let mut f = Fixture::new(None);
    let mut log = vec![];
    let lease = bound(&mut f, 3600, &mut log);
    f.events.clear();
    f.client.set_link(false, f.now, 3);
    assert_eq!(f.client.deadline(), u64::MAX, "nothing to do without a link");
    f.now += 10 * S;
    f.client.set_link(true, f.now, 4);
    let mut asked = vec![];
    let until = f.now + 60 * S;
    f.run(until, &mut silent(&mut asked));
    assert_eq!(asked.len(), 3);
    let (_, reboot) = &asked[0];
    assert_eq!(reboot.kind, 3);
    assert_eq!(reboot.requested, Some(ADDRESS));
    assert_eq!(reboot.server, None, "RFC 2131 table 4");
    assert_eq!(reboot.ciaddr, [0; 4]);
    assert!(f.events.is_empty(), "no answer: it may go on using it");
    assert_eq!(f.client.lease().unwrap().expires_at, lease.expires_at);
    // A network that says no.
    f.client.set_link(false, f.now, 3);
    f.client.set_link(true, f.now, 4);
    f.run(f.now, &mut |frame, _| {
        let s = seen(frame);
        Some(answer(Answer { kind: 6, xid: s.xid, address: [0; 4], server: SERVER, options: &[] }))
    });
    assert_eq!(f.events.first(), Some(&Event::Lost));
}
#[test]
fn overloaded_options_are_read() {
    let mut f = Fixture::new(None);
    let mut xid = 0;
    f.run(1000, &mut |frame, _| {
        xid = seen(frame).xid;
        None
    });
    // The lease in the file field, the mask in the server name field.
    let mut b = answer(Answer { kind: 2, xid, address: ADDRESS, server: SERVER, options: &[(52, &[3])] });
    b[42 + 108..42 + 108 + 7].copy_from_slice(&[51, 4, 0, 0, 16, 0, 255]);
    b[42 + 44..42 + 44 + 7].copy_from_slice(&[1, 4, 255, 255, 255, 0, 255]);
    finish(&mut b);
    let reply = parse(&b, MAC, xid).unwrap().unwrap();
    assert_eq!(reply.lease_seconds, Some(4096));
    assert_eq!(reply.mask, Some([255, 255, 255, 0]));
}
#[test]
fn requests_are_well_formed() {
    let b = build(MAC, None, &Request {
        xid: 0x12345678,
        message: Message::Discover,
        seconds: 3,
        ciaddr: [0; 4],
        requested: None,
        server: None,
        destination: None,
    });
    assert_eq!(b.len(), 342);
    assert!(checksum_ok(&b));
    assert_eq!(&b[46..50], &0x12345678u32.to_be_bytes());
    assert_eq!(&b[70..76], &MAC);
    assert_eq!(&b[282..285], &[53, 1, 1]);
    assert!(is_client_frame(&answer(Answer { kind: 2, xid: 1, address: ADDRESS, server: SERVER, options: &[] })));
    assert!(!is_client_frame(&b), "a client's own request, sent to the server's port");
}
#[test]
fn dns_servers_come_with_the_lease() {
    let reply = |options: &[(u8, &[u8])]| {
        let b = answer(Answer { kind: 5, xid: 7, address: ADDRESS, server: SERVER, options });
        parse(&b, MAC, 7).unwrap().unwrap()
    };
    assert_eq!(reply(&[]).dns, [None, None]);
    // A bad entry is passed over; past two, the rest are not kept.
    let r = reply(&[(6, &[0, 0, 0, 0, 10, 0, 2, 3, 127, 0, 0, 1, 1, 1, 1, 1, 9, 9, 9, 9])]);
    assert_eq!(r.dns, [Some([10, 0, 2, 3]), Some([1, 1, 1, 1])]);
    // RFC 3396: a second part continues the first.
    let r = reply(&[(6, &[10, 0, 2, 3]), (6, &[8, 8, 8, 8])]);
    assert_eq!(r.dns, [Some([10, 0, 2, 3]), Some([8, 8, 8, 8])]);
    assert!(parse(&answer(Answer { kind: 5, xid: 7, address: ADDRESS, server: SERVER, options: &[(6, &[1, 2, 3])] }), MAC, 7).is_err());
    // The client asks for them.
    let b = build(MAC, None, &Request {
        xid: 1,
        message: Message::Discover,
        seconds: 0,
        ciaddr: [0; 4],
        requested: None,
        server: None,
        destination: None,
    });
    assert!(b.windows(8).any(|w| w == [55, 6, 1, 3, 6, 51, 58, 59]));
    // And the lease keeps the acknowledgement's.
    let mut f = Fixture::new(None);
    let mut xid = 0;
    f.run(f.now, &mut |frame, _| {
        if is_arp(frame) {
            return None;
        }
        let s = seen(frame);
        xid = s.xid;
        let kind = if s.kind == 1 { 2 } else { 5 };
        Some(answer(Answer {
            kind,
            xid: s.xid,
            address: ADDRESS,
            server: SERVER,
            options: &[(1, &[255, 255, 255, 0]), (3, &ROUTER), (6, &[10, 0, 2, 3]), (51, &3600u32.to_be_bytes())],
        }))
    });
    let until = f.now + 3 * S;
    f.run(until, &mut |_, _| None);
    let _ = xid;
    let lease = f.client.lease().expect("bound");
    assert_eq!(lease.dns, [Some([10, 0, 2, 3]), None]);
}
/// The value of option `code` in a client's frame, from the options after the magic cookie.
fn client_option(b: &[u8], code: u8) -> Option<Vec<u8>> {
    let mut i = 42 + 240;
    while i < b.len() && b[i] != 255 {
        if b[i] == 0 {
            i += 1;
            continue;
        }
        let (c, n) = (b[i], b[i + 1] as usize);
        if c == code {
            return Some(b[i + 2..i + 2 + n].to_vec());
        }
        i += 2 + n;
    }
    None
}
#[test]
fn sends_the_host_name() {
    let request = |message| Request { xid: 9, message, seconds: 0, ciaddr: [0; 4], requested: None, server: None, destination: None };
    let b = build(MAC, Some(b"hallow"), &request(Message::Discover));
    assert!(checksum_ok(&b));
    assert_eq!(client_option(&b, 12).as_deref(), Some(&b"hallow"[..]));
    assert_eq!(client_option(&b, 55), Some(vec![1, 3, 6, 51, 58, 59]), "the parameter list still follows");
    assert_eq!(client_option(&build(MAC, Some(b"hallow"), &request(Message::Request)), 12).as_deref(), Some(&b"hallow"[..]));
    assert_eq!(client_option(&build(MAC, Some(b"hallow"), &request(Message::Decline)), 12), None, "not on a decline");
    assert_eq!(client_option(&build(MAC, None, &request(Message::Discover)), 12), None);
    // The client's own discover carries a valid name and no invalid one.
    for (name, sent) in [("hallow", true), ("deck-2", true), ("", false), ("-x", false), ("x-", false), ("a.b", false),
                         ("h a", false), ("toolongtoolongtoolongtoolongtoolongtoolongtoolongtoolongtoolong1", false)] {
        let mut client = Client::new(MAC, None).with_hostname(name);
        client.set_link(true, SECOND, 1);
        let (_, frame) = client.poll(SECOND, 1);
        let frame = frame.expect("a discover when the link comes up");
        assert_eq!(client_option(&frame, 12).is_some(), sent, "{name:?}");
    }
}
#[test]
fn takes_a_reply_with_dont_fragment_set() {
    // A Linux server's plain UDP socket sets DF; dnsmasq and most routers clear it. Both are replies.
    let mut b = answer(Answer { kind: 2, xid: 3, address: ADDRESS, server: SERVER, options: &[] });
    b[20] |= 0x40;
    finish(&mut b);
    assert!(wire::is_client_frame(&b), "DF set is still a reply to us");
    assert!(parse(&b, MAC, 3).unwrap().is_some());
    // A fragment is not.
    b[20] = 0x20;
    finish(&mut b);
    assert!(!wire::is_client_frame(&b), "more fragments");
    b[20] = 0;
    b[21] = 1;
    finish(&mut b);
    assert!(!wire::is_client_frame(&b), "a later fragment");
}
