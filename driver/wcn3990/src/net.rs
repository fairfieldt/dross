//! The IPv4 a Wi-Fi station needs once its link is up: DHCP (RFC 2131 and
//! RFC 2132) for an address, ARP (RFC 826) for the gateway and for answering
//! requests for our own address, and ICMP echo (RFC 792). The payloads here
//! are what follows the EtherType; the caller adds LLC/SNAP and 802.11
//! framing.
use crate::{Error, Result};
use alloc::string::String;
use alloc::vec::Vec;

pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const ETHERTYPE_ARP: u16 = 0x0806;

/// IPv4 protocol numbers.
pub const PROTO_ICMP: u8 = 1;
pub const PROTO_UDP: u8 = 17;

/// ARP operations (RFC 826).
pub const ARP_REQUEST: u16 = 1;
pub const ARP_REPLY: u16 = 2;

/// ICMP echo types (RFC 792).
pub const ICMP_ECHO_REPLY: u8 = 0;
pub const ICMP_ECHO_REQUEST: u8 = 8;

/// UDP ports of DHCP (RFC 2131 section 4.1).
pub const DHCP_SERVER_PORT: u16 = 67;
pub const DHCP_CLIENT_PORT: u16 = 68;

/// DHCP message types, option 53 (RFC 2132 section 9.6).
pub const DHCP_DISCOVER: u8 = 1;
pub const DHCP_OFFER: u8 = 2;
pub const DHCP_REQUEST: u8 = 3;
pub const DHCP_DECLINE: u8 = 4;
pub const DHCP_ACK: u8 = 5;
pub const DHCP_NAK: u8 = 6;

/// Magic cookie 99.130.83.99 that starts the options field (RFC 2131 section 3).
pub const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];
/// Offset of the magic cookie in a BOOTP message.
const DHCP_COOKIE_OFFSET: usize = 236;
/// Offset of the first option.
const DHCP_OPTIONS_OFFSET: usize = 240;
/// BOOTP minimum message length (RFC 1542 section 2.1).
const BOOTP_MIN_LEN: usize = 300;
/// Parameter request list sent in DISCOVER and REQUEST: subnet mask, router,
/// DNS servers, domain name, lease time, server identifier.
const DHCP_PARAMETERS: [u8; 6] = [1, 3, 6, 15, 51, 54];

const ARP_LEN: usize = 28;
const IPV4_HEADER_LEN: usize = 20;
const UDP_HEADER_LEN: usize = 8;
const ICMP_ECHO_HEADER_LEN: usize = 8;

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn addr<const N: usize>(b: &[u8], at: usize) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&b[at..at + N]);
    out
}

/// Adds `data` to a running one's-complement sum as big-endian 16-bit words,
/// padding an odd final byte with zero (RFC 1071 section 4.1). Only the last
/// slice of a sum may have odd length.
fn sum16(mut acc: u32, data: &[u8]) -> u32 {
    let (words, rest) = data.as_chunks::<2>();
    for w in words {
        acc += u32::from(u16::from_be_bytes(*w));
        acc = (acc & 0xffff) + (acc >> 16);
    }
    if let [last] = rest {
        acc += u32::from(*last) << 8;
        acc = (acc & 0xffff) + (acc >> 16);
    }
    acc
}

fn finish(acc: u32) -> u16 {
    let mut acc = acc;
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

/// RFC 1071 Internet checksum, in host order (`to_be_bytes()` gives the wire
/// bytes). Over data that already holds a correct checksum it returns 0.
pub fn checksum(data: &[u8]) -> u16 {
    finish(sum16(0, data))
}

/// Sum of the UDP pseudo-header (RFC 768): source, destination, zero,
/// protocol, UDP length.
fn pseudo_header_sum(src: [u8; 4], dst: [u8; 4], protocol: u8, length: u16) -> u32 {
    let mut acc = sum16(0, &src);
    acc = sum16(acc, &dst);
    acc = sum16(acc, &[0, protocol]);
    sum16(acc, &length.to_be_bytes())
}

/// An Ethernet/IPv4 ARP packet (RFC 826).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Arp {
    pub op: u16,
    pub sender_mac: [u8; 6],
    pub sender_ip: [u8; 4],
    pub target_mac: [u8; 6],
    pub target_ip: [u8; 4],
}

fn arp(op: u16, sender_mac: [u8; 6], sender_ip: [u8; 4], target_mac: [u8; 6], target_ip: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ARP_LEN);
    out.extend_from_slice(&1u16.to_be_bytes()); // hardware type: Ethernet
    out.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    out.push(6);
    out.push(4);
    out.extend_from_slice(&op.to_be_bytes());
    out.extend_from_slice(&sender_mac);
    out.extend_from_slice(&sender_ip);
    out.extend_from_slice(&target_mac);
    out.extend_from_slice(&target_ip);
    out
}

/// ARP request asking who has `target_ip`; the target MAC is zero.
pub fn arp_request(sender_mac: [u8; 6], sender_ip: [u8; 4], target_ip: [u8; 4]) -> Vec<u8> {
    arp(ARP_REQUEST, sender_mac, sender_ip, [0; 6], target_ip)
}

