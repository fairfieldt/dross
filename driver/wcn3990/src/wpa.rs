//! WPA2-PSK key derivation and key wrapping for a CCMP station: SHA-1
//! (FIPS 180-4), HMAC-SHA1 (RFC 2104), PBKDF2-HMAC-SHA1 (RFC 8018), the
//! passphrase-to-PMK mapping (IEEE 802.11-2020 J.4), the 802.11 PRF and
//! pairwise key expansion (12.7.1.2, 12.7.1.3), AES-128 (FIPS 197) and AES
//! key wrap (RFC 3394).
//!
//! The AES implementation uses table lookups, so it is not constant-time
//! against cache-timing observers on the same core.
use crate::{Error, Result};
use alloc::vec::Vec;

/// Overwrites `buf` with zeroes in a way the compiler may not elide.
pub(crate) fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference to a u8.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Equality without an early exit on the first differing byte.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    // Keep the comparison from being turned back into an early-exit memcmp.
    core::hint::black_box(diff) == 0
}

// ---------------------------------------------------------------- SHA-1

#[derive(Clone)]
struct Sha1 {
    state: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn compress(state: &mut [u32; 5], block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = *state;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len < 64 {
                return;
            }
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf_len = 0;
        }
        let (blocks, rest) = data.as_chunks::<64>();
        for block in blocks {
            Self::compress(&mut self.state, block);
        }
        self.buf[..rest.len()].copy_from_slice(rest);
        self.buf_len = rest.len();
    }

    fn finish(mut self) -> [u8; 20] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 20];
        for (o, s) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            o.copy_from_slice(&s.to_be_bytes());
        }
        wipe(&mut self.buf);
        out
    }
}

/// SHA-1 (FIPS 180-4).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(data);
    h.finish()
}

// ---------------------------------------------------------------- HMAC

/// HMAC-SHA1 with the inner and outer hash states keyed once, so repeated
/// MACs under one key (PBKDF2, PRF) cost two compressions each.
#[derive(Clone)]
struct HmacSha1 {
    inner: Sha1,
    outer: Sha1,
}

impl HmacSha1 {
    fn new(key: &[u8]) -> Self {
        let mut k0 = [0u8; 64];
        if key.len() > 64 {
            k0[..20].copy_from_slice(&sha1(key));
        } else {
            k0[..key.len()].copy_from_slice(key);
        }
        let mut pad = [0u8; 64];
        for (p, k) in pad.iter_mut().zip(&k0) {
            *p = k ^ 0x36;
        }
        let mut inner = Sha1::new();
        inner.update(&pad);
        for (p, k) in pad.iter_mut().zip(&k0) {
            *p = k ^ 0x5c;
        }
        let mut outer = Sha1::new();
        outer.update(&pad);
        wipe(&mut pad);
        wipe(&mut k0);
        Self { inner, outer }
    }

    fn mac(&self, parts: &[&[u8]]) -> [u8; 20] {
        let mut inner = self.inner.clone();
        for p in parts {
            inner.update(p);
        }
        let digest = inner.finish();
        let mut outer = self.outer.clone();
        outer.update(&digest);
        outer.finish()
    }
}

/// HMAC-SHA1 (RFC 2104) of the concatenation of `parts`.
pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    HmacSha1::new(key).mac(parts)
}

// ---------------------------------------------------------------- PBKDF2, PRF

/// PBKDF2 with HMAC-SHA1 (RFC 8018 5.2); fills `out`.
pub fn pbkdf2_sha1(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let prf = HmacSha1::new(password);
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let index = (i as u32 + 1).to_be_bytes();
        let mut u = prf.mac(&[salt, &index]);
        let mut t = u;
        for _ in 1..iterations {
            u = prf.mac(&[&u]);
            for (t, u) in t.iter_mut().zip(&u) {
                *t ^= u;
            }
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
        wipe(&mut u);
        wipe(&mut t);
    }
}

/// The PSK for a passphrase: PBKDF2-SHA1(passphrase, SSID, 4096, 256 bits)
/// (IEEE 802.11-2020 J.4.1).
pub fn psk_pmk(passphrase: &[u8], ssid: &[u8]) -> [u8; 32] {
    let mut pmk = [0u8; 32];
    pbkdf2_sha1(passphrase, ssid, 4096, &mut pmk);
    pmk
}

