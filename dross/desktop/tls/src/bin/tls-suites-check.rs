//! The TLS stack's own check, in one process with no network: known answers for each primitive of ring that rustls
//! uses, then a TLS 1.3 handshake and an exchange both ways between this crate's client (`oscar_tls::config`, as the
//! apps have it) and a rustls server, for every cipher suite and key-exchange group rustls's ring provider offers by
//! default and every kind of server key (fixtures in `check/`, made by `check/make.sh`). The server is held to one
//! suite, one group and one certificate at a time, so a handshake that passes has used them. Made for the 32-bit x86
//! port, whose ring has no assembly (vendor/ring/PROVENANCE.md; i586/test-native.py runs it as `tls`), and runs on any
//! architecture. Logs each handshake's time and ends with `tls-suites-check: ALL PASSED`.
#![no_std]
#![no_main]
#![allow(deprecated)] // ring::test::rand::FixedSliceRandom: fixed private keys for the agreement known answers.
extern crate alloc;

use alloc::{
    format,
    rc::Rc,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use core::{cell::RefCell, time::Duration};
use dross_rt::{Handle, sys};
use oscar_http::{Connector, Error, Transport};
use oscar_tls::TlsConnector;
use ring::{aead, agreement, digest, hkdf, hmac, rand::SystemRandom, signature::{self, KeyPair as _}, test::rand::FixedSliceRandom};
use rustls::{
    ServerConfig, SupportedCipherSuite,
    crypto::{SupportedKxGroup, ring::default_provider},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime},
    server::UnbufferedServerConnection,
    time_provider::TimeProvider,
    unbuffered::{AppDataRecord, ConnectionState, EncodeError, EncryptError, UnbufferedStatus},
};

/// 2027-01-01, inside the fixtures' validity.
const NOW: u64 = 1_798_761_600;
const NAME: &str = "check.test";
/// More than one record (16 KiB of plaintext at most) each way.
const EXCHANGE: usize = 20_000;

struct Kind {
    name: &'static str,
    ca: &'static [u8],
    leaf: &'static [u8],
    key: &'static [u8],
}

const KINDS: [Kind; 4] = [
    Kind {
        name: "ecdsa-p256",
        ca: include_bytes!("../../check/ecdsa-p256-ca.pem"),
        leaf: include_bytes!("../../check/ecdsa-p256-leaf.der"),
        key: include_bytes!("../../check/ecdsa-p256-leaf.pk8"),
    },
    Kind {
        name: "ecdsa-p384",
        ca: include_bytes!("../../check/ecdsa-p384-ca.pem"),
        leaf: include_bytes!("../../check/ecdsa-p384-leaf.der"),
        key: include_bytes!("../../check/ecdsa-p384-leaf.pk8"),
    },
    Kind {
        name: "ed25519",
        ca: include_bytes!("../../check/ed25519-ca.pem"),
        leaf: include_bytes!("../../check/ed25519-leaf.der"),
        key: include_bytes!("../../check/ed25519-leaf.pk8"),
    },
    Kind {
        name: "rsa-2048",
        ca: include_bytes!("../../check/rsa-2048-ca.pem"),
        leaf: include_bytes!("../../check/rsa-2048-leaf.der"),
        key: include_bytes!("../../check/rsa-2048-leaf.pk8"),
    },
];
/// What check/make.sh signed.
const MESSAGE: &[u8] = b"tls-suites-check signs this";

