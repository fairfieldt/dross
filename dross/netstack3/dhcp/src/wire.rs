//! Bounded DHCPv4 and ARP frames, whole Ethernet frames in and out.
use alloc::vec::Vec;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Address,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Discover = 1,
    Offer = 2,
    Request = 3,
    Decline = 4,
    Ack = 5,
    Nak = 6,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub message: Message,
    pub address: [u8; 4],
    pub server: [u8; 4],
    pub mask: Option<[u8; 4]>,
    pub router: Option<[u8; 4]>,
    /// The first two DNS servers named, in the server's order of preference.
    pub dns: [Option<[u8; 4]>; 2],
    pub lease_seconds: Option<u32>,
    pub renew_seconds: Option<u32>,
    pub rebind_seconds: Option<u32>,
}
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub xid: u32,
    pub message: Message,
    pub seconds: u16,
    pub ciaddr: [u8; 4],
    pub requested: Option<[u8; 4]>,
    pub server: Option<[u8; 4]>,
    /// Who to send it to, if not everyone.
    pub destination: Option<([u8; 6], [u8; 4])>,
}
pub fn prefix(mask: [u8; 4]) -> Result<u8, Error> {
    let n = u32::from_be_bytes(mask);
    let ones = n.leading_ones();
    if n != u32::MAX.checked_shl(32 - ones).unwrap_or(0) {
        return Err(Error::Address);
    }
    Ok(ones as u8)
}
fn ip_valid(ip: [u8; 4]) -> bool {
    ip[0] != 0 && ip[0] != 127 && ip[0] < 224 && ip != [255; 4]
}
fn sum(bytes: &[u8]) -> u32 {
    bytes
        .chunks(2)
        .map(|p| u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)]) as u32)
        .sum()
}
fn fold(mut n: u32) -> u16 {
    while n >> 16 != 0 {
        n = (n & 0xffff) + (n >> 16)
    }
    !(n as u16)
}
fn checksum(bytes: &[u8]) -> u16 {
    fold(sum(bytes))
}
fn udp_checksum(src: &[u8], dest: &[u8], udp: &[u8]) -> u16 {
    fold(sum(src) + sum(dest) + 17 + udp.len() as u32 + sum(udp))
}
fn option(bytes: &mut Vec<u8>, tag: u8, value: &[u8]) {
    bytes.push(tag);
    bytes.push(value.len() as u8);
    bytes.extend_from_slice(value);
}
/// `hostname`: the machine's name, sent as option 12 (RFC 2132) so the network can name it in turn.
pub fn build(mac: [u8; 6], hostname: Option<&[u8]>, r: &Request) -> Vec<u8> {
    let mut b = alloc::vec![0; 42 + 240];
    match r.destination {
        Some((destination_mac, _)) => b[..6].copy_from_slice(&destination_mac),
        None => b[..6].fill(255),
    }
    b[6..12].copy_from_slice(&mac);
    b[12..14].copy_from_slice(&[8, 0]);
    b[14] = 0x45;
    b[18..20].copy_from_slice(&(r.xid as u16).to_be_bytes());
    b[22] = 64;
    b[23] = 17;
    b[26..30].copy_from_slice(&r.ciaddr);
    match r.destination {
        Some((_, ip)) => b[30..34].copy_from_slice(&ip),
        None => b[30..34].fill(255),
    }
    b[34..38].copy_from_slice(&[0, 68, 0, 67]);
    let p = &mut b[42..];
    p[0..4].copy_from_slice(&[1, 1, 6, 0]);
    p[4..8].copy_from_slice(&r.xid.to_be_bytes());
    p[8..10].copy_from_slice(&r.seconds.to_be_bytes());
    // Before there's an address to unicast to, ask for a broadcast (RFC 2131 section 4.1).
    let broadcast = r.message != Message::Decline && r.ciaddr == [0; 4];
    p[10..12].copy_from_slice(&(if broadcast { 0x8000u16 } else { 0 }).to_be_bytes());
    p[12..16].copy_from_slice(&r.ciaddr);
    p[28..34].copy_from_slice(&mac);
    p[236..240].copy_from_slice(&[99, 130, 83, 99]);
    option(&mut b, 53, &[r.message as u8]);
    let mut client = [1; 7];
    client[1..].copy_from_slice(&mac);
    option(&mut b, 61, &client);
    if let Some(address) = r.requested {
        option(&mut b, 50, &address);
    }
    if let Some(server) = r.server {
        option(&mut b, 54, &server);
    }
    if r.message != Message::Decline {
        if let Some(name) = hostname {
            option(&mut b, 12, name);
        }
        option(&mut b, 55, &[1, 3, 6, 51, 58, 59]);
        option(&mut b, 57, &576u16.to_be_bytes());
    }
    b.push(255);
    b.resize(b.len().max(342), 0);
    let iplen = (b.len() - 14) as u16;
    let udplen = (b.len() - 34) as u16;
    b[16..18].copy_from_slice(&iplen.to_be_bytes());
    b[38..40].copy_from_slice(&udplen.to_be_bytes());
    let c = checksum(&b[14..34]);
    b[24..26].copy_from_slice(&c.to_be_bytes());
    let c = udp_checksum(&b[26..30], &b[30..34], &b[34..]);
    b[40..42].copy_from_slice(&if c == 0 { u16::MAX } else { c }.to_be_bytes());
    b
}
/// RFC 5227: asks who has the address, from no address, so that no one's ARP table learns anything.
pub fn arp_probe(mac: [u8; 6], address: [u8; 4]) -> Vec<u8> {
    let mut b = alloc::vec![0; 60];
    b[..6].fill(255);
    b[6..12].copy_from_slice(&mac);
    b[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    b[22..28].copy_from_slice(&mac);
    b[38..42].copy_from_slice(&address);
    b
}
/// An ARP frame from someone else, who has the address or is probing for it too.
pub fn claims(b: &[u8], mac: [u8; 6], address: [u8; 4]) -> bool {
    if b.len() < 42 || b[12..20] != [8, 6, 0, 1, 8, 0, 6, 4] || b[20] != 0 || !matches!(b[21], 1 | 2) {
        return false;
    }
    b[22..28] != mac && (b[28..32] == address || b[28..32] == [0; 4] && b[38..42] == address)
}
/// A frame for a client: IPv4, UDP, to port 68.
pub fn is_client_frame(b: &[u8]) -> bool {
    b.len() >= 42
        && b[12..14] == [8, 0]
        && b[14] == 0x45
        && b[23] == 17
        // Not a fragment; don't-fragment may be set, as a Linux server's plain UDP socket sets it.
        && u16::from_be_bytes([b[20], b[21]]) & 0x3fff == 0
        && b[36..38] == [0, 68]
}
/// Options from one region. `overload` is what option 52 said, if this region is where it was.
fn options(region: &[u8], found: &mut Options) -> Result<bool, Error> {
    let mut at = 0;
    while at < region.len() {
        let tag = region[at];
        at += 1;
        if tag == 0 {
            continue;
        }
        if tag == 255 {
            return Ok(true);
        }
        let n = *region.get(at).ok_or(Error::Malformed)? as usize;
        at += 1;
        let value = region.get(at..at + n).ok_or(Error::Malformed)?;
        at += n;
        let word = |v: &[u8]| -> Result<u32, Error> {
            Ok(u32::from_be_bytes(v.try_into().map_err(|_| Error::Malformed)?))
        };
        match tag {
            53 => {
                if found.message.is_some() || n != 1 {
                    return Err(Error::Malformed);
                }
                found.message = Some(match value[0] {
                    2 => Message::Offer,
                    5 => Message::Ack,
                    6 => Message::Nak,
                    _ => return Err(Error::Malformed),
                });
            }
            54 => {
                if found.server.is_some() || n != 4 {
                    return Err(Error::Malformed);
                }
                found.server = Some(value.try_into().unwrap());
            }
            1 => {
                if found.mask.is_some() || n != 4 {
                    return Err(Error::Malformed);
                }
                let m = value.try_into().unwrap();
                prefix(m)?;
                found.mask = Some(m);
            }
            3 => {
                if found.router.is_some() || n == 0 || n % 4 != 0 {
                    return Err(Error::Malformed);
                }
                let ip = value[..4].try_into().unwrap();
                if !ip_valid(ip) {
                    return Err(Error::Address);
                }
                found.router = Some(ip);
            }
            6 => {
                if n == 0 || n % 4 != 0 {
                    return Err(Error::Malformed);
                }
                // RFC 3396: a long option may come in parts, each continuing the last.
                for server in value.chunks_exact(4) {
                    let ip: [u8; 4] = server.try_into().unwrap();
                    // A bad entry is skipped rather than refusing the lease: the address is what matters most.
                    if let Some(slot) = found.dns.iter_mut().find(|s| s.is_none()).filter(|_| ip_valid(ip)) {
                        *slot = Some(ip);
                    }
                }
            }
            51 => {
                if found.lease.is_some() {
                    return Err(Error::Malformed);
                }
                let secs = word(value)?;
                if secs == 0 {
                    return Err(Error::Address);
                }
                found.lease = Some(secs);
            }
            58 => found.renew = Some(word(value)?),
            59 => found.rebind = Some(word(value)?),
            52 => {
                if n != 1 || found.overload != 0 || !(1..=3).contains(&value[0]) {
                    return Err(Error::Malformed);
                }
                found.overload = value[0];
            }
            _ => {}
        }
    }
    Ok(false)
}
#[derive(Default)]
struct Options {
    message: Option<Message>,
    server: Option<[u8; 4]>,
    mask: Option<[u8; 4]>,
    router: Option<[u8; 4]>,
    dns: [Option<[u8; 4]>; 2],
    lease: Option<u32>,
    renew: Option<u32>,
    rebind: Option<u32>,
    overload: u8,
}
/// Ignore unrelated Ethernet frames; reject malformed DHCP replies rather than
/// accepting truncated options, a different transaction or a different client.
pub fn parse(b: &[u8], mac: [u8; 6], xid: u32) -> Result<Option<Reply>, Error> {
    if b.len() < 42 || b[12..14] != [8, 0] || b[23] != 17 {
        return Ok(None);
    }
    if b[..6] != mac && b[..6] != [255; 6] {
        return Ok(None);
    }
    if b[14] != 0x45
        || checksum(&b[14..34]) != 0
        || u16::from_be_bytes([b[20], b[21]]) & 0x3fff != 0
    {
        return Err(Error::Malformed);
    }
    if b[34..38] != [0, 67, 0, 68] {
        return Ok(None);
    }
    let iplen = u16::from_be_bytes([b[16], b[17]]) as usize;
    let udplen = u16::from_be_bytes([b[38], b[39]]) as usize;
    if iplen < 28 + 240 || iplen + 14 > b.len() || udplen + 20 != iplen {
        return Err(Error::Malformed);
    }
    let udp = &b[34..14 + iplen];
    if b[40..42] != [0, 0] && udp_checksum(&b[26..30], &b[30..34], udp) != 0 {
        return Err(Error::Malformed);
    }
    let p = &udp[8..];
    if p[..4] != [2, 1, 6, 0]
        || p[4..8] != xid.to_be_bytes()
        || p[28..34] != mac
        || p[236..240] != [99, 130, 83, 99]
    {
        return Err(Error::Malformed);
    }
    let address = p[16..20].try_into().unwrap();
    let mut found = Options::default();
    let mut ended = options(&p[240..], &mut found)?;
    // RFC 2132 section 9.3: more options in the file field, then in the server name field.
    if found.overload & 1 != 0 {
        ended &= options(&p[108..236], &mut found)?;
    }
    if found.overload & 2 != 0 {
        ended &= options(&p[44..108], &mut found)?;
    }
    let message = found.message.ok_or(Error::Malformed)?;
    let server = found.server.ok_or(Error::Malformed)?;
    if !ended || !ip_valid(server) || (message != Message::Nak && !ip_valid(address)) {
        return Err(Error::Address);
    }
    Ok(Some(Reply {
        message,
        address,
        server,
        mask: found.mask,
        router: found.router,
        dns: found.dns,
        lease_seconds: found.lease,
        renew_seconds: found.renew,
        rebind_seconds: found.rebind,
    }))
}
