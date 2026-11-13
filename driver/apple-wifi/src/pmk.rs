// SPDX-License-Identifier: GPL-2.0-or-later
//! WPA2-Personal PMK: PBKDF2-HMAC-SHA1(passphrase, SSID, 4096, 32), IEEE 802.11 J.4.

fn sha1(chunks: &[&[u8]]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let total: usize = chunks.iter().map(|c| c.len()).sum();
    let mut block = [0u8; 64];
    let mut fill = 0;
    let mut process = |block: &[u8; 64], h: &mut [u32; 5]| {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = *h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    };
    let mut feed = |bytes: &[u8], block: &mut [u8; 64], fill: &mut usize, h: &mut [u32; 5]| {
        for &byte in bytes {
            block[*fill] = byte;
            *fill += 1;
            if *fill == 64 {
                process(block, h);
                *fill = 0;
            }
        }
    };
    for c in chunks {
        feed(c, &mut block, &mut fill, &mut h);
    }
    let bits = (total as u64) * 8;
    feed(&[0x80], &mut block, &mut fill, &mut h);
    while fill != 56 {
        feed(&[0], &mut block, &mut fill, &mut h);
    }
    feed(&bits.to_be_bytes(), &mut block, &mut fill, &mut h);
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn hmac_sha1(key: &[u8], message: &[&[u8]]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&sha1(&[key]));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = [0u8; 64];
    let mut outer = [0u8; 64];
    for i in 0..64 {
        inner[i] = k[i] ^ 0x36;
        outer[i] = k[i] ^ 0x5c;
    }
    let mut parts: [&[u8]; 8] = [&[]; 8];
    parts[0] = &inner;
    parts[1..1 + message.len()].copy_from_slice(message);
    let i = sha1(&parts[..1 + message.len()]);
    sha1(&[&outer, &i])
}

/// The 32-byte PMK for a WPA2-Personal passphrase (8..63 ASCII) and SSID.
pub fn wpa2_pmk(passphrase: &[u8], ssid: &[u8]) -> [u8; 32] {
    let mut pmk = [0u8; 32];
    for block in 1u32..=2 {
        let mut u = hmac_sha1(passphrase, &[ssid, &block.to_be_bytes()]);
        let mut t = u;
        for _ in 1..4096 {
            u = hmac_sha1(passphrase, &[&u]);
            for (x, y) in t.iter_mut().zip(u) {
                *x ^= y;
            }
        }
        let at = (block as usize - 1) * 20;
        let n = (32 - at).min(20);
        pmk[at..at + n].copy_from_slice(&t[..n]);
    }
    pmk
}

/// PMKID = HMAC-SHA1-128(PMK, "PMK Name" || AA || SPA) (IEEE 802.11 12.7.1.3).
pub fn pmkid(pmk: &[u8; 32], aa: &[u8; 6], spa: &[u8; 6]) -> [u8; 16] {
    let mac = hmac_sha1(pmk, &[b"PMK Name", aa, spa]);
    mac[..16].try_into().unwrap()
}

/// The PMKID KDE (00-0F-AC:4) in an EAPOL-Key message 1, if present.
/// `frame` is an Ethernet II frame with ethertype 0x888e.
pub fn eapol_m1_pmkid(frame: &[u8]) -> Option<[u8; 16]> {
    if frame.get(12..14)? != [0x88, 0x8e] {
        return None;
    }
    let eapol = &frame[14..];
    // 802.1X header (4), then key descriptor: type 1, info 2, len 2,
    // replay 8, nonce 32, iv 16, rsc 8, id 8, mic 16, data len 2.
    if *eapol.get(1)? != 3 || *eapol.get(4)? != 2 {
        return None;
    }
    let key = &eapol[4..];
    let info = u16::from_be_bytes(key.get(1..3)?.try_into().ok()?);
    if info & 0x0100 != 0 || info & 0x0080 == 0 {
        return None; // MIC set, or not an ACK: not message 1
    }
    let len = u16::from_be_bytes(key.get(93..95)?.try_into().ok()?) as usize;
    let data = key.get(95..95 + len)?;
    let mut at = 0;
    while at + 2 <= data.len() {
        let (id, l) = (data[at], data[at + 1] as usize);
        let body = data.get(at + 2..at + 2 + l)?;
        if id == 0xdd && l >= 20 && body[..4] == [0x00, 0x0f, 0xac, 4] {
            return body[4..20].try_into().ok();
        }
        at += 2 + l;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sha1_and_ieee_802_11_pmk_vectors() {
        assert_eq!(sha1(&[b"abc"])[..4], [0xa9, 0x99, 0x3e, 0x36]);
        // IEEE 802.11-2016 J.4.2 test vectors.
        let pmk = wpa2_pmk(b"password", b"IEEE");
        assert_eq!(pmk[..8], [0xf4, 0x2c, 0x6f, 0xc5, 0x2d, 0xf0, 0xeb, 0xef]);
        assert_eq!(pmk[24..], [0x3a, 0xed, 0x76, 0x2e, 0x97, 0x10, 0xa1, 0x2e]);
        // HMAC-SHA1 RFC 2202 case 2.
        assert_eq!(hmac_sha1(b"Jefe", &[b"what do ya want ", b"for nothing?"])[..4], [0xef, 0xfc, 0xdf, 0x6a]);
        let pmk = wpa2_pmk(b"ThisIsAPassword", b"ThisIsASSID");
        assert_eq!(pmk[..8], [0x0d, 0xc0, 0xd6, 0xeb, 0x90, 0x55, 0x5e, 0xd6]);
    }
}
