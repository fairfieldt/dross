//! Optional static-address ARP/ICMP diagnostic responder. A supervisor supplies
//! the IPv4 address; the driver invents neither a network address nor a MAC.
pub fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut out = [0; 4];
    let mut p = text.split('.');
    for n in &mut out {
        *n = p.next()?.parse().ok()?
    }
    if p.next().is_some() {
        return None;
    }
    Some(out)
}
pub fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    for pair in bytes.chunks(2) {
        sum += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16)
    }
    !(sum as u16)
}
pub fn arp_request(mac: [u8; 6], ip: [u8; 4], target: [u8; 4]) -> [u8; 42] {
    let mut b = [0; 42];
    b[..6].fill(255);
    b[6..12].copy_from_slice(&mac);
    b[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    b[22..28].copy_from_slice(&mac);
    b[28..32].copy_from_slice(&ip);
    b[38..42].copy_from_slice(&target);
    b
}
/// Reply in-place, rejecting fragments, invalid checksums and nonlocal packets.
/// Returns wire length, excluding FCS. Ethernet padding is not part of IP length.
pub fn reply(b: &mut [u8], mac: [u8; 6], ip: [u8; 4]) -> Option<usize> {
    if b.len() < 14 {
        return None;
    }
    let dest: [u8; 6] = b[..6].try_into().ok()?;
    if dest != mac && dest != [255; 6] {
        return None;
    }
    let peer: [u8; 6] = b[6..12].try_into().ok()?;
    if peer[0] & 1 != 0 || peer == [0; 6] {
        return None;
    }
    match &b[12..14] {
        [8, 6] => {
            if b.len() < 42
                || b[14..22] != [0, 1, 8, 0, 6, 4, 0, 1]
                || b[38..42] != ip
                || b[22..28] != peer
            {
                return None;
            }
            let peer_ip: [u8; 4] = b[28..32].try_into().ok()?;
            b[..6].copy_from_slice(&peer);
            b[6..12].copy_from_slice(&mac);
            b[20..22].copy_from_slice(&[0, 2]);
            b[22..28].copy_from_slice(&mac);
            b[28..32].copy_from_slice(&ip);
            b[32..38].copy_from_slice(&peer);
            b[38..42].copy_from_slice(&peer_ip);
            Some(42)
        }
        [8, 0] => {
            if b.len() < 42
                || b[14] != 0x45
                || b[23] != 1
                || b[30..34] != ip
                || checksum(&b[14..34]) != 0
            {
                return None;
            }
            let n = u16::from_be_bytes([b[16], b[17]]) as usize;
            if n < 28
                || n + 14 > b.len()
                || u16::from_be_bytes([b[20], b[21]]) & 0x3fff != 0
                || b[34] != 8
                || b[35] != 0
                || checksum(&b[34..14 + n]) != 0
            {
                return None;
            }
            let peer_ip: [u8; 4] = b[26..30].try_into().ok()?;
            b[..6].copy_from_slice(&peer);
            b[6..12].copy_from_slice(&mac);
            b[26..30].copy_from_slice(&ip);
            b[30..34].copy_from_slice(&peer_ip);
            b[22] = 64;
            b[24..26].fill(0);
            let c = checksum(&b[14..34]);
            b[24..26].copy_from_slice(&c.to_be_bytes());
            b[34] = 0;
            b[36..38].fill(0);
            let c = checksum(&b[34..14 + n]);
            b[36..38].copy_from_slice(&c.to_be_bytes());
            Some(n + 14)
        }
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arp_reply_and_bounds() {
        let local = [2, 1, 2, 3, 4, 5];
        let peer = [2, 5, 4, 3, 2, 1];
        let ip = [192, 0, 2, 2];
        let p = [192, 0, 2, 1];
        let request = arp_request(peer, p, ip);
        for n in 0..42 {
            assert_eq!(reply(&mut request[..n].to_vec(), local, ip), None)
        }
        let mut b = request;
        assert_eq!(reply(&mut b, local, ip), Some(42));
        assert_eq!(&b[..6], &peer);
        assert_eq!(&b[20..22], &[0, 2]);
        assert_eq!(&b[22..32], &[2, 1, 2, 3, 4, 5, 192, 0, 2, 2]);
    }
    #[test]
    fn echo_recomputes_checksums() {
        let mac = [2, 1, 2, 3, 4, 5];
        let ip = [192, 0, 2, 2];
        let mut b = [0u8; 46];
        b[..6].copy_from_slice(&mac);
        b[6..12].copy_from_slice(&[2, 2, 2, 2, 2, 2]);
        b[12..14].copy_from_slice(&[8, 0]);
        b[14] = 0x45;
        b[16..18].copy_from_slice(&32u16.to_be_bytes());
        b[22] = 20;
        b[23] = 1;
        b[26..30].copy_from_slice(&[192, 0, 2, 1]);
        b[30..34].copy_from_slice(&ip);
        b[34] = 8;
        b[38..46].copy_from_slice(&[0, 1, 0, 2, 1, 2, 3, 4]);
        let c = checksum(&b[14..34]);
        b[24..26].copy_from_slice(&c.to_be_bytes());
        let c = checksum(&b[34..]);
        b[36..38].copy_from_slice(&c.to_be_bytes());
        let mut corrupt = b;
        corrupt[45] ^= 1;
        assert_eq!(reply(&mut corrupt, mac, ip), None);
        assert_eq!(reply(&mut b, mac, ip), Some(46));
        assert_eq!(checksum(&b[14..34]), 0);
        assert_eq!(checksum(&b[34..]), 0);
        assert_eq!(b[34], 0);
    }
}
