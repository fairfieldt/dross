//! The cryptographic functions LE pairing uses (Vol 3 Part H §2.2): AES-128 as the security
//! function `e`, AES-CMAC (RFC 4493), and the legacy pairing functions `c1` and `s1`.
//!
//! Values are in the specification's notation: most significant byte first. SMP sends them least
//! significant byte first; [`reversed`] converts.
//!
//! This AES is a plain table implementation, not constant time. Its keys here are pairing
//! temporary keys and link keys used a handful of times per pairing, on the local machine.

const fn gmul2(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1B } else { 0 }
}

/// The AES S-box, computed: multiplicative inverse in GF(2^8), then the affine transform.
const SBOX: [u8; 256] = {
    let mut sbox = [0u8; 256];
    // 3 generates the multiplicative group: walk p = 3^i and q = 3^-i together.
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p = p ^ gmul2(p);
        // q /= 3
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        sbox[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    sbox[0] = 0x63;
    sbox
};

/// AES-128 encryption of one block (FIPS 197): the security function `e(key, plaintext)`.
pub fn e(key: &[u8; 16], plaintext: &[u8; 16]) -> [u8; 16] {
    let mut round = *key;
    let mut state = *plaintext;
    let mut rcon = 1u8;
    for n in 0..=10 {
        if n != 0 {
            for b in state.iter_mut() {
                *b = SBOX[*b as usize];
            }
            // ShiftRows: row r of the column-major state moves left by r.
            let s = state;
            for c in 0..4 {
                for r in 0..4 {
                    state[4 * c + r] = s[4 * ((c + r) % 4) + r];
                }
            }
            if n != 10 {
                for column in state.chunks_exact_mut(4) {
                    let all = column[0] ^ column[1] ^ column[2] ^ column[3];
                    let first = column[0];
                    for r in 0..4 {
                        let next = if r == 3 { first } else { column[r + 1] };
                        column[r] ^= all ^ gmul2(column[r] ^ next);
                    }
                }
            }
            // The next round key.
            let t = [SBOX[round[13] as usize] ^ rcon, SBOX[round[14] as usize], SBOX[round[15] as usize], SBOX[round[12] as usize]];
            rcon = gmul2(rcon);
            for i in 0..16 {
                round[i] ^= if i < 4 { t[i] } else { round[i - 4] };
            }
        }
        for (b, k) in state.iter_mut().zip(round) {
            *b ^= k;
        }
    }
    state
}

pub fn reversed<const N: usize>(mut bytes: [u8; N]) -> [u8; N] {
    bytes.reverse();
    bytes
}

fn xor(a: &[u8; 16], b: &[u8; 16]) -> [u8; 16] {
    core::array::from_fn(|i| a[i] ^ b[i])
}

/// Doubling in GF(2^128) for the CMAC subkeys.
fn double(block: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = block[i] << 1 | if i < 15 { block[i + 1] >> 7 } else { 0 };
    }
    if block[0] & 0x80 != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// AES-CMAC (RFC 4493) of `message` under `key`.
pub fn cmac(key: &[u8; 16], message: &[u8]) -> [u8; 16] {
    let k1 = double(&e(key, &[0; 16]));
    let k2 = double(&k1);
    let blocks = message.len().div_ceil(16).max(1);
    let mut x = [0u8; 16];
    for n in 0..blocks {
        let chunk = &message[(16 * n).min(message.len())..(16 * n + 16).min(message.len())];
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        if n == blocks - 1 {
            if chunk.len() == 16 {
                block = xor(&block, &k1);
            } else {
                block[chunk.len()] = 0x80;
                block = xor(&block, &k2);
            }
        }
        x = e(key, &xor(&x, &block));
    }
    x
}

/// The legacy confirm value (Vol 3 Part H §2.2.3). `preq` and `pres` are the Pairing Request and
/// Response commands with their code as the last (least significant) byte; `ia`/`ra` the
/// initiating and responding device addresses and `iat`/`rat` their types (0 public, 1 random).
#[allow(clippy::too_many_arguments)]
pub fn c1(k: &[u8; 16], r: &[u8; 16], pres: &[u8; 7], preq: &[u8; 7], iat: u8, ia: &[u8; 6], rat: u8, ra: &[u8; 6]) -> [u8; 16] {
    // p1 = pres || preq || rat || iat, p2 = padding || ia || ra.
    let mut p1 = [0u8; 16];
    p1[..7].copy_from_slice(pres);
    p1[7..14].copy_from_slice(preq);
    p1[14] = rat;
    p1[15] = iat;
    let mut p2 = [0u8; 16];
    p2[4..10].copy_from_slice(ia);
    p2[10..].copy_from_slice(ra);
    e(k, &xor(&e(k, &xor(r, &p1)), &p2))
}

/// The legacy short term key (§2.2.4): the least significant halves of both random values.
pub fn s1(k: &[u8; 16], r1: &[u8; 16], r2: &[u8; 16]) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[..8].copy_from_slice(&r1[8..]);
    r[8..].copy_from_slice(&r2[8..]);
    e(k, &r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(text: &str) -> [u8; N] {
        let digits: alloc::vec::Vec<u8> = text.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
        assert_eq!(digits.len(), 2 * N);
        core::array::from_fn(|i| u8::from_str_radix(core::str::from_utf8(&digits[2 * i..2 * i + 2]).unwrap(), 16).unwrap())
    }

    #[test]
    fn sbox_matches_fips_197() {
        assert_eq!(SBOX[..8], [0x63, 0x7C, 0x77, 0x7B, 0xF2, 0x6B, 0x6F, 0xC5]);
        assert_eq!((SBOX[0x53], SBOX[0xFF]), (0xED, 0x16));
        let mut seen = [false; 256];
        for b in SBOX {
            assert!(!core::mem::replace(&mut seen[b as usize], true));
        }
    }

    #[test]
    fn aes_128_known_answers() {
        // FIPS 197 Appendix C.1 and Appendix B.
        assert_eq!(
            e(&hex("000102030405060708090a0b0c0d0e0f"), &hex("00112233445566778899aabbccddeeff")),
            hex("69c4e0d86a7b0430d8cdb78070b4c55a")
        );
        assert_eq!(
            e(&hex("2b7e151628aed2a6abf7158809cf4f3c"), &hex("3243f6a8885a308d313198a2e0370734")),
            hex("3925841d02dc09fbdc118597196a0b32")
        );
    }

    #[test]
    fn cmac_rfc_4493_examples() {
        let key = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let message: [u8; 64] = hex(
            "6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710",
        );
        assert_eq!(cmac(&key, &[]), hex("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(cmac(&key, &message[..16]), hex("070a16b46b4d4144f79bdd9dd04a287c"));
        assert_eq!(cmac(&key, &message[..40]), hex("dfa66747de9ae63030ca32611497c827"));
        assert_eq!(cmac(&key, &message), hex("51f0bebf7e3b9d92fc49741779363cfe"));
    }

    #[test]
    fn legacy_pairing_sample_data() {
        // Vol 3 Part H §2.2.3 and §2.2.4.
        let confirm = c1(
            &[0; 16],
            &hex("5783D52156AD6F0E6388274EC6702EE0"),
            &hex("05000800000302"),
            &hex("07071000000101"),
            1,
            &hex("A1A2A3A4A5A6"),
            0,
            &hex("B1B2B3B4B5B6"),
        );
        assert_eq!(confirm, hex("1e1e3fef878988ead2a74dc5bef13b86"));
        let stk = s1(&[0; 16], &hex("000F0E0D0C0B0A091122334455667788"), &hex("010203040506070899AABBCCDDEEFF00"));
        assert_eq!(stk, hex("9a1fe1f0e8b0f49b5b4216ae796da062"));
        assert_eq!(reversed([1u8, 2, 3]), [3, 2, 1]);
    }
}
