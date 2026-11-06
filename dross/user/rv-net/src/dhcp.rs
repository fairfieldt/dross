//! Bounded DHCPv4 wire codec (RFC 2131/2132), used by the native acceptance
//! supervisor before handing its leased address to Netstack3. No kernel policy.
extern crate alloc;
use crate::diagnostic::checksum;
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
    pub lease_seconds: Option<u32>,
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
fn udp_checksum(src: &[u8], dest: &[u8], udp: &[u8]) -> u16 {
    let mut n = sum(src) + sum(dest) + 17 + udp.len() as u32 + sum(udp);
    while n >> 16 != 0 {
        n = (n & 0xffff) + (n >> 16)
    }
    !(n as u16)
}
fn option(bytes: &mut Vec<u8>, tag: u8, value: &[u8]) {
    bytes.push(tag);
    bytes.push(value.len() as u8);
    bytes.extend_from_slice(value);
}
pub fn request(
    mac: [u8; 6],
    xid: u32,
    message: Message,
    selected: Option<Reply>,
    seconds: u16,
) -> Result<Vec<u8>, Error> {
    if !crate::valid_mac(mac)
        || !matches!(
            message,
            Message::Discover | Message::Request | Message::Decline
        )
    {
        return Err(Error::Address);
    }
    let mut b = alloc::vec![0;42+240];
    b[..6].fill(255);
    b[6..12].copy_from_slice(&mac);
    b[12..14].copy_from_slice(&[8, 0]);
    b[14] = 0x45;
    b[18..20].copy_from_slice(&(xid as u16).to_be_bytes());
    b[22] = 64;
    b[23] = 17;
    b[30..34].fill(255);
    b[34..38].copy_from_slice(&[0, 68, 0, 67]);
    let p = &mut b[42..];
    p[0..4].copy_from_slice(&[1, 1, 6, 0]);
    p[4..8].copy_from_slice(&xid.to_be_bytes());
    p[8..10].copy_from_slice(
        &if message == Message::Decline {
            0
        } else {
            seconds
        }
        .to_be_bytes(),
    );
    p[10..12].copy_from_slice(
        &if message == Message::Decline {
            0u16
        } else {
            0x8000u16
        }
        .to_be_bytes(),
    );
    p[28..34].copy_from_slice(&mac);
    p[236..240].copy_from_slice(&[99, 130, 83, 99]);
    option(&mut b, 53, &[message as u8]);
    let mut client = [1; 7];
    client[1..].copy_from_slice(&mac);
    option(&mut b, 61, &client);
    if matches!(message, Message::Request | Message::Decline) {
        let selected = selected.ok_or(Error::Address)?;
        if !ip_valid(selected.address) || !ip_valid(selected.server) {
            return Err(Error::Address);
        }
        option(&mut b, 50, &selected.address);
        option(&mut b, 54, &selected.server);
    }
    if message != Message::Decline {
        option(&mut b, 55, &[1, 3, 6, 51]);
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
    Ok(b)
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
    let mut message = None;
    let mut server = None;
    let mut mask = None;
    let mut router = None;
    let mut lease = None;
    let mut at = 240;
    let mut ended = false;
    while at < p.len() {
        let tag = p[at];
        at += 1;
        if tag == 0 {
            continue;
        }
        if tag == 255 {
            ended = true;
            break;
        }
        let n = *p.get(at).ok_or(Error::Malformed)? as usize;
        at += 1;
        let value = p.get(at..at + n).ok_or(Error::Malformed)?;
        at += n;
        match tag {
            53 => {
                if message.is_some() || n != 1 {
                    return Err(Error::Malformed);
                }
                message = Some(match value[0] {
                    2 => Message::Offer,
                    5 => Message::Ack,
                    6 => Message::Nak,
                    _ => return Err(Error::Malformed),
                });
            }
            54 => {
                if server.is_some() || n != 4 {
                    return Err(Error::Malformed);
                }
                server = Some(value.try_into().unwrap());
            }
            1 => {
                if mask.is_some() || n != 4 {
                    return Err(Error::Malformed);
                }
                let m = value.try_into().unwrap();
                prefix(m)?;
                mask = Some(m);
            }
            3 => {
                if router.is_some() || n == 0 || n % 4 != 0 {
                    return Err(Error::Malformed);
                }
                let ip = value[..4].try_into().unwrap();
                if !ip_valid(ip) {
                    return Err(Error::Address);
                }
                router = Some(ip);
            }
            51 => {
                if lease.is_some() || n != 4 {
                    return Err(Error::Malformed);
                }
                let secs = u32::from_be_bytes(value.try_into().unwrap());
                if secs == 0 {
                    return Err(Error::Address);
                }
                lease = Some(secs);
            }
            52 => return Err(Error::Malformed), // Overloaded BOOTP fields not supported.
            _ => {}
        }
    }
    let message = message.ok_or(Error::Malformed)?;
    let server = server.ok_or(Error::Malformed)?;
    if !ended || !ip_valid(server) || (message != Message::Nak && !ip_valid(address)) {
        return Err(Error::Address);
    }
    Ok(Some(Reply {
        message,
        address,
        server,
        mask,
        router,
        lease_seconds: lease,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    const MAC: [u8; 6] = [0x70, 0xb3, 0xd5, 0x92, 0xf4, 0xae];
    const XID: u32 = 0x12345678;
    fn reply() -> Vec<u8> {
        let mut b = request(MAC, XID, Message::Discover, None, 0).unwrap();
        b[34..38].copy_from_slice(&[0, 67, 0, 68]);
        b[42] = 2;
        b[58..62].copy_from_slice(&[192, 0, 2, 9]);
        b.truncate(282);
        option(&mut b, 53, &[2]);
        option(&mut b, 54, &[192, 0, 2, 1]);
        option(&mut b, 1, &[255, 255, 255, 0]);
        option(&mut b, 3, &[192, 0, 2, 1]);
        option(&mut b, 51, &3600u32.to_be_bytes());
        b.push(255);
        fix(&mut b);
        b
    }
    fn fix(b: &mut [u8]) {
        let len = b.len();
        b[16..18].copy_from_slice(&((len - 14) as u16).to_be_bytes());
        b[38..40].copy_from_slice(&((len - 34) as u16).to_be_bytes());
        b[24..26].fill(0);
        let c = checksum(&b[14..34]);
        b[24..26].copy_from_slice(&c.to_be_bytes());
        b[40..42].fill(0);
        let c = udp_checksum(&b[26..30], &b[30..34], &b[34..]);
        b[40..42].copy_from_slice(&c.to_be_bytes());
    }
    #[test]
    fn discover_fields_and_udp_checksum() {
        let b = request(MAC, XID, Message::Discover, None, 3).unwrap();
        assert_eq!(b.len(), 342);
        assert_eq!(checksum(&b[14..34]), 0);
        assert_eq!(udp_checksum(&b[26..30], &b[30..34], &b[34..]), 0);
        assert_eq!(&b[46..50], &XID.to_be_bytes());
        assert_eq!(&b[70..76], &MAC);
        assert_eq!(&b[282..285], &[53, 1, 1]);
    }
    #[test]
    fn offer_and_request_preserve_identity() {
        let b = reply();
        let offer = parse(&b, MAC, XID).unwrap().unwrap();
        assert_eq!(offer.address, [192, 0, 2, 9]);
        assert_eq!(offer.mask, Some([255, 255, 255, 0]));
        assert_eq!(offer.lease_seconds, Some(3600));
        assert_eq!(prefix(offer.mask.unwrap()), Ok(24));
        let request = request(MAC, XID, Message::Request, Some(offer), 0).unwrap();
        assert!(request.windows(6).any(|w| w == [50, 4, 192, 0, 2, 9]));
        assert!(request.windows(6).any(|w| w == [54, 4, 192, 0, 2, 1]));
    }
    #[test]
    fn rejects_wrong_client_truncation_corruption_and_noncontiguous_masks() {
        let b = reply();
        for n in 42..b.len() {
            assert!(parse(&b[..n], MAC, XID).is_err())
        }
        assert!(parse(&b, MAC, XID + 1).is_err());
        let mut bad = b.clone();
        bad[70] ^= 1;
        fix(&mut bad);
        assert!(parse(&bad, MAC, XID).is_err());
        let mut bad = b.clone();
        let last = bad.len() - 2;
        bad[last] ^= 1;
        assert!(parse(&bad, MAC, XID).is_err());
        assert_eq!(prefix([255, 0, 255, 0]), Err(Error::Address));
        assert_eq!(prefix([0; 4]), Ok(0));
        assert_eq!(prefix([255; 4]), Ok(32));
    }
    #[test]
    fn rejects_duplicate_message_type_and_short_tlv() {
        let mut b = reply();
        b.pop();
        option(&mut b, 53, &[5]);
        b.push(255);
        fix(&mut b);
        assert!(parse(&b, MAC, XID).is_err());
        let mut b = reply();
        b.pop();
        b.extend_from_slice(&[200, 4, 1]);
        fix(&mut b);
        assert!(parse(&b, MAC, XID).is_err());
    }
    #[test]
    fn ack_nak_unicast_and_fragment_validation() {
        let mut b = reply();
        b[..6].copy_from_slice(&MAC);
        b[284] = 5;
        fix(&mut b);
        assert_eq!(parse(&b, MAC, XID).unwrap().unwrap().message, Message::Ack);
        b[284] = 6;
        b[58..62].fill(0);
        fix(&mut b);
        let nak = parse(&b, MAC, XID).unwrap().unwrap();
        assert_eq!(nak.message, Message::Nak);
        assert_eq!(nak.address, [0; 4]);
        b[20..22].copy_from_slice(&0x2000u16.to_be_bytes());
        fix(&mut b);
        assert!(parse(&b, MAC, XID).is_err());
    }
    #[test]
    fn decline_omits_requested_parameters_and_broadcast_flag() {
        let selected = parse(&reply(), MAC, XID).unwrap().unwrap();
        let b = request(MAC, XID, Message::Decline, Some(selected), 9).unwrap();
        assert_eq!(&b[50..54], &[0; 4]);
        let mut at = 282;
        let mut tags = alloc::vec![];
        while b[at] != 255 {
            tags.push(b[at]);
            at += 2 + b[at + 1] as usize;
        }
        assert_eq!(tags, alloc::vec![53, 61, 50, 54]);
        assert_eq!(udp_checksum(&b[26..30], &b[30..34], &b[34..]), 0);
    }
}