fn log(text: &str) {
    sys::log(&format!("tls-suites-check: {text}"));
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn check(name: &str, ok: bool) -> bool {
    log(&format!("{name}: {}", if ok { "ok" } else { "FAILED" }));
    ok
}

/// Microseconds as milliseconds with three places.
fn ms(ns: u64) -> String {
    format!("{}.{:03} ms", ns / 1_000_000, ns / 1_000 % 1_000)
}

// ---- known answers ---------------------------------------------------------------------------------------------

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// `algorithm` seals `plain` to `sealed` (ciphertext and tag), opens it again, and refuses it with one bit changed.
fn aead_answer(algorithm: &'static aead::Algorithm, key: &str, nonce: &str, aad: &str, plain: &[u8], sealed: &str) -> bool {
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(algorithm, &hex(key)).unwrap());
    let nonce = || aead::Nonce::try_assume_unique_for_key(&hex(nonce)).unwrap();
    let mut text = plain.to_vec();
    if key.seal_in_place_append_tag(nonce(), aead::Aad::from(hex(aad)), &mut text).is_err() || text != hex(sealed) {
        return false;
    }
    let opened = key.open_in_place(nonce(), aead::Aad::from(hex(aad)), &mut text.clone()).map(|t| t.to_vec());
    text[3] ^= 1;
    let tampered = key.open_in_place(nonce(), aead::Aad::from(hex(aad)), &mut text).is_err();
    opened.as_deref() == Ok(plain) && tampered
}

/// The public key from fixed private key `private`, and the secret it agrees with peer public key `peer`.
fn agreement_answer(algorithm: &'static agreement::Algorithm, private: &str, public: &str, peer: &str, shared: &str) -> bool {
    let private = hex(private);
    let key = agreement::EphemeralPrivateKey::generate(algorithm, &FixedSliceRandom { bytes: &private }).unwrap();
    let ours = key.compute_public_key().unwrap().as_ref() == hex(public).as_slice();
    let agreed = agreement::agree_ephemeral(key, &agreement::UnparsedPublicKey::new(algorithm, hex(peer)), |k| k.to_vec());
    ours && agreed == Ok(hex(shared))
}