/// ARP reply telling `target_mac`/`target_ip` that `sender_ip` is at `sender_mac`.
pub fn arp_reply(sender_mac: [u8; 6], sender_ip: [u8; 4], target_mac: [u8; 6], target_ip: [u8; 4]) -> Vec<u8> {
    arp(ARP_REPLY, sender_mac, sender_ip, target_mac, target_ip)
}

/// Parses an Ethernet/IPv4 ARP request or reply. Trailing bytes (Ethernet
/// padding) are ignored.
pub fn parse_arp(b: &[u8]) -> Result<Arp> {
    if b.len() < ARP_LEN {
        return Err(Error::Length);
    }
    if be16(b, 0) != 1 || be16(b, 2) != ETHERTYPE_IPV4 || b[4] != 6 || b[5] != 4 {
        return Err(Error::Unsupported);
    }
    let op = be16(b, 6);
    if op != ARP_REQUEST && op != ARP_REPLY {
        return Err(Error::Unsupported);
    }
    Ok(Arp {
        op,
        sender_mac: addr(b, 8),
        sender_ip: addr(b, 14),
        target_mac: addr(b, 18),
        target_ip: addr(b, 24),
    })
}

/// IPv4 datagram with a 20-byte header: no options, not fragmented, TTL 64.
pub fn ipv4(src: [u8; 4], dst: [u8; 4], protocol: u8, ident: u16, payload: &[u8]) -> Vec<u8> {
    let total = IPV4_HEADER_LEN + payload.len();
    let mut out = Vec::with_capacity(total);
    out.push(0x45); // version 4, IHL 5
    out.push(0); // TOS
    out.extend_from_slice(&(total as u16).to_be_bytes());
    out.extend_from_slice(&ident.to_be_bytes());
    out.extend_from_slice(&[0, 0]); // flags, fragment offset
    out.push(64); // TTL
    out.push(protocol);
    out.extend_from_slice(&[0, 0]); // header checksum, filled below
    out.extend_from_slice(&src);
    out.extend_from_slice(&dst);
    let sum = checksum(&out[..IPV4_HEADER_LEN]);
    out[10..12].copy_from_slice(&sum.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// A parsed IPv4 datagram.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ipv4<'a> {
    pub src: [u8; 4],
    pub dst: [u8; 4],
    pub protocol: u8,
    pub ttl: u8,
    pub payload: &'a [u8],
}

/// Parses an IPv4 datagram, skipping options. The header checksum must
/// verify; bytes past the total length (link padding) are ignored; fragments
/// are not reassembled and return `Unsupported`.
pub fn parse_ipv4(b: &[u8]) -> Result<Ipv4<'_>> {
    if b.len() < IPV4_HEADER_LEN {
        return Err(Error::Length);
    }
    if b[0] >> 4 != 4 {
        return Err(Error::Unsupported);
    }
    let header_len = usize::from(b[0] & 0x0f) * 4;
    if header_len < IPV4_HEADER_LEN {
        return Err(Error::Malformed);
    }
    let total = usize::from(be16(b, 2));
    if total < header_len {
        return Err(Error::Malformed);
    }
    if total > b.len() {
        return Err(Error::Length);
    }
    if checksum(&b[..header_len]) != 0 {
        return Err(Error::Malformed);
    }
    let flags_fragment = be16(b, 6);
    // More fragments (0x2000) or a nonzero fragment offset.
    if flags_fragment & 0x3fff != 0 {
        return Err(Error::Unsupported);
    }
    Ok(Ipv4 {
        src: addr(b, 12),
        dst: addr(b, 16),
        protocol: b[9],
        ttl: b[8],
        payload: &b[header_len..total],
    })
}

/// UDP header and payload, with the checksum over the IPv4 pseudo-header
/// (RFC 768). A computed checksum of 0 is sent as 0xFFFF.
pub fn udp(src: [u8; 4], dst: [u8; 4], src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
    let length = UDP_HEADER_LEN + payload.len();
    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&src_port.to_be_bytes());
    out.extend_from_slice(&dst_port.to_be_bytes());
    out.extend_from_slice(&(length as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(payload);
    let acc = pseudo_header_sum(src, dst, PROTO_UDP, length as u16);
    let mut sum = finish(sum16(acc, &out));
    if sum == 0 {
        sum = 0xffff;
    }
    out[6..8].copy_from_slice(&sum.to_be_bytes());
    out
}

/// A parsed UDP datagram.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Udp<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

/// Parses the UDP datagram in an IPv4 payload. The UDP length bounds the
/// payload; a nonzero checksum must verify.
pub fn parse_udp<'a>(ip: &Ipv4<'a>) -> Result<Udp<'a>> {
    if ip.protocol != PROTO_UDP {
        return Err(Error::Unsupported);
    }
    let b = ip.payload;
    if b.len() < UDP_HEADER_LEN {
        return Err(Error::Length);
    }
    let length = usize::from(be16(b, 4));
    if length < UDP_HEADER_LEN {
        return Err(Error::Malformed);
    }
    if length > b.len() {
        return Err(Error::Length);
    }
    let datagram = &b[..length];
    if be16(b, 6) != 0 {
        let acc = pseudo_header_sum(ip.src, ip.dst, PROTO_UDP, length as u16);
        if finish(sum16(acc, datagram)) != 0 {
            return Err(Error::Malformed);
        }
    }
    Ok(Udp {
        src_port: be16(b, 0),
        dst_port: be16(b, 2),
        payload: &datagram[UDP_HEADER_LEN..],
    })
}

