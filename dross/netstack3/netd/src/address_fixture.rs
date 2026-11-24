//! The real service against a fake DHCP server and router on a fake link, in real time: what it asks, and which source
//! address the stack then uses, for renewal, rebinding, expiry, NAK and router advertisements.
use super::{Failure, check};
use alloc::vec::Vec;
use dross_rt::{
    Error,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::network::{Address, Endpoint, Network, NetworkError, stream_rights as sr},
    sys,
};
const SERVER: [u8; 4] = [192, 0, 2, 1];
const FIRST: [u8; 4] = [192, 0, 2, 9];
const SECOND: [u8; 4] = [192, 0, 2, 10];
const PEER: [u8; 4] = [192, 0, 2, 50];
const THEIR_MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
const OUR_MAC: [u8; 6] = [2, 0, 0, 0, 0, 2];
const ROUTER: [u8; 16] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const PREFIX: [u8; 8] = [0x20, 0x01, 0x0d, 0xb8, 0, 1, 0, 0];
struct Link {
    channel: OwnedHandle,
    /// Router solicitations come early and stop: they're noted whatever's being waited for.
    solicited: core::cell::Cell<bool>,
}
fn sum(bytes: &[u8]) -> u32 {
    bytes.chunks(2).map(|p| u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)]) as u32).sum()
}
fn fold(mut n: u32) -> u16 {
    while n >> 16 != 0 {
        n = (n & 0xffff) + (n >> 16);
    }
    !(n as u16)
}
impl Link {
    fn send(&self, frame: &[u8]) -> Result<(), Failure> {
        let mut packet = Vec::from(*b"OETH\x01\0\x02\0");
        packet.extend_from_slice(frame);
        sys::channel_write(self.channel.as_handle().as_raw(), &packet, &[])?;
        Ok(())
    }
    /// The next frame that `want` accepts, answering anything else it needs to.
    fn wait(&self, seconds: u64, want: &mut dyn FnMut(&[u8]) -> bool, what: &'static str) -> Result<Vec<u8>, Failure> {
        let end = sys::after_ms(seconds * 1000);
        let mut bytes = [0u8; 2048];
        loop {
            match sys::channel_read(self.channel.as_handle().as_raw(), &mut bytes, &mut [], end) {
                Ok((n, 0)) if n >= 8 && bytes[..4] == *b"OETH" && bytes[6] == 2 => {
                    let f = &bytes[8..n];
                    if f.len() >= 55 && f[12..14] == [0x86, 0xdd] && f[20] == 58 && f[54] == 133 {
                        self.solicited.set(true);
                    }
                    if want(f) {
                        return Ok(bytes[8..n].to_vec());
                    }
                }
                Ok(_) => {}
                Err(Error::TimedOut) => {
                    sys::log(what);
                    return Err(Failure::Check("frame the service should have sent"));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    /// A DHCP request of this type, from client to server.
    fn dhcp(&self, seconds: u64, kind: u8, what: &'static str) -> Result<Dhcp, Failure> {
        let frame = self.wait(seconds, &mut |f| parse_dhcp(f).is_some_and(|d| d.kind == kind), what)?;
        Ok(parse_dhcp(&frame).unwrap())
    }
    fn answer(&self, request: &Dhcp, kind: u8, address: [u8; 4], t1: u32, t2: u32, lease: u32) -> Result<(), Failure> {
        let mut b = alloc::vec![0u8; 42 + 240];
        b[..6].copy_from_slice(&OUR_MAC);
        b[6..12].copy_from_slice(&THEIR_MAC);
        b[12..14].copy_from_slice(&[8, 0]);
        b[14] = 0x45;
        b[22] = 64;
        b[23] = 17;
        b[26..30].copy_from_slice(&SERVER);
        b[30..34].fill(255);
        b[34..38].copy_from_slice(&[0, 67, 0, 68]);
        b[42..46].copy_from_slice(&[2, 1, 6, 0]);
        b[46..50].copy_from_slice(&request.xid.to_be_bytes());
        b[58..62].copy_from_slice(&address);
        b[70..76].copy_from_slice(&OUR_MAC);
        b[278..282].copy_from_slice(&[99, 130, 83, 99]);
        b.extend_from_slice(&[53, 1, kind, 54, 4]);
        b.extend_from_slice(&SERVER);
        if kind != 6 {
            b.extend_from_slice(&[1, 4, 255, 255, 255, 0, 3, 4, 192, 0, 2, 1, 51, 4]);
            b.extend_from_slice(&lease.to_be_bytes());
            b.extend_from_slice(&[58, 4]);
            b.extend_from_slice(&t1.to_be_bytes());
            b.extend_from_slice(&[59, 4]);
            b.extend_from_slice(&t2.to_be_bytes());
        }
        b.push(255);
        let len = b.len();
        b[16..18].copy_from_slice(&((len - 14) as u16).to_be_bytes());
        b[38..40].copy_from_slice(&((len - 34) as u16).to_be_bytes());
        let c = fold(sum(&b[14..34]));
        b[24..26].copy_from_slice(&c.to_be_bytes());
        self.send(&b)
    }
    /// Says that `target` is here, for the solicitation in `f`.
    fn neighbor_advertisement(&self, f: &[u8], target: &[u8; 16]) -> Result<(), Failure> {
        let mut icmp = alloc::vec![136u8, 0, 0, 0, 0x60, 0, 0, 0];
        icmp.extend_from_slice(target);
        icmp.extend_from_slice(&[2, 1]);
        icmp.extend_from_slice(&THEIR_MAC);
        let destination: [u8; 16] = f[22..38].try_into().unwrap();
        let c = fold(sum(target) + sum(&destination) + icmp.len() as u32 + 58 + sum(&icmp));
        icmp[2..4].copy_from_slice(&c.to_be_bytes());
        let mut b = f[6..12].to_vec();
        b.extend_from_slice(&THEIR_MAC);
        b.extend_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0]);
        b.extend_from_slice(&(icmp.len() as u16).to_be_bytes());
        b.extend_from_slice(&[58, 255]);
        b.extend_from_slice(target);
        b.extend_from_slice(&destination);
        b.extend_from_slice(&icmp);
        self.send(&b)
    }
    fn router_advertisement(&self, lifetime: u16, prefix_lifetime: u32) -> Result<(), Failure> {
        let mut icmp = alloc::vec![134u8, 0, 0, 0, 64, 0];
        icmp.extend_from_slice(&lifetime.to_be_bytes());
        icmp.extend_from_slice(&[0; 8]);
        icmp.extend_from_slice(&[1, 1]);
        icmp.extend_from_slice(&THEIR_MAC);
        icmp.extend_from_slice(&[3, 4, 64, 0xc0]);
        icmp.extend_from_slice(&prefix_lifetime.to_be_bytes());
        icmp.extend_from_slice(&prefix_lifetime.to_be_bytes());
        icmp.extend_from_slice(&[0; 4]);
        icmp.extend_from_slice(&PREFIX);
        icmp.extend_from_slice(&[0; 8]);
        let destination = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let c = fold(sum(&ROUTER) + sum(&destination) + icmp.len() as u32 + 58 + sum(&icmp));
        icmp[2..4].copy_from_slice(&c.to_be_bytes());
        let mut b = alloc::vec![0x33u8, 0x33, 0, 0, 0, 1];
        b.extend_from_slice(&THEIR_MAC);
        b.extend_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0]);
        b.extend_from_slice(&(icmp.len() as u16).to_be_bytes());
        b.extend_from_slice(&[58, 255]);
        b.extend_from_slice(&ROUTER);
        b.extend_from_slice(&destination);
        b.extend_from_slice(&icmp);
        self.send(&b)
    }
}
struct Dhcp {
    xid: u32,
    kind: u8,
    ciaddr: [u8; 4],
    source: [u8; 4],
    unicast: bool,
    requested: Option<[u8; 4]>,
    /// The client's hardware address, as the request gives it.
    mac: [u8; 6],
}
fn parse_dhcp(f: &[u8]) -> Option<Dhcp> {
    if f.len() < 42 + 244 || f[12..14] != [8, 0] || f[23] != 17 || f[36..38] != [0, 67] {
        return None;
    }
    let p = &f[42..];
    let mut at = 240;
    let (mut kind, mut requested) = (0, None);
    while *p.get(at)? != 255 {
        let n = *p.get(at + 1)? as usize;
        match p[at] {
            53 => kind = p[at + 2],
            50 => requested = Some(p.get(at + 2..at + 6)?.try_into().ok()?),
            _ => {}
        }
        at += 2 + n;
    }
    Some(Dhcp {
        xid: u32::from_be_bytes(p[4..8].try_into().unwrap()),
        kind,
        ciaddr: p[12..16].try_into().unwrap(),
        source: f[26..30].try_into().unwrap(),
        unicast: f[..6] != [255; 6],
        requested,
        mac: p[28..34].try_into().unwrap(),
    })
}
/// Who the stack says it is, asking the link for a neighbor.
fn arp_source(f: &[u8], target: [u8; 4]) -> Option<[u8; 4]> {
    (f.len() >= 42 && f[12..14] == [8, 6] && f[20..22] == [0, 1] && f[38..42] == target)
        .then(|| f[28..32].try_into().unwrap())
}
/// A neighbor solicitation for this address, with its source address.
fn solicitation(f: &[u8], target: &[u8; 16]) -> Option<[u8; 16]> {
    (f.len() >= 78 && f[12..14] == [0x86, 0xdd] && f[20] == 58 && f[54] == 135 && f[62..78] == *target)
        .then(|| f[22..38].try_into().unwrap())
}
fn check_source(link: &Link, network: &mut Network, address: [u8; 4], what: &'static str) -> Result<(), Failure> {
    let end = Deadline::from_now(Duration::from_secs(5));
    // Held until the frame is seen: dropping it would end the attempt.
    let stream = network.begin_connect(Endpoint::v4(PEER, 9), sr::ALL, end)?;
    let frame = link.wait(5, &mut |f| arp_source(f, PEER).is_some(), what)?;
    drop(stream);
    check(arp_source(&frame, PEER) == Some(address), what)
}
fn unreachable(network: &mut Network, peer: Endpoint) -> bool {
    let end = Deadline::from_now(Duration::from_secs(5));
    matches!(network.begin_connect(peer, sr::ALL, end), Err(NetworkError::Unreachable))
}
pub fn run(seed: &mut super::seed::Seed) -> Result<(), Failure> {
    let link = Link { channel: seed.take("ethernet").ok_or(Error::BadHandle)?, solicited: false.into() };
    let ready = seed.take("ready").ok_or(Error::BadHandle)?;
    let mut network = Network::new(seed.take("connect").ok_or(Error::BadHandle)?)?;
    check(seed.remaining() == 0, "address fixture has explicit grants")?;
    let discover = link.dhcp(10, 1, "discover")?;
    check(discover.requested.is_none() && discover.ciaddr == [0; 4], "discover asks for nothing")?;
    link.answer(&discover, 2, FIRST, 2, 4, 30)?;
    let request = link.dhcp(10, 3, "request")?;
    check(request.requested == Some(FIRST) && !request.unicast, "request names the offer")?;
    link.answer(&request, 5, FIRST, 2, 4, 30)?;
    // The service can accept local requests before DHCP finishes probing this address.
    let probe = link.wait(5, &mut |f| arp_source(f, FIRST).is_some(), "ARP probe")?;
    check(arp_source(&probe, FIRST) == Some([0; 4]), "probe has no source address")?;
    let mut bytes = [0; 8];
    sys::channel_read(ready.as_handle().as_raw(), &mut bytes, &mut [], sys::after_ms(10000))?;
    link.wait(5, &mut |f| arp_source(f, FIRST) == Some(FIRST), "first lease announcement")?;
    check_source(&link, &mut network, FIRST, "stack uses the lease")?;
    // Renewal: to the server, from the address, and the address stays.
    let renew = link.dhcp(5, 3, "renewal")?;
    check(
        renew.unicast && renew.ciaddr == FIRST && renew.source == FIRST && renew.requested.is_none(),
        "renewal is unicast from the lease",
    )?;
    link.answer(&renew, 5, FIRST, 2, 4, 6)?;
    check_source(&link, &mut network, FIRST, "renewal keeps the address")?;
    // Silence: renewing goes on to rebinding, broadcast, and at the end of the lease it's gone.
    let renew = link.dhcp(5, 3, "second renewal")?;
    check(renew.unicast, "second renewal is unicast")?;
    let rebind = link.dhcp(5, 3, "rebind")?;
    check(!rebind.unicast && rebind.ciaddr == FIRST, "rebinding is broadcast from the lease")?;
    let again = link.dhcp(5, 1, "discover after expiry")?;
    check(unreachable(&mut network, Endpoint::v4(PEER, 9)), "no address after expiry")?;
    sys::log("native-net-test: DHCP renew, rebind, expiry PASS");
    // A different address next, which the stack changes to.
    link.answer(&again, 2, SECOND, 2, 4, 30)?;
    let request = link.dhcp(10, 3, "second request")?;
    link.answer(&request, 5, SECOND, 2, 4, 30)?;
    link.wait(5, &mut |f| arp_source(f, SECOND) == Some(SECOND), "second lease announcement")?;
    check_source(&link, &mut network, SECOND, "stack changes to a new lease")?;
    // A refused renewal takes the address away at once.
    let renew = link.dhcp(5, 3, "renewal to refuse")?;
    link.answer(&renew, 6, [0; 4], 0, 0, 0)?;
    let _ = link.dhcp(5, 1, "discover after NAK")?;
    check(unreachable(&mut network, Endpoint::v4(PEER, 9)), "no address after NAK")?;
    sys::log("native-net-test: DHCP change of address, NAK PASS");
    // Link-local is usable, off-link IPv6 isn't, until a router says otherwise.
    let on_link = [0x20, 1, 0x0d, 0xb8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99];
    let off_link = [0x20, 1, 0x0d, 0xb8, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    check(unreachable(&mut network, Endpoint::v6(off_link, 0, 9)), "no route before a router")?;
    check(link.solicited.get(), "router solicitation")?;
    link.router_advertisement(1800, 1800)?;
    // SLAAC starts DAD for an address in the prefix, then it's ours.
    let dad = link.wait(10, &mut |f| {
        f.len() >= 78 && f[12..14] == [0x86, 0xdd] && f[54] == 135 && f[62..70] == PREFIX
    }, "DAD for a SLAAC address")?;
    check(dad[22..38] == [0; 16], "DAD is from the unspecified address")?;
    let ours: [u8; 16] = dad[62..78].try_into().unwrap();
    let end = Deadline::from_now(Duration::from_secs(5));
    // While it's tentative it can't be used, and a program connecting then gets link-local, the only address there is
    // (RFC 6724 rule 2 prefers a wider scope, among addresses that exist). That reaches this link only.
    let mut early = network.begin_connect(Endpoint::v6(on_link, 0, 9), sr::ALL, end)?;
    let source = early.info(end)?.local.map(|local| local.address);
    check(
        matches!(source, Some(Address::V6 { octets, .. }) if octets[0] == 0xfe && octets[1] == 0x80),
        "a connection during DAD uses link-local",
    )?;
    drop(early);
    dross_rt::thread::sleep(Duration::from_millis(2000));
    let held = network.begin_connect(Endpoint::v6(on_link, 0, 9), sr::ALL, end)?;
    let frame = link.wait(5, &mut |f| solicitation(f, &on_link).is_some(), "on-link neighbor")?;
    link.neighbor_advertisement(&frame, &on_link)?;
    let syn = link.wait(5, &mut |f| {
        f.len() >= 74 && f[12..14] == [0x86, 0xdd] && f[20] == 6 && f[38..54] == on_link && f[22] != 0xfe
    }, "on-link SYN")?;
    check(syn[22..38] == ours, "on-link traffic comes from the SLAAC address")?;
    drop(held);
    let held = network.begin_connect(Endpoint::v6(off_link, 0, 9), sr::ALL, end)?;
    // The advertisement gave the router's link address, so there's nothing to ask.
    let syn = link.wait(5, &mut |f| {
        f.len() >= 74 && f[12..14] == [0x86, 0xdd] && f[20] == 6 && f[38..54] == off_link
    }, "off-link SYN")?;
    check(syn[..6] == THEIR_MAC && syn[22..38] == ours, "off-link traffic goes by the router")?;
    drop(held);
    // The router leaves: the default route goes, and the prefix with it when its lifetime ends.
    link.router_advertisement(0, 1800)?;
    dross_rt::thread::sleep(Duration::from_millis(500));
    check(unreachable(&mut network, Endpoint::v6(off_link, 0, 9)), "no route once the router has left")?;
    sys::log("native-net-test: IPv6 RS, RA, SLAAC, router route and withdrawal PASS");
    Ok(())
}

/// `mode=leases`: a DHCP server on the link for as long as the link is open, whose address keeps changing: each lease
/// is six seconds, a renewal is refused, and the next lease is the other address. A program on the client's side that
/// subscribes to address changes (rtnetlink, through unixd) hears one within seconds whenever it starts listening,
/// which the Unix probe checks. No router or DNS server: the link is for its own subnet.
pub fn leases(seed: &mut super::seed::Seed) -> Result<(), Failure> {
    let link = Link { channel: seed.take("ethernet").ok_or(Error::BadHandle)?, solicited: false.into() };
    let mut next = FIRST;
    let mut bytes = [0u8; 2048];
    loop {
        // Until the link closes, at the end of the run.
        let n = match sys::channel_read(link.channel.as_handle().as_raw(), &mut bytes, &mut [], dross_rt::FOREVER) {
            Ok((n, 0)) => n,
            Ok(_) => continue,
            Err(_) => return Ok(()),
        };
        if n < 8 || bytes[..4] != *b"OETH" || bytes[6] != 2 {
            continue;
        }
        let Some(request) = parse_dhcp(&bytes[8..n]) else { continue };
        match request.kind {
            1 => link.subnet_answer(&request, 2, next, 6)?,
            3 if request.ciaddr != [0; 4] => {
                // A renewal: refused, so the client starts again and gets the other address.
                link.subnet_answer(&request, 6, request.ciaddr, 0)?;
                next = if request.ciaddr == FIRST { SECOND } else { FIRST };
            }
            3 => link.subnet_answer(&request, 5, request.requested.unwrap_or(next), 6)?,
            _ => {}
        }
    }
}
impl Link {
    /// `answer` with no router or DNS server, renewal at half the lease and rebinding at three quarters.
    fn subnet_answer(&self, request: &Dhcp, kind: u8, address: [u8; 4], lease: u32) -> Result<(), Failure> {
        let mut b = alloc::vec![0u8; 42 + 240];
        // Broadcast, so it reaches the client whatever its link's address.
        b[..6].fill(255);
        b[6..12].copy_from_slice(&THEIR_MAC);
        b[12..14].copy_from_slice(&[8, 0]);
        b[14] = 0x45;
        b[22] = 64;
        b[23] = 17;
        b[26..30].copy_from_slice(&SERVER);
        b[30..34].fill(255);
        b[34..38].copy_from_slice(&[0, 67, 0, 68]);
        b[42..46].copy_from_slice(&[2, 1, 6, 0]);
        b[46..50].copy_from_slice(&request.xid.to_be_bytes());
        b[70..76].copy_from_slice(&request.mac);
        if kind != 6 {
            b[58..62].copy_from_slice(&address);
        }
        b[278..282].copy_from_slice(&[99, 130, 83, 99]);
        b.extend_from_slice(&[53, 1, kind, 54, 4]);
        b.extend_from_slice(&SERVER);
        if kind != 6 {
            b.extend_from_slice(&[1, 4, 255, 255, 255, 0, 51, 4]);
            b.extend_from_slice(&lease.to_be_bytes());
            b.extend_from_slice(&[58, 4]);
            b.extend_from_slice(&(lease / 2).to_be_bytes());
            b.extend_from_slice(&[59, 4]);
            b.extend_from_slice(&(lease * 3 / 4).to_be_bytes());
        }
        b.push(255);
        let len = b.len();
        b[16..18].copy_from_slice(&((len - 14) as u16).to_be_bytes());
        b[38..40].copy_from_slice(&((len - 34) as u16).to_be_bytes());
        let c = fold(sum(&b[14..34]));
        b[24..26].copy_from_slice(&c.to_be_bytes());
        self.send(&b)
    }
}