/// The IEEE 802.11 PRF (12.7.1.2): HMAC-SHA1(key, label || 0 || data || i)
/// for i = 0, 1, ... concatenated and truncated to `out.len()`.
pub fn prf_sha1(key: &[u8], label: &[u8], data: &[u8], out: &mut [u8]) {
    let prf = HmacSha1::new(key);
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let mut block = prf.mac(&[label, &[0], data, &[i as u8]]);
        chunk.copy_from_slice(&block[..chunk.len()]);
        wipe(&mut block);
    }
}

/// The pairwise transient key for CCMP: KCK, KEK and TK. Zeroed on drop.
pub struct Ptk {
    pub kck: [u8; 16],
    pub kek: [u8; 16],
    pub tk: [u8; 16],
}

impl Drop for Ptk {
    fn drop(&mut self) {
        wipe(&mut self.kck);
        wipe(&mut self.kek);
        wipe(&mut self.tk);
    }
}

/// PTK = PRF-384(PMK, "Pairwise key expansion", Min(AA,SPA) || Max(AA,SPA) ||
/// Min(ANonce,SNonce) || Max(ANonce,SNonce)) (IEEE 802.11-2020 12.7.1.3).
pub fn ptk(pmk: &[u8; 32], aa: [u8; 6], spa: [u8; 6], anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
    let mut data = [0u8; 76];
    data[..6].copy_from_slice(&aa.min(spa));
    data[6..12].copy_from_slice(&aa.max(spa));
    data[12..44].copy_from_slice(anonce.min(snonce));
    data[44..].copy_from_slice(anonce.max(snonce));
    let mut out = [0u8; 48];
    prf_sha1(pmk, b"Pairwise key expansion", &data, &mut out);
    let mut k = Ptk { kck: [0; 16], kek: [0; 16], tk: [0; 16] };
    k.kck.copy_from_slice(&out[..16]);
    k.kek.copy_from_slice(&out[16..32]);
    k.tk.copy_from_slice(&out[32..]);
    wipe(&mut out);
    wipe(&mut data);
    k
}

// ---------------------------------------------------------------- AES-128

/// Multiplication in GF(2^8) modulo x^8 + x^4 + x^3 + x + 1.
const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

/// The S-box and its inverse (FIPS 197 5.1.1), generated by walking the
/// multiplicative group with generator 3 rather than typed in.
const fn sboxes() -> ([u8; 256], [u8; 256]) {
    let mut sbox = [0u8; 256];
    let mut inv = [0u8; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        // p *= 3
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1b } else { 0 };
        // q /= 3
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        // q = p^-1; apply the affine transform.
        let s = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        sbox[p as usize] = s;
        inv[s as usize] = p;
        if p == 1 {
            break;
        }
    }
    sbox[0] = 0x63;
    inv[0x63] = 0;
    (sbox, inv)
}

const SBOXES: ([u8; 256], [u8; 256]) = sboxes();
static SBOX: [u8; 256] = SBOXES.0;
static INV_SBOX: [u8; 256] = SBOXES.1;

/// AES-128 with its expanded key schedule; the schedule is zeroed on drop.
struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Drop for Aes128 {
    fn drop(&mut self) {
        for rk in self.round_keys.iter_mut() {
            wipe(rk);
        }
    }
}

impl Aes128 {
    /// KeyExpansion (FIPS 197 5.2), Nk = 4, Nr = 10.
    fn new(key: &[u8; 16]) -> Self {
        let mut round_keys = [[0u8; 16]; 11];
        round_keys[0] = *key;
        let mut rcon = 1u8;
        for r in 1..11 {
            let prev = round_keys[r - 1];
            let mut t = [prev[13], prev[14], prev[15], prev[12]];
            for b in t.iter_mut() {
                *b = SBOX[*b as usize];
            }
            t[0] ^= rcon;
            rcon = gmul(rcon, 2);
            let mut next = [0u8; 16];
            for c in 0..4 {
                for i in 0..4 {
                    next[4 * c + i] = prev[4 * c + i] ^ t[i];
                    t[i] = next[4 * c + i];
                }
            }
            round_keys[r] = next;
        }
        Self { round_keys }
    }