/// The UDP datagram in an IPv4 payload without rejecting a bad checksum:
/// returns whether the checksum verified (true when it is absent).
pub fn parse_udp_unchecked<'a>(ip: &Ipv4<'a>) -> Result<(Udp<'a>, bool)> {
    if ip.protocol != PROTO_UDP {
        return Err(Error::Unsupported);
    }
    let b = ip.payload;
    if b.len() < UDP_HEADER_LEN {
        return Err(Error::Length);
    }
    let length = usize::from(be16(b, 4)).clamp(UDP_HEADER_LEN, b.len());
    let datagram = &b[..length];
    let ok = be16(b, 6) == 0 || {
        let acc = pseudo_header_sum(ip.src, ip.dst, PROTO_UDP, be16(b, 4));
        usize::from(be16(b, 4)) == length && finish(sum16(acc, datagram)) == 0
    };
    Ok((Udp { src_port: be16(b, 0), dst_port: be16(b, 2), payload: &datagram[UDP_HEADER_LEN..] }, ok))
}

/// ICMP echo request (type 8, code 0) with its checksum.
pub fn icmp_echo_request(ident: u16, seq: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ICMP_ECHO_HEADER_LEN + data.len());
    out.push(ICMP_ECHO_REQUEST);
    out.push(0);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&ident.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(data);
    let sum = checksum(&out);
    out[2..4].copy_from_slice(&sum.to_be_bytes());
    out
}

/// A parsed ICMP echo request or reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IcmpEcho<'a> {
    /// `ICMP_ECHO_REQUEST` or `ICMP_ECHO_REPLY`.
    pub kind: u8,
    pub ident: u16,
    pub seq: u16,
    pub data: &'a [u8],
}

/// Parses an ICMP echo request or reply (the whole IPv4 payload). Other ICMP
/// types return `Unsupported`; the checksum must verify.
pub fn parse_icmp_echo(b: &[u8]) -> Result<IcmpEcho<'_>> {
    if b.len() < ICMP_ECHO_HEADER_LEN {
        return Err(Error::Length);
    }
    let kind = b[0];
    if (kind != ICMP_ECHO_REQUEST && kind != ICMP_ECHO_REPLY) || b[1] != 0 {
        return Err(Error::Unsupported);
    }
    if checksum(b) != 0 {
        return Err(Error::Malformed);
    }
    Ok(IcmpEcho {
        kind,
        ident: be16(b, 4),
        seq: be16(b, 6),
        data: &b[ICMP_ECHO_HEADER_LEN..],
    })
}

/// BOOTP fixed fields for a client message with the broadcast flag set,
/// followed by the magic cookie.
fn dhcp_client_header(xid: u32, mac: [u8; 6]) -> Vec<u8> {
    let mut out = Vec::with_capacity(BOOTP_MIN_LEN);
    out.resize(DHCP_OPTIONS_OFFSET, 0);
    out[0] = 1; // op: BOOTREQUEST
    out[1] = 1; // htype: Ethernet
    out[2] = 6; // hlen
    out[4..8].copy_from_slice(&xid.to_be_bytes());
    out[10..12].copy_from_slice(&0x8000u16.to_be_bytes()); // broadcast
    out[28..34].copy_from_slice(&mac);
    out[DHCP_COOKIE_OFFSET..DHCP_OPTIONS_OFFSET].copy_from_slice(&DHCP_MAGIC_COOKIE);
    out
}

fn dhcp_finish(mut out: Vec<u8>) -> Vec<u8> {
    out.extend_from_slice(&[55, DHCP_PARAMETERS.len() as u8]);
    out.extend_from_slice(&DHCP_PARAMETERS);
    out.push(255);
    if out.len() < BOOTP_MIN_LEN {
        out.resize(BOOTP_MIN_LEN, 0);
    }
    out
}

fn dhcp_client_id(out: &mut Vec<u8>, mac: [u8; 6]) {
    out.extend_from_slice(&[61, 7, 1]);
    out.extend_from_slice(&mac);
}

/// DHCPDISCOVER (RFC 2131 section 4.4.1), broadcast flag set.
pub fn dhcp_discover(xid: u32, mac: [u8; 6]) -> Vec<u8> {
    let mut out = dhcp_client_header(xid, mac);
    out.extend_from_slice(&[53, 1, DHCP_DISCOVER]);
    dhcp_client_id(&mut out, mac);
    dhcp_finish(out)
}