/// FIPS 180-2, RFC 4231 (test 2), RFC 5869 (test 1), the GCM specification (tests 4 and 16), RFC 8439 (2.8.2),
/// RFC 7748 (6.1), RFC 5903 (8.1 and 8.2), RFC 8032 (7.1 test 1); and the RSA and ECDSA signatures check/make.sh made.
fn known_answers() -> bool {
    let mut all = true;
    let digests: [(&str, &'static digest::Algorithm, &[u8], &str); 4] = [
        ("sha-256", &digest::SHA256, b"abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        ("sha-256 two blocks", &digest::SHA256, b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
         "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
        ("sha-384", &digest::SHA384, b"abc",
         "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"),
        ("sha-512", &digest::SHA512, b"abc",
         "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"),
    ];
    for (name, algorithm, input, answer) in digests {
        all &= check(name, digest::digest(algorithm, input).as_ref() == hex(answer).as_slice());
    }
    let macs: [(&str, hmac::Algorithm, &str); 2] = [
        ("hmac-sha-256", hmac::HMAC_SHA256, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        ("hmac-sha-384", hmac::HMAC_SHA384,
         "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e8e2240ca5e69e2c78b3239ecfab21649"),
    ];
    for (name, algorithm, answer) in macs {
        let key = hmac::Key::new(algorithm, b"Jefe");
        let tag = hmac::sign(&key, b"what do ya want for nothing?");
        all &= check(name, tag.as_ref() == hex(answer).as_slice()
            && hmac::verify(&key, b"what do ya want for nothing?", &hex(answer)).is_ok()
            && hmac::verify(&key, b"what do ya want for nothing!", &hex(answer)).is_err());
    }
    let mut okm = [0; 42];
    let expanded = hkdf::Salt::new(hkdf::HKDF_SHA256, &hex("000102030405060708090a0b0c"))
        .extract(&[0x0b; 22])
        .expand(&[&hex("f0f1f2f3f4f5f6f7f8f9")], Len(42))
        .and_then(|okm_key| okm_key.fill(&mut okm));
    all &= check("hkdf-sha-256", expanded.is_ok()
        && okm[..] == hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")[..]);

    let gcm_plain = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
    all &= check("aes-128-gcm", aead_answer(&aead::AES_128_GCM, "feffe9928665731c6d6a8f9467308308", "cafebabefacedbaddecaf888",
        "feedfacedeadbeeffeedfacedeadbeefabaddad2", &gcm_plain,
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e0915bc94fbc3221a5db94fae95ae7121a47"));
    all &= check("aes-256-gcm", aead_answer(&aead::AES_256_GCM, "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
        "cafebabefacedbaddecaf888", "feedfacedeadbeeffeedfacedeadbeefabaddad2", &gcm_plain,
        "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f66276fc6ece0f4e1768cddf8853bb2d551b"));
    all &= check("chacha20-poly1305", aead_answer(&aead::CHACHA20_POLY1305,
        "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f", "070000004041424344454647", "50515253c0c1c2c3c4c5c6c7",
        b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.",
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691"));

    all &= check("x25519", agreement_answer(&agreement::X25519,
        "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
        "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a",
        "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f",
        "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"));
    all &= check("ecdh p-256", agreement_answer(&agreement::ECDH_P256,
        "c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433",
        "04dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c37725811805271a0461cdb8252d61f1c456fa3e59ab1f45b33accf5f58389e0577b8990bb3",
        "04d12dfb5289c8d4f81208b70270398c342296970a0bccb74c736fc7554494bf6356fbf3ca366cc23e8157854c13c58d6aac23f046ada30f8353e74f33039872ab",
        "d6840f6b42f6edafd13116e0e12565202fef8e9ece7dce03812464d04b9442de"));
    all &= check("ecdh p-384", agreement_answer(&agreement::ECDH_P384,
        "099f3c7034d4a2c699884d73a375a67f7624ef7c6b3c0f160647b67414dce655e35b538041e649ee3faef896783ab194",
        "04667842d7d180ac2cde6f74f37551f55755c7645c20ef73e31634fe72b4c55ee6de3ac808acb4bdb4c88732aee95f41aa9482ed1fc0eeb9cafc4984625ccfc23f65032149e0e144ada024181535a0f38eeb9fcff3c2c947dae69b4c634573a81c",
        "04e558dbef53eecde3d3fccfc1aea08a89a987475d12fd950d83cfa41732bc509d0d1ac43a0336def96fda41d0774a3571dcfbec7aacf3196472169e838430367f66eebe3c6e70c416dd5f0c68759dd1fff83fa40142209dff5eaad96db9e6386c",
        "11187331c279962d93d604243fd592cb9d0a926f422e47187521287e7156c5c4d603135569b9e9d09cf5d4a270f59746"));

    // Ed25519 signs deterministically: the RFC's signature is the answer.
    let ed = signature::Ed25519KeyPair::from_seed_unchecked(&hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")).unwrap();
    let ed_signature = hex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
    let ed_public = signature::UnparsedPublicKey::new(&signature::ED25519, hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"));
    all &= check("ed25519", ed.sign(b"").as_ref() == ed_signature.as_slice()
        && ed_public.verify(b"", &ed_signature).is_ok() && ed_public.verify(b"x", &ed_signature).is_err());

    let rng = SystemRandom::new();
    // PKCS#1 v1.5 signs deterministically too: OpenSSL's signature with the same key is the answer.
    let rsa = signature::RsaKeyPair::from_pkcs8(KINDS[3].key).unwrap();
    let mut rsa_signature = vec![0; rsa.public().modulus_len()];
    let signed = rsa.sign(&signature::RSA_PKCS1_SHA256, &rng, MESSAGE, &mut rsa_signature);
    let rsa_public = signature::UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA256, rsa.public().as_ref());
    let answer = include_bytes!("../../check/rsa-2048-pkcs1-sha256.sig");
    all &= check("rsa-2048 pkcs1 sha-256", signed.is_ok() && rsa_signature == answer
        && rsa_public.verify(MESSAGE, answer).is_ok() && rsa_public.verify(b"another message", answer).is_err());
    // ECDSA's nonce is random: OpenSSL's signature verifies, and ring's own verifies.
    let ecdsa = signature::EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_ASN1_SIGNING, KINDS[0].key, &rng).unwrap();
    let ecdsa_public = signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, ecdsa.public_key().as_ref());
    let theirs = include_bytes!("../../check/ecdsa-p256-sha256.sig");
    let ours = ecdsa.sign(&rng, MESSAGE).unwrap();
    all &= check("ecdsa p-256 sha-256", ecdsa_public.verify(MESSAGE, theirs).is_ok()
        && ecdsa_public.verify(MESSAGE, ours.as_ref()).is_ok() && ecdsa_public.verify(b"another message", theirs).is_err());
    all
}

// ---- handshakes ------------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Fixed;
impl TimeProvider for Fixed {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(NOW)))
    }
}

fn now() -> Option<u64> {
    Some(NOW)
}

/// A rustls server that sends back what it reads, and closes once it has sent back `expect` bytes.
struct Server {
    connection: UnbufferedServerConnection,
    incoming: Vec<u8>,
    /// Records for the client, not yet read.
    outgoing: Vec<u8>,
    echo: Vec<u8>,
    expect: usize,
    echoed: usize,
}

impl Server {
    /// Appends what `write` puts in a buffer, growing it as rustls asks.
    fn append<E: core::fmt::Debug>(
        outgoing: &mut Vec<u8>,
        mut write: impl FnMut(&mut [u8]) -> Result<usize, E>,
        size: impl Fn(&E) -> Option<usize>,
    ) -> Result<(), String> {
        let start = outgoing.len();
        let mut room = 4096;
        loop {
            outgoing.resize(start + room, 0);
            match write(&mut outgoing[start..]) {
                Ok(count) => {
                    outgoing.truncate(start + count);
                    return Ok(());
                }
                Err(e) => match size(&e) {
                    Some(required) => room = required,
                    None => {
                        outgoing.truncate(start);
                        return Err(format!("server: {e:?}"));
                    }
                },
            }
        }
    }

    /// Takes in what the client sent, and answers as far as it can.
    fn process(&mut self) -> Result<(), String> {
        loop {
            let UnbufferedStatus { mut discard, state } = self.connection.process_tls_records(&mut self.incoming);
            let mut wait = false;
            match state.map_err(|e| format!("server: {e}"))? {
                ConnectionState::ReadTraffic(mut records) => {
                    while let Some(record) = records.next_record() {
                        let AppDataRecord { discard: used, payload } = record.map_err(|e| format!("server: {e}"))?;
                        discard += used;
                        self.echo.extend_from_slice(payload);
                    }
                }
                ConnectionState::EncodeTlsData(mut encoder) => Self::append(&mut self.outgoing, |b| encoder.encode(b), |e| match e {
                    EncodeError::InsufficientSize(size) => Some(size.required_size),
                    _ => None,
                })?,
                ConnectionState::TransmitTlsData(transmit) => transmit.done(),
                ConnectionState::WriteTraffic(mut writer) => {
                    if self.echo.is_empty() {
                        wait = true;
                    } else {
                        let echo = core::mem::take(&mut self.echo);
                        let size = |e: &EncryptError| match e {
                            EncryptError::InsufficientSize(size) => Some(size.required_size),
                            _ => None,
                        };
                        Self::append(&mut self.outgoing, |b| writer.encrypt(&echo, b), size)?;
                        self.echoed += echo.len();
                        if self.echoed == self.expect {
                            Self::append(&mut self.outgoing, |b| writer.queue_close_notify(b), size)?;
                        }
                    }
                }
                ConnectionState::BlockedHandshake | ConnectionState::PeerClosed | ConnectionState::Closed => wait = true,
                _ => return Err(String::from("server: unexpected state")),
            }
            self.incoming.drain(..discard);
            if wait {
                return Ok(());
            }
        }
    }
}

/// The client's connection: what it writes goes straight to the server, and it reads what the server answered.
struct Loopback(Rc<RefCell<Server>>);
impl Transport for Loopback {
    fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, Error> {
        let mut server = self.0.borrow_mut();
        if server.outgoing.is_empty() {
            server.process().map_err(Error::Io)?;
        }
        let count = buffer.len().min(server.outgoing.len());
        buffer[..count].copy_from_slice(&server.outgoing[..count]);
        server.outgoing.drain(..count);
        Ok(count)
    }
    fn write(&mut self, bytes: &[u8], _: Duration) -> Result<usize, Error> {
        let mut server = self.0.borrow_mut();
        server.incoming.extend_from_slice(bytes);
        server.process().map_err(Error::Io)?;
        Ok(bytes.len())
    }
}

struct To(Rc<RefCell<Server>>);
impl Connector for To {
    type Stream = Loopback;
    fn connect(&mut self, _: &str, _: Duration) -> Result<Loopback, Error> {
        Ok(Loopback(self.0.clone()))
    }
}

/// One connection: the handshake's time and the exchange's, or what went wrong.
fn handshake(kind: &Kind, suite: SupportedCipherSuite, group: &'static dyn SupportedKxGroup) -> Result<(u64, u64, String), String> {
    let mut provider = default_provider();
    provider.cipher_suites = vec![suite];
    provider.kx_groups = vec![group];
    let config = ServerConfig::builder_with_details(Arc::new(provider), Arc::new(Fixed))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(kind.leaf)], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(kind.key)))
        .map_err(|e| e.to_string())?;
    let server = Rc::new(RefCell::new(Server {
        connection: UnbufferedServerConnection::new(Arc::new(config)).map_err(|e| e.to_string())?,
        incoming: Vec::new(),
        outgoing: Vec::new(),
        echo: Vec::new(),
        expect: EXCHANGE,
        echoed: 0,
    }));
    let mut client = TlsConnector { inner: To(server.clone()), config: oscar_tls::config(kind.ca, now)?, peer: None };
    let timeout = Duration::from_secs(10);
    let start = sys::clock();
    let mut stream = client.connect(&format!("{NAME}:443"), timeout).map_err(|e| format!("{e:?}"))?;
    let shaken = sys::clock();
    let sent: Vec<u8> = (0..EXCHANGE).map(|i| (i * 7 + 3) as u8).collect();
    stream.write_all(&sent, timeout).map_err(|e| format!("write: {e:?}"))?;
    let mut back = Vec::new();
    let mut buffer = vec![0; 4096];
    loop {
        match stream.read(&mut buffer, timeout).map_err(|e| format!("read after {} bytes: {e:?}", back.len()))? {
            0 => break,
            count => back.extend_from_slice(&buffer[..count]),
        }
    }
    let end = sys::clock();
    if back != sent {
        return Err(format!("{} bytes came back of {EXCHANGE} sent, or not the same", back.len()));
    }
    let server = server.borrow();
    let connection = &server.connection;
    let used = (connection.negotiated_cipher_suite(), connection.negotiated_key_exchange_group().map(|g| g.name()));
    if used != (Some(suite), Some(group.name())) {
        return Err(format!("the server used {used:?}"));
    }
    let kind = connection.handshake_kind().map_or(String::from("unknown"), |kind| format!("{kind:?}"));
    Ok((shaken - start, end - shaken, kind))
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let _ = sys::close(bootstrap);
    let mut all = known_answers();
    let provider = default_provider();
    log(&format!("{} cipher suites, {} key-exchange groups, {} kinds of server key", provider.cipher_suites.len(),
        provider.kx_groups.len(), KINDS.len()));
    let mut times: Vec<(String, u64)> = Vec::new();
    for kind in &KINDS {
        for &suite in &provider.cipher_suites {
            for &group in &provider.kx_groups {
                let name = format!("{:?} {:?} {}", suite.suite(), group.name(), kind.name);
                match handshake(kind, suite, group) {
                    Ok((handshake, exchange, how)) => {
                        log(&format!("{name}: handshake {} ({how}), {EXCHANGE} bytes each way {}: ok", ms(handshake), ms(exchange)));
                        times.push((String::from(kind.name), handshake));
                    }
                    Err(e) => all &= check(&format!("{name}: {e}"), false),
                }
            }
        }
    }
    for kind in &KINDS {
        let mut each: Vec<u64> = times.iter().filter(|(k, _)| k == kind.name).map(|(_, t)| *t).collect();
        each.sort_unstable();
        if let (Some(least), Some(most)) = (each.first(), each.last()) {
            log(&format!("{} handshakes: {} to {}, median {}", kind.name, ms(*least), ms(*most), ms(each[each.len() / 2])));
        }
    }
    let expected = provider.cipher_suites.len() * provider.kx_groups.len() * KINDS.len();
    all &= check(&format!("{} of {expected} handshakes", times.len()), times.len() == expected && expected >= 3 * 3 * 4);
    log(if all { "ALL PASSED" } else { "FAILED" });
    if all { 0 } else { 1 }
}