    fn add_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
        for (s, k) in state.iter_mut().zip(rk) {
            *s ^= k;
        }
    }

    /// The state is column-major: byte `r + 4c` is row r, column c.
    fn shift_rows(s: &mut [u8; 16]) {
        let old = *s;
        for r in 1..4 {
            for c in 0..4 {
                s[r + 4 * c] = old[r + 4 * ((c + r) % 4)];
            }
        }
    }

    fn inv_shift_rows(s: &mut [u8; 16]) {
        let old = *s;
        for r in 1..4 {
            for c in 0..4 {
                s[r + 4 * ((c + r) % 4)] = old[r + 4 * c];
            }
        }
    }

    fn mix_columns(s: &mut [u8; 16]) {
        for col in s.as_chunks_mut::<4>().0 {
            let [a0, a1, a2, a3] = [col[0], col[1], col[2], col[3]];
            col[0] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
            col[1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
            col[2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
            col[3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
        }
    }

    fn inv_mix_columns(s: &mut [u8; 16]) {
        for col in s.as_chunks_mut::<4>().0 {
            let [a0, a1, a2, a3] = [col[0], col[1], col[2], col[3]];
            col[0] = gmul(a0, 14) ^ gmul(a1, 11) ^ gmul(a2, 13) ^ gmul(a3, 9);
            col[1] = gmul(a0, 9) ^ gmul(a1, 14) ^ gmul(a2, 11) ^ gmul(a3, 13);
            col[2] = gmul(a0, 13) ^ gmul(a1, 9) ^ gmul(a2, 14) ^ gmul(a3, 11);
            col[3] = gmul(a0, 11) ^ gmul(a1, 13) ^ gmul(a2, 9) ^ gmul(a3, 14);
        }
    }

    /// Cipher (FIPS 197 5.1).
    fn encrypt(&self, s: &mut [u8; 16]) {
        Self::add_round_key(s, &self.round_keys[0]);
        for round in 1..11 {
            for b in s.iter_mut() {
                *b = SBOX[*b as usize];
            }
            Self::shift_rows(s);
            if round != 10 {
                Self::mix_columns(s);
            }
            Self::add_round_key(s, &self.round_keys[round]);
        }
    }

    /// InvCipher (FIPS 197 5.3).
    fn decrypt(&self, s: &mut [u8; 16]) {
        Self::add_round_key(s, &self.round_keys[10]);
        for round in (0..10).rev() {
            Self::inv_shift_rows(s);
            for b in s.iter_mut() {
                *b = INV_SBOX[*b as usize];
            }
            Self::add_round_key(s, &self.round_keys[round]);
            if round != 0 {
                Self::inv_mix_columns(s);
            }
        }
    }
}

/// Encrypts one block in place with AES-128 (FIPS 197).
pub fn aes128_encrypt(key: &[u8; 16], block: &mut [u8; 16]) {
    Aes128::new(key).encrypt(block);
}

/// The RFC 3394 default initial value.
const KEY_WRAP_IV: [u8; 8] = [0xa6; 8];

/// AES key wrap (RFC 3394 2.2.1) with the default IV. `plain` must be a
/// multiple of 8 bytes and at least 16.
pub fn aes_key_wrap(kek: &[u8; 16], plain: &[u8]) -> Result<Vec<u8>> {
    if plain.len() < 16 || !plain.len().is_multiple_of(8) {
        return Err(Error::Length);
    }
    let aes = Aes128::new(kek);
    let n = plain.len() / 8;
    let mut out = Vec::with_capacity(plain.len() + 8);
    out.extend_from_slice(&KEY_WRAP_IV);
    out.extend_from_slice(plain);
    let mut b = [0u8; 16];
    for j in 0..6 {
        for i in 1..=n {
            b[..8].copy_from_slice(&out[..8]);
            b[8..].copy_from_slice(&out[8 * i..8 * i + 8]);
            aes.encrypt(&mut b);
            let t = ((n * j + i) as u64).to_be_bytes();
            for k in 0..8 {
                out[k] = b[k] ^ t[k];
            }
            out[8 * i..8 * i + 8].copy_from_slice(&b[8..]);
        }
    }
    wipe(&mut b);
    Ok(out)
}

/// AES key unwrap (RFC 3394 2.2.2). `wrapped` must be a multiple of 8 bytes
/// and at least 24; an integrity check failure is `Error::Malformed`.
pub fn aes_key_unwrap(kek: &[u8; 16], wrapped: &[u8]) -> Result<Vec<u8>> {
    if wrapped.len() < 24 || !wrapped.len().is_multiple_of(8) {
        return Err(Error::Length);
    }
    let aes = Aes128::new(kek);
    let n = wrapped.len() / 8 - 1;
    let mut a = [0u8; 8];
    a.copy_from_slice(&wrapped[..8]);
    let mut r = Vec::with_capacity(8 * n);
    r.extend_from_slice(&wrapped[8..]);
    let mut b = [0u8; 16];
    for j in (0..6).rev() {
        for i in (1..=n).rev() {
            let t = ((n * j + i) as u64).to_be_bytes();
            for k in 0..8 {
                b[k] = a[k] ^ t[k];
            }
            b[8..].copy_from_slice(&r[8 * (i - 1)..8 * i]);
            aes.decrypt(&mut b);
            a.copy_from_slice(&b[..8]);
            r[8 * (i - 1)..8 * i].copy_from_slice(&b[8..]);
        }
    }
    wipe(&mut b);
    if !ct_eq(&a, &KEY_WRAP_IV) {
        wipe(&mut r);
        return Err(Error::Malformed);
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn hex(s: &str) -> Vec<u8> {
        assert!(s.len().is_multiple_of(2));
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // FIPS 180-2 Appendix A.1, A.2, A.3.
    #[test]
    fn sha1_fips_180_2() {
        assert_eq!(sha1(b"abc").to_vec(), hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
        assert_eq!(
            sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").to_vec(),
            hex("84983e441c3bd26ebaae4aa1f95129e5e54670f1")
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(sha1(&million).to_vec(), hex("34aa973cd4c4daa4f61eeb2bdbad27316534016f"));
    }

    // SHA-1 of the empty message: NIST CAVP SHAVS SHA1ShortMsg.rsp, Len = 0.
    #[test]
    fn sha1_empty() {
        assert_eq!(sha1(b"").to_vec(), hex("da39a3ee5e6b4b0d3255bfef95601890afd80709"));
    }

    #[test]
    fn sha1_incremental_matches_one_shot() {
        let data: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        for split in [0, 1, 55, 56, 63, 64, 65, 128, 299, 300] {
            let mut h = Sha1::new();
            h.update(&data[..split]);
            h.update(&data[split..]);
            assert_eq!(h.finish(), sha1(&data), "split {split}");
        }
    }

    // RFC 2202 section 3, test cases 1-7.
    #[test]
    fn hmac_sha1_rfc_2202() {
        let cases: [(Vec<u8>, Vec<u8>, &str); 7] = [
            (vec![0x0b; 20], b"Hi There".to_vec(), "b617318655057264e28bc0b6fb378c8ef146be00"),
            (b"Jefe".to_vec(), b"what do ya want for nothing?".to_vec(), "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"),
            (vec![0xaa; 20], vec![0xdd; 50], "125d7342b9ac11cd91a39af48aa17b4f63f175d3"),
            ((1..=25).collect(), vec![0xcd; 50], "4c9007f4026250c6bc8414f9bf50c86c2d7235da"),
            (vec![0x0c; 20], b"Test With Truncation".to_vec(), "4c1a03424b55e07fe7f27be1d58bb9324a9a5a04"),
            (
                vec![0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(),
                "aa4ae5e15272d00e95705637ce8a3b55ed402112",
            ),
            (
                vec![0xaa; 80],
                b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data".to_vec(),
                "e8e99d0f45237d786d6bbaa7965c7808bbff1a91",
            ),
        ];
        for (n, (key, data, mac)) in cases.iter().enumerate() {
            assert_eq!(hmac_sha1(key, &[data]).to_vec(), hex(mac), "case {}", n + 1);
            // The same MAC with the data split into parts.
            let (x, y) = data.split_at(data.len() / 3);
            assert_eq!(hmac_sha1(key, &[x, &[], y]).to_vec(), hex(mac), "case {} split", n + 1);
        }
    }

    // RFC 6070 section 2 (the c = 16777216 case is omitted for run time).
    #[test]
    fn pbkdf2_sha1_rfc_6070() {
        let cases: [(&[u8], &[u8], u32, &str); 5] = [
            (b"password", b"salt", 1, "0c60c80f961f0e71f3a9b524af6012062fe037a6"),
            (b"password", b"salt", 2, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957"),
            (b"password", b"salt", 4096, "4b007901b765489abead49d926f721d065a429c1"),
            (
                b"passwordPASSWORDpassword",
                b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
                4096,
                "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038",
            ),
            (b"pass\0word", b"sa\0lt", 4096, "56fa6aa75548099dcc37d7f03425e0c3"),
        ];
        for (p, s, c, dk) in cases {
            let want = hex(dk);
            let mut out = vec![0u8; want.len()];
            pbkdf2_sha1(p, s, c, &mut out);
            assert_eq!(out, want, "c={c} dkLen={}", want.len());
        }
    }

    // IEEE 802.11-2020 J.4.2 (passphrase-to-PSK test vectors; also in
    // wpa_supplicant tests/test-sha1.c).
    #[test]
    fn psk_ieee_802_11_j4() {
        let cases: [(&[u8], &[u8], &str); 3] = [
            (b"password", b"IEEE", "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"),
            (
                b"ThisIsAPassword",
                b"ThisIsASSID",
                "0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af",
            ),
            (
                b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                b"ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ",
                "becb93866bb8c3832cb777c2f559807c8c59afcb6eae734885001300a981cc62",
            ),
        ];
        for (pass, ssid, pmk) in cases {
            assert_eq!(psk_pmk(pass, ssid).to_vec(), hex(pmk));
        }
    }

    // IEEE 802.11-2020 J.3.2 PRF test vectors (PRF-512), cases 1-3.
    #[test]
    fn prf_ieee_802_11_j3() {
        type Case = (Vec<u8>, &'static [u8], &'static [u8], &'static str);
        let cases: [Case; 3] = [
            (
                vec![0x0b; 20],
                b"prefix",
                b"Hi There",
                "bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee\
                 75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a",
            ),
            (
                b"Jefe".to_vec(),
                b"prefix-2",
                b"what do ya want for nothing?",
                "47c4908e30c947521ad20be9053450ecbea23d3aa604b77326d8b3825ff7475c\
                 06f51fb9c5313d1e9f90d897d134b72e090fc23150bc8414382043418678e700",
            ),
            (
                vec![0xaa; 80],
                b"prefix-3",
                b"Test Using Larger Than Block-Size Key - Hash Key First",
                "0ab6c33ccf70d0d736f4b04c8a7373255511abc5073713163bd0b8c9eeb7e195\
                 6fa066820a73ddee3f6d3bd407e0682a8b21b58b67358e7a423c3a7b02f154f3",
            ),
        ];
        for (key, label, data, want) in cases {
            let want = hex(want);
            let mut out = [0u8; 64];
            prf_sha1(&key, label, data, &mut out);
            assert_eq!(out.to_vec(), want, "label {:?}", core::str::from_utf8(label));
            // Shorter outputs are prefixes of longer ones.
            let mut short = [0u8; 48];
            prf_sha1(&key, label, data, &mut short);
            assert_eq!(short[..], want[..48]);
        }
    }

    // PRF-512 vector for "Jefe" with label "prefix" from hostap's SHA-1 PRF
    // tests (tests/test-sha1.c), quoted from memory; it agrees with an
    // independent HMAC-SHA1 computation.
    #[test]
    fn prf_wpa_supplicant_jefe() {
        let mut out = [0u8; 64];
        prf_sha1(b"Jefe", b"prefix", b"what do ya want for nothing?", &mut out);
        assert_eq!(
            out.to_vec(),
            hex("51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009\
                 a99abf4eac2ca5fa87e692c440eb40023e7babb206d61de7b92f41529092b8fc")
        );
    }

    #[test]
    fn ptk_is_symmetric_in_address_and_nonce_order() {
        let pmk = psk_pmk(b"ThisIsAPassword", b"ThisIsASSID");
        let aa = [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5];
        let spa = [0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5];
        let an: [u8; 32] = core::array::from_fn(|i| 0xe0 + i as u8);
        let sn: [u8; 32] = core::array::from_fn(|i| 0xc0 + i as u8);
        let a = ptk(&pmk, aa, spa, &an, &sn);
        let b = ptk(&pmk, spa, aa, &sn, &an);
        assert_eq!((a.kck, a.kek, a.tk), (b.kck, b.kek, b.tk));
        // The split is KCK | KEK | TK of PRF-384 over the sorted inputs.
        let mut data = Vec::new();
        data.extend_from_slice(&aa);
        data.extend_from_slice(&spa);
        data.extend_from_slice(&sn);
        data.extend_from_slice(&an);
        let mut out = [0u8; 48];
        prf_sha1(&pmk, b"Pairwise key expansion", &data, &mut out);
        assert_eq!(a.kck[..], out[..16]);
        assert_eq!(a.kek[..], out[16..32]);
        assert_eq!(a.tk[..], out[32..]);
        let c = ptk(&pmk, aa, spa, &an, &an);
        assert_ne!(a.tk, c.tk);
    }

    #[test]
    fn aes_sbox() {
        // FIPS 197 Figure 7 and 14 spot checks.
        assert_eq!(SBOX[0x00], 0x63);
        assert_eq!(SBOX[0x01], 0x7c);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(SBOX[0xff], 0x16);
        assert_eq!(INV_SBOX[0x63], 0x00);
        for i in 0..256 {
            assert_eq!(INV_SBOX[SBOX[i] as usize] as usize, i);
        }
    }

    // FIPS 197 Appendix C.1 (AES-128) and Appendix B.
    #[test]
    fn aes128_fips_197() {
        let cases = [
            ("000102030405060708090a0b0c0d0e0f", "00112233445566778899aabbccddeeff", "69c4e0d86a7b0430d8cdb78070b4c55a"),
            ("2b7e151628aed2a6abf7158809cf4f3c", "3243f6a8885a308d313198a2e0370734", "3925841d02dc09fbdc118597196a0b32"),
        ];
        for (k, p, c) in cases {
            let key: [u8; 16] = hex(k).try_into().unwrap();
            let mut block: [u8; 16] = hex(p).try_into().unwrap();
            aes128_encrypt(&key, &mut block);
            assert_eq!(block.to_vec(), hex(c));
            Aes128::new(&key).decrypt(&mut block);
            assert_eq!(block.to_vec(), hex(p));
        }
    }

    // RFC 3394 section 4.1: 128 bits of key data with a 128-bit KEK.
    #[test]
    fn key_wrap_rfc_3394_4_1() {
        let kek: [u8; 16] = hex("000102030405060708090A0B0C0D0E0F").try_into().unwrap();
        let data = hex("00112233445566778899AABBCCDDEEFF");
        let wrapped = hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5");
        assert_eq!(aes_key_wrap(&kek, &data).unwrap(), wrapped);
        assert_eq!(aes_key_unwrap(&kek, &wrapped).unwrap(), data);
        for i in 0..wrapped.len() {
            let mut bad = wrapped.clone();
            bad[i] ^= 0x01;
            assert_eq!(aes_key_unwrap(&kek, &bad), Err(Error::Malformed), "byte {i}");
        }
        let mut other = kek;
        other[0] ^= 1;
        assert_eq!(aes_key_unwrap(&other, &wrapped), Err(Error::Malformed));
    }

    #[test]
    fn key_wrap_round_trip_and_lengths() {
        let kek = [0x42u8; 16];
        for n in [16usize, 24, 32, 56, 200] {
            let plain: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let w = aes_key_wrap(&kek, &plain).unwrap();
            assert_eq!(w.len(), n + 8);
            assert_eq!(aes_key_unwrap(&kek, &w).unwrap(), plain);
        }
        assert_eq!(aes_key_wrap(&kek, &[0; 8]), Err(Error::Length));
        assert_eq!(aes_key_wrap(&kek, &[0; 17]), Err(Error::Length));
        assert_eq!(aes_key_wrap(&kek, &[]), Err(Error::Length));
        assert_eq!(aes_key_unwrap(&kek, &[0; 16]), Err(Error::Length));
        assert_eq!(aes_key_unwrap(&kek, &[0; 25]), Err(Error::Length));
    }
}