/// DHCPREQUEST in the SELECTING state (RFC 2131 section 4.3.2): ciaddr zero,
/// requested IP address and server identifier from the chosen offer.
pub fn dhcp_request(xid: u32, mac: [u8; 6], requested: [u8; 4], server: [u8; 4]) -> Vec<u8> {
    let mut out = dhcp_client_header(xid, mac);
    out.extend_from_slice(&[53, 1, DHCP_REQUEST]);
    dhcp_client_id(&mut out, mac);
    out.extend_from_slice(&[50, 4]);
    out.extend_from_slice(&requested);
    out.extend_from_slice(&[54, 4]);
    out.extend_from_slice(&server);
    dhcp_finish(out)
}

/// The fields of a server's DHCP message a client acts on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DhcpReply {
    pub op: u8,
    pub xid: u32,
    pub yiaddr: [u8; 4],
    pub siaddr: [u8; 4],
    pub chaddr: [u8; 6],
    pub message_type: u8,
    pub server_id: Option<[u8; 4]>,
    /// First router of option 3.
    pub router: Option<[u8; 4]>,
    pub subnet_mask: Option<[u8; 4]>,
    pub lease_seconds: Option<u32>,
    pub dns: Vec<[u8; 4]>,
}

fn option_addr(value: &[u8]) -> Result<[u8; 4]> {
    value.try_into().map_err(|_| Error::Malformed)
}

fn option_addrs(value: &[u8]) -> Result<impl Iterator<Item = [u8; 4]> + '_> {
    let (addrs, rest) = value.as_chunks::<4>();
    if addrs.is_empty() || !rest.is_empty() {
        return Err(Error::Malformed);
    }
    Ok(addrs.iter().copied())
}

/// Parses a server's DHCP message (OFFER, ACK or NAK) as leniently as RFC
/// 2131 allows: op 2 and the magic cookie are required, option 53 must be
/// present; options may come in any order with padding; option overload (52)
/// is followed into file and sname; the first instance of each option wins;
/// an option with an unexpected length is skipped, and a truncated option
/// ends the walk instead of failing the message.
pub fn parse_dhcp(b: &[u8]) -> Result<DhcpReply> {
    if b.len() < DHCP_OPTIONS_OFFSET {
        return Err(Error::Length);
    }
    if b[0] != 2 {
        return Err(Error::Unsupported);
    }
    if b[DHCP_COOKIE_OFFSET..DHCP_OPTIONS_OFFSET] != DHCP_MAGIC_COOKIE {
        return Err(Error::Malformed);
    }
    let mut reply = DhcpReply {
        op: b[0],
        xid: be32(b, 4),
        yiaddr: addr(b, 16),
        siaddr: addr(b, 20),
        chaddr: addr(b, 28),
        message_type: 0,
        server_id: None,
        router: None,
        subnet_mask: None,
        lease_seconds: None,
        dns: Vec::new(),
    };
    let mut message_type = None;
    let mut overload = 0u8;
    let mut have_dns = false;
    let mut walk = |area: &[u8], reply: &mut DhcpReply, overload: &mut u8| {
        let mut at = 0;
        while at < area.len() {
            let code = area[at];
            if code == 0 {
                at += 1;
                continue;
            }
            if code == 255 {
                break;
            }
            let Some(&len) = area.get(at + 1) else { break };
            let Some(value) = area.get(at + 2..at + 2 + usize::from(len)) else { break };
            at += 2 + usize::from(len);
            match code {
                1 if reply.subnet_mask.is_none() => reply.subnet_mask = option_addr(value).ok(),
                3 if reply.router.is_none() => reply.router = option_addrs(value).ok().and_then(|mut a| a.next()),
                6 if !have_dns => {
                    if let Ok(a) = option_addrs(value) {
                        reply.dns.extend(a);
                        have_dns = true;
                    }
                }
                51 if reply.lease_seconds.is_none() => reply.lease_seconds = option_addr(value).ok().map(u32::from_be_bytes),
                52 if value.len() == 1 => *overload = value[0],
                53 if message_type.is_none() && value.len() == 1 => message_type = Some(value[0]),
                54 if reply.server_id.is_none() => reply.server_id = option_addr(value).ok(),
                _ => {}
            }
        }
    };
    walk(&b[DHCP_OPTIONS_OFFSET..], &mut reply, &mut overload);
    let mut ignored = 0;
    if overload & 1 != 0 {
        walk(&b[108..236], &mut reply, &mut ignored);
    }
    if overload & 2 != 0 {
        walk(&b[44..108], &mut reply, &mut ignored);
    }
    reply.message_type = message_type.ok_or(Error::Missing)?;
    Ok(reply)
}

/// Dotted-quad text of an IPv4 address.
pub fn ip_text(ip: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const MAC: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    const GW_MAC: [u8; 6] = [0x0a, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    const ME: [u8; 4] = [192, 168, 0, 199];
    const GW: [u8; 4] = [192, 168, 0, 1];

    // RFC 1071 section 3, "Numerical Examples": bytes 00 01 f2 03 f4 f5 f6 f7
    // have one's-complement sum ddf2; the checksum is its complement, 220d
    // (also computed with python3).
    #[test]
    fn rfc1071_example() {
        assert_eq!(checksum(&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]), 0x220d);
    }

    // RFC 1071 section 4.1: an odd final byte is padded with zero.
    // 0x0102 + 0x0300 = 0x0402, complement 0xfbfd (by hand and python3).
    #[test]
    fn odd_length_checksum() {
        assert_eq!(checksum(&[0x01, 0x02, 0x03]), 0xfbfd);
        assert_eq!(checksum(&[0x01, 0x02, 0x03]), checksum(&[0x01, 0x02, 0x03, 0x00]));
    }

    // Widely used example IPv4 header (UDP, 192.168.0.1 -> 192.168.0.199,
    // total length 0x73, DF set) whose checksum is b861; recomputed with
    // python3 over the header with the checksum field zeroed.
    const KNOWN_HEADER: [u8; 20] = [
        0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0xb8, 0x61, 0xc0, 0xa8, 0x00, 0x01, 0xc0,
        0xa8, 0x00, 0xc7,
    ];

    #[test]
    fn known_ipv4_header_checksum() {
        assert_eq!(checksum(&KNOWN_HEADER), 0);
        let mut zeroed = KNOWN_HEADER;
        zeroed[10] = 0;
        zeroed[11] = 0;
        assert_eq!(checksum(&zeroed), 0xb861);
    }

    #[test]
    fn parse_known_ipv4_header() {
        let mut packet = KNOWN_HEADER.to_vec();
        packet.resize(0x73, 0xab);
        packet.extend_from_slice(&[0; 4]); // link padding past total length
        let ip = parse_ipv4(&packet).unwrap();
        assert_eq!(ip.src, GW);
        assert_eq!(ip.dst, ME);
        assert_eq!(ip.protocol, PROTO_UDP);
        assert_eq!(ip.ttl, 64);
        assert_eq!(ip.payload.len(), 0x73 - 20);

        let mut bad = packet.clone();
        bad[15] ^= 1;
        assert_eq!(parse_ipv4(&bad), Err(Error::Malformed));
        assert_eq!(parse_ipv4(&packet[..0x72]), Err(Error::Length));
    }

    /// Rewrites flags/fragment and fixes the header checksum so only the
    /// fragment check can reject it.
    fn with_fragment(field: u16) -> Vec<u8> {
        let mut p = ipv4(GW, ME, PROTO_UDP, 7, &[0; 8]);
        p[6..8].copy_from_slice(&field.to_be_bytes());
        p[10..12].copy_from_slice(&[0, 0]);
        let sum = checksum(&p[..20]);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        p
    }

    #[test]
    fn ipv4_rejects_fragments() {
        assert!(parse_ipv4(&with_fragment(0x4000)).is_ok()); // DF alone is fine
        assert_eq!(parse_ipv4(&with_fragment(0x2000)), Err(Error::Unsupported)); // MF
        assert_eq!(parse_ipv4(&with_fragment(0x0001)), Err(Error::Unsupported)); // offset 8
    }

    #[test]
    fn ipv4_build_and_parse() {
        let p = ipv4(ME, GW, PROTO_ICMP, 0x1234, b"abc");
        assert_eq!(p.len(), 23);
        assert_eq!(&p[..10], &[0x45, 0, 0, 23, 0x12, 0x34, 0, 0, 64, PROTO_ICMP]);
        assert_eq!(&p[12..20], &[192, 168, 0, 199, 192, 168, 0, 1]);
        assert_eq!(checksum(&p[..20]), 0);
        let ip = parse_ipv4(&p).unwrap();
        assert_eq!((ip.src, ip.dst, ip.protocol, ip.payload), (ME, GW, PROTO_ICMP, &b"abc"[..]));
    }

    #[test]
    fn ipv4_skips_options() {
        // IHL 6: one 4-byte option word (four NOPs, RFC 791).
        let mut p = vec![0x46, 0, 0, 26, 0, 1, 0, 0, 64, PROTO_UDP, 0, 0];
        p.extend_from_slice(&GW);
        p.extend_from_slice(&ME);
        p.extend_from_slice(&[1, 1, 1, 1]);
        p.extend_from_slice(&[9, 8]);
        let sum = checksum(&p[..24]);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(parse_ipv4(&p).unwrap().payload, &[9, 8]);
    }

    // Independent RFC 768 checksum: pseudo-header (src, dst, 0, 17, length)
    // then the UDP header with checksum zero and the data, summed as u16
    // words with end-around carry.
    fn reference_udp_checksum(src: [u8; 4], dst: [u8; 4], datagram: &[u8]) -> u16 {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&src);
        bytes.extend_from_slice(&dst);
        bytes.extend_from_slice(&[0, 17]);
        bytes.extend_from_slice(&(datagram.len() as u16).to_be_bytes());
        bytes.extend_from_slice(&datagram[..6]);
        bytes.extend_from_slice(&[0, 0]);
        bytes.extend_from_slice(&datagram[8..]);
        if bytes.len() % 2 == 1 {
            bytes.push(0);
        }
        let mut s: u64 = 0;
        for w in bytes.chunks(2) {
            s += u64::from(w[0]) * 256 + u64::from(w[1]);
        }
        while s > 0xffff {
            s = (s & 0xffff) + (s >> 16);
        }
        let c = !(s as u16);
        if c == 0 { 0xffff } else { c }
    }

    #[test]
    fn udp_checksum_and_round_trip() {
        let payload = b"hello, gateway"; // even
        let d = udp(ME, GW, 5000, 53, payload);
        assert_eq!(&d[..6], &[0x13, 0x88, 0, 53, 0, 22]);
        assert_eq!(be16(&d, 6), reference_udp_checksum(ME, GW, &d));
        let odd = udp(ME, GW, 5000, 53, b"odd");
        assert_eq!(be16(&odd, 6), reference_udp_checksum(ME, GW, &odd));

        let p = ipv4(ME, GW, PROTO_UDP, 1, &d);
        let ip = parse_ipv4(&p).unwrap();
        let u = parse_udp(&ip).unwrap();
        assert_eq!((u.src_port, u.dst_port, u.payload), (5000, 53, &payload[..]));

        let mut bad = p.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x40;
        let ip = parse_ipv4(&bad).unwrap();
        assert_eq!(parse_udp(&ip), Err(Error::Malformed));

        // The checksum also covers the pseudo-header: other addresses fail.
        let moved = Ipv4 { dst: [10, 0, 0, 1], ..parse_ipv4(&p).unwrap() };
        assert_eq!(parse_udp(&moved), Err(Error::Malformed));
    }

    #[test]
    fn udp_zero_checksum_is_not_checked() {
        let mut d = udp(ME, GW, 68, 67, b"xyz");
        d[6..8].copy_from_slice(&[0, 0]);
        d[8] ^= 0xff;
        let ip = Ipv4 { src: ME, dst: GW, protocol: PROTO_UDP, ttl: 64, payload: &d };
        assert_eq!(parse_udp(&ip).unwrap().payload, &[b'x' ^ 0xff, b'y', b'z']);
    }

    #[test]
    fn udp_length_bounds_payload() {
        let mut d = udp(ME, GW, 68, 67, b"abcd");
        d.extend_from_slice(&[0xee, 0xee]);
        let ip = Ipv4 { src: ME, dst: GW, protocol: PROTO_UDP, ttl: 64, payload: &d };
        assert_eq!(parse_udp(&ip).unwrap().payload, b"abcd");
        let short = Ipv4 { payload: &d[..10], ..ip };
        assert_eq!(parse_udp(&short), Err(Error::Length));
        let icmp = Ipv4 { protocol: PROTO_ICMP, ..ip };
        assert_eq!(parse_udp(&icmp), Err(Error::Unsupported));
    }

    // RFC 792 echo message: type, code, checksum, identifier, sequence, data.
    #[test]
    fn icmp_echo_round_trip() {
        let req = icmp_echo_request(0x0102, 7, b"ping!");
        assert_eq!(&req[..2], &[8, 0]);
        assert_eq!(&req[4..8], &[0x01, 0x02, 0, 7]);
        assert_eq!(&req[8..], b"ping!");
        assert_eq!(checksum(&req), 0);
        let e = parse_icmp_echo(&req).unwrap();
        assert_eq!((e.kind, e.ident, e.seq, e.data), (ICMP_ECHO_REQUEST, 0x0102, 7, &b"ping!"[..]));

        // The gateway's reply: type 0, so the checksum rises by 0x0800.
        let mut reply = req.clone();
        reply[0] = ICMP_ECHO_REPLY;
        let sum = be16(&req, 2) as u32 + 0x0800;
        let sum = ((sum & 0xffff) + (sum >> 16)) as u16;
        reply[2..4].copy_from_slice(&sum.to_be_bytes());
        let e = parse_icmp_echo(&reply).unwrap();
        assert_eq!((e.kind, e.ident, e.seq, e.data), (ICMP_ECHO_REPLY, 0x0102, 7, &b"ping!"[..]));

        let mut bad = reply.clone();
        bad[9] ^= 1;
        assert_eq!(parse_icmp_echo(&bad), Err(Error::Malformed));
        let mut unreachable = reply.clone();
        unreachable[0] = 3;
        assert_eq!(parse_icmp_echo(&unreachable), Err(Error::Unsupported));
        assert_eq!(parse_icmp_echo(&reply[..7]), Err(Error::Length));
    }

    // RFC 826 packet layout for Ethernet (hrd 1) and IP (pro 0x0800).
    #[test]
    fn arp_layouts() {
        let req = arp_request(MAC, ME, GW);
        let mut want = vec![0, 1, 0x08, 0x00, 6, 4, 0, 1];
        want.extend_from_slice(&MAC);
        want.extend_from_slice(&ME);
        want.extend_from_slice(&[0; 6]);
        want.extend_from_slice(&GW);
        assert_eq!(req, want);
        assert_eq!(req.len(), 28);

        let rep = arp_reply(MAC, ME, GW_MAC, GW);
        let mut want = vec![0, 1, 0x08, 0x00, 6, 4, 0, 2];
        want.extend_from_slice(&MAC);
        want.extend_from_slice(&ME);
        want.extend_from_slice(&GW_MAC);
        want.extend_from_slice(&GW);
        assert_eq!(rep, want);
    }

    #[test]
    fn arp_parse() {
        let mut padded = arp_reply(GW_MAC, GW, MAC, ME);
        padded.extend_from_slice(&[0; 18]); // Ethernet minimum-frame padding
        let a = parse_arp(&padded).unwrap();
        assert_eq!(a, Arp { op: ARP_REPLY, sender_mac: GW_MAC, sender_ip: GW, target_mac: MAC, target_ip: ME });
        let r = parse_arp(&arp_request(GW_MAC, GW, ME)).unwrap();
        assert_eq!((r.op, r.target_mac, r.target_ip), (ARP_REQUEST, [0; 6], ME));

        assert_eq!(parse_arp(&padded[..27]), Err(Error::Length));
        let mut ipv6 = padded.clone();
        ipv6[2..4].copy_from_slice(&0x86ddu16.to_be_bytes());
        assert_eq!(parse_arp(&ipv6), Err(Error::Unsupported));
        let mut rarp = padded.clone();
        rarp[7] = 3;
        assert_eq!(parse_arp(&rarp), Err(Error::Unsupported));
    }

    const XID: u32 = 0x3903f326;

    // RFC 2131 section 2 (Figure 1) field offsets; section 3 cookie;
    // RFC 2132 options 53, 61, 55, 50, 54; RFC 1542 section 2.1 300-byte minimum.
    fn check_client_fixed_fields(m: &[u8]) {
        assert_eq!(m.len(), 300);
        assert_eq!(&m[0..4], &[1, 1, 6, 0]); // op, htype, hlen, hops
        assert_eq!(&m[4..8], &[0x39, 0x03, 0xf3, 0x26]); // xid
        assert_eq!(&m[8..10], &[0, 0]); // secs
        assert_eq!(&m[10..12], &[0x80, 0x00]); // flags: broadcast
        assert!(m[12..28].iter().all(|&b| b == 0)); // ciaddr yiaddr siaddr giaddr
        assert_eq!(&m[28..34], &MAC);
        assert!(m[34..236].iter().all(|&b| b == 0)); // chaddr padding, sname, file
        assert_eq!(&m[236..240], &[99, 130, 83, 99]);
    }

    #[test]
    fn dhcp_discover_layout() {
        let m = dhcp_discover(XID, MAC);
        check_client_fixed_fields(&m);
        let options: &[u8] = &[
            53, 1, 1, //
            61, 7, 1, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, //
            55, 6, 1, 3, 6, 15, 51, 54, //
            255,
        ];
        assert_eq!(&m[240..240 + options.len()], options);
        assert!(m[240 + options.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn dhcp_request_layout() {
        let server = [192, 168, 0, 1];
        let m = dhcp_request(XID, MAC, ME, server);
        check_client_fixed_fields(&m);
        let options: &[u8] = &[
            53, 1, 3, //
            61, 7, 1, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, //
            50, 4, 192, 168, 0, 199, //
            54, 4, 192, 168, 0, 1, //
            55, 6, 1, 3, 6, 15, 51, 54, //
            255,
        ];
        assert_eq!(&m[240..240 + options.len()], options);
        assert!(m[240 + options.len()..].iter().all(|&b| b == 0));
    }

    /// A server reply as RFC 2131 Table 3 describes: op 2, yiaddr, siaddr,
    /// chaddr from the request, cookie, then the given options.
    fn server_reply(message_type: u8, options: &[u8]) -> Vec<u8> {
        let mut m = vec![0u8; 240];
        m[0] = 2;
        m[1] = 1;
        m[2] = 6;
        m[4..8].copy_from_slice(&XID.to_be_bytes());
        m[16..20].copy_from_slice(&ME);
        m[20..24].copy_from_slice(&GW);
        m[28..34].copy_from_slice(&MAC);
        m[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
        m.extend_from_slice(&[53, 1, message_type]);
        m.extend_from_slice(options);
        m
    }

    const FULL_OPTIONS: &[u8] = &[
        0, 0, // pad
        1, 4, 255, 255, 255, 0, // subnet mask
        3, 8, 192, 168, 0, 1, 192, 168, 0, 2, // two routers: first wins
        0, // pad
        6, 8, 1, 1, 1, 1, 8, 8, 8, 8, // two DNS servers
        51, 4, 0, 1, 0x51, 0x80, // lease 86400 s
        54, 4, 192, 168, 0, 1, // server identifier
        255, 0, 0, 0,
    ];

    #[test]
    fn dhcp_parse_offer_and_ack() {
        for kind in [DHCP_OFFER, DHCP_ACK] {
            let r = parse_dhcp(&server_reply(kind, FULL_OPTIONS)).unwrap();
            assert_eq!(
                r,
                DhcpReply {
                    op: 2,
                    xid: XID,
                    yiaddr: ME,
                    siaddr: GW,
                    chaddr: MAC,
                    message_type: kind,
                    server_id: Some(GW),
                    router: Some(GW),
                    subnet_mask: Some([255, 255, 255, 0]),
                    lease_seconds: Some(86400),
                    dns: vec![[1, 1, 1, 1], [8, 8, 8, 8]],
                }
            );
        }
        // Options are ignored after the end option.
        let r = parse_dhcp(&server_reply(DHCP_NAK, &[255, 3, 4, 1, 2, 3, 4])).unwrap();
        assert_eq!((r.message_type, r.router, r.dns.len()), (DHCP_NAK, None, 0));
    }

    #[test]
    fn dhcp_parse_rejects() {
        let good = server_reply(DHCP_ACK, FULL_OPTIONS);
        let mut no_cookie = good.clone();
        no_cookie[236..240].copy_from_slice(&[0; 4]);
        assert_eq!(parse_dhcp(&no_cookie), Err(Error::Malformed));
        let mut request = good.clone();
        request[0] = 1;
        assert_eq!(parse_dhcp(&request), Err(Error::Unsupported));
        // A truncated last option ends the walk; what came before stands.
        let truncated = server_reply(DHCP_OFFER, &[3, 8, 192, 168, 0, 1]);
        assert_eq!(parse_dhcp(&truncated).map(|r| (r.message_type, r.router)), Ok((DHCP_OFFER, None)));
        assert_eq!(parse_dhcp(&server_reply(DHCP_OFFER, &[3])).map(|r| r.message_type), Ok(DHCP_OFFER));
        // No message type.
        let mut untyped = good.clone();
        untyped.drain(240..243);
        assert_eq!(parse_dhcp(&untyped), Err(Error::Missing));
        // Options with unexpected lengths are skipped, not fatal.
        let r = parse_dhcp(&server_reply(DHCP_ACK, &[1, 3, 255, 255, 255, 3, 4, 10, 0, 0, 1])).unwrap();
        assert_eq!((r.subnet_mask, r.router), (None, Some([10, 0, 0, 1])));
        assert_eq!(parse_dhcp(&server_reply(DHCP_ACK, &[6, 6, 1, 1, 1, 1, 8, 8])).unwrap().dns, Vec::<[u8; 4]>::new());
        assert_eq!(parse_dhcp(&good[..239]), Err(Error::Length));
    }
    /// RFC 2132 9.3: option overload moves options into file and sname.
    #[test]
    fn dhcp_option_overload_and_any_order() {
        let mut b = server_reply(DHCP_OFFER, &[52, 1, 3]);
        b[108..115].copy_from_slice(&[54, 4, 192, 168, 0, 1, 255]);
        b[44..51].copy_from_slice(&[3, 4, 192, 168, 0, 254, 255]);
        let r = parse_dhcp(&b).unwrap();
        assert_eq!((r.message_type, r.server_id, r.router), (DHCP_OFFER, Some([192, 168, 0, 1]), Some([192, 168, 0, 254])));
        // Server ID before message type, pads between, no end option.
        let mut c = server_reply(DHCP_ACK, &[]);
        c.truncate(240);
        c.extend_from_slice(&[0, 0, 54, 4, 10, 0, 0, 1, 0, 53, 1, DHCP_ACK, 51, 4, 0, 0, 0x0e, 0x10]);
        let r = parse_dhcp(&c).unwrap();
        assert_eq!((r.message_type, r.server_id, r.lease_seconds), (DHCP_ACK, Some([10, 0, 0, 1]), Some(3600)));
    }
    #[test]
    fn udp_unchecked_reports_the_checksum() {
        let (src, dst) = ([192, 168, 0, 1], [255, 255, 255, 255]);
        let u = udp(src, dst, 67, 68, &[1, 2, 3]);
        let ip = ipv4(src, dst, PROTO_UDP, 1, &u);
        let p = parse_ipv4(&ip).unwrap();
        assert_eq!(parse_udp_unchecked(&p).map(|(u, ok)| (u.dst_port, u.payload.len(), ok)), Ok((68, 3, true)));
        let mut bad = ip.clone();
        bad[30] ^= 1;
        let p = parse_ipv4(&bad).unwrap();
        assert_eq!(parse_udp_unchecked(&p).map(|(_, ok)| ok), Ok(false));
    }

    #[test]
    fn dotted_quad() {
        assert_eq!(ip_text([192, 168, 0, 199]), "192.168.0.199");
        assert_eq!(ip_text([0, 0, 0, 0]), "0.0.0.0");
        assert_eq!(ip_text([255, 255, 255, 255]), "255.255.255.255");
    }
}
