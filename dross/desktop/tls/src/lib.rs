//! TLS 1.3 clients over any `oscar_http::Transport`: `rustls` with `ring`, through its API without `std`. Certificates
//! are checked against the roots the caller supplies, at the time the caller supplies, and with no clock a handshake
//! fails. A connection that ends without the peer's close_notify is an error, as it may have been cut.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use core::time::Duration;
use oscar_http::{Connector, Error, Transport};
use rustls::{
    ClientConfig, RootCertStore,
    client::{
        UnbufferedClientConnection,
        danger::ServerCertVerifier,
        WebPkiServerVerifier,
    },
    crypto::ring::default_provider,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    time_provider::TimeProvider,
    unbuffered::{AppDataRecord, ConnectionState, EncodeError, EncryptError, UnbufferedStatus},
};

const READ_SIZE: usize = 16 << 10;
/// A TLS record, at most, with room for what is read after one.
const INCOMING: usize = 40 << 10;

#[cfg(feature = "native")]
fn native_random(bytes: &mut [u8]) -> Result<(), getrandom::Error> {
    dross_rt::sys::random(bytes).map_err(|_| getrandom::Error::UNEXPECTED)
}
#[cfg(feature = "native")]
getrandom::register_custom_getrandom!(native_random);

#[derive(Debug)]
struct Clock(fn() -> Option<u64>);
impl TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        (self.0)().map(|seconds| UnixTime::since_unix_epoch(Duration::from_secs(seconds)))
    }
}

/// A client configuration trusting the PEM certificates in `roots`. `now` gives the time in seconds since 1970.
pub fn config(roots: &[u8], now: fn() -> Option<u64>) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(default_provider());
    let mut store = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(roots) {
        let certificate = certificate.map_err(|e| format!("bad certificate: {e:?}"))?;
        store.add(certificate).map_err(|e| format!("bad certificate: {e}"))?;
    }
    if store.is_empty() {
        return Err(String::from("no certificates"));
    }
    let verifier: Arc<dyn ServerCertVerifier> = WebPkiServerVerifier::builder_with_provider(Arc::new(store), provider.clone())
        .build()
        .map_err(|e| format!("bad certificates: {e}"))?;
    Ok(Arc::new(
        ClientConfig::builder_with_details(provider, Arc::new(Clock(now)))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    ))
}

/// Connections to `HOST:PORT` through `inner`, with TLS, for HOST's certificate. With `peer`, the connection goes there
/// instead, as for a server whose name leads somewhere this machine can't reach. It still has to prove it is HOST.
#[derive(Clone)]
pub struct TlsConnector<C> {
    pub inner: C,
    pub config: Arc<ClientConfig>,
    pub peer: Option<String>,
}

impl<C: Connector> TlsConnector<C> {
    /// A stream with its handshake still to do, over whatever `connect` makes.
    fn stream(
        &mut self,
        address: &str,
        connect: impl FnOnce(&mut C, &str) -> Result<C::Stream, Error>,
    ) -> Result<TlsStream<C::Stream>, Error> {
        let failed = |why: String| Error::Connect(format!("can't connect to {address}: {why}"));
        let (host, _) = address.rsplit_once(':').ok_or_else(|| failed(String::from("no port")))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let name = ServerName::try_from(host.to_string()).map_err(|e| failed(e.to_string()))?;
        let connection = UnbufferedClientConnection::new(self.config.clone(), name).map_err(|e| failed(e.to_string()))?;
        let inner = connect(&mut self.inner, self.peer.as_deref().unwrap_or(address))?;
        Ok(TlsStream {
            connection,
            inner,
            incoming: vec![0; INCOMING],
            incoming_used: 0,
            outgoing: vec![0; READ_SIZE],
            outgoing_used: 0,
            outgoing_sent: 0,
            plain: Vec::new(),
            plain_at: 0,
            closed: false,
            handshake: Some(address.to_string()),
        })
    }
}

impl<C: Connector> Connector for TlsConnector<C> {
    type Stream = TlsStream<C::Stream>;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        let mut stream = self.stream(address, |inner, peer| inner.connect(peer, timeout))?;
        stream.finish_handshake(timeout)?;
        Ok(stream)
    }
    fn begin(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        self.stream(address, |inner, peer| inner.begin(peer, timeout))
    }
}

/// What `pump` runs until.
enum Goal<'a> {
    /// The handshake is done.
    Handshake,
    /// Some plaintext is here, or the stream has ended.
    Read,
    /// These bytes are sent.
    Write(&'a [u8]),
}

pub struct TlsStream<T> {
    connection: UnbufferedClientConnection,
    inner: T,
    incoming: Vec<u8>,
    incoming_used: usize,
    /// Records to send, of which `outgoing[outgoing_sent..outgoing_used]` are still to go.
    outgoing: Vec<u8>,
    outgoing_used: usize,
    outgoing_sent: usize,
    plain: Vec<u8>,
    plain_at: usize,
    closed: bool,
    /// Where to, while the handshake isn't finished.
    handshake: Option<String>,
}

impl<T: Transport> TlsStream<T> {
    /// Sends the records waiting, which go before anything else this connection does.
    fn flush(&mut self, timeout: Duration) -> Result<(), Error> {
        while self.outgoing_sent < self.outgoing_used {
            match self.inner.write(&self.outgoing[self.outgoing_sent..self.outgoing_used], timeout)? {
                0 => return Err(Error::Io(String::from("TLS: the connection took no bytes"))),
                count => self.outgoing_sent += count,
            }
        }
        self.outgoing_sent = 0;
        self.outgoing_used = 0;
        Ok(())
    }

    /// A handshake that fails, unlike one that has to wait, means no connection.
    fn finish_handshake(&mut self, timeout: Duration) -> Result<(), Error> {
        let Some(address) = &self.handshake else { return Ok(()) };
        let address = address.clone();
        match self.pump(&mut Goal::Handshake, timeout) {
            Ok(()) => {
                self.handshake = None;
                Ok(())
            }
            // Its connection failing says that for itself.
            Err(e @ (Error::WouldBlock | Error::Connect(_))) => Err(e),
            Err(e) => Err(Error::Connect(format!("can't connect to {address}: {e}"))),
        }
    }

    fn pump(&mut self, goal: &mut Goal, timeout: Duration) -> Result<(), Error> {
        let tls = |e: rustls::Error| Error::Io(format!("TLS: {e}"));
        loop {
            self.flush(timeout)?;
            let UnbufferedStatus { mut discard, state } =
                self.connection.process_tls_records(&mut self.incoming[..self.incoming_used]);
            let mut done = false;
            let mut need_more = false;
            match state.map_err(tls)? {
                ConnectionState::ReadTraffic(mut records) => {
                    while let Some(record) = records.next_record() {
                        let AppDataRecord { discard: used, payload } = record.map_err(tls)?;
                        discard += used;
                        self.plain.extend_from_slice(payload);
                    }
                    done = matches!(goal, Goal::Read);
                }
                ConnectionState::EncodeTlsData(mut encoder) => loop {
                    match encoder.encode(&mut self.outgoing[self.outgoing_used..]) {
                        Ok(count) => {
                            self.outgoing_used += count;
                            break;
                        }
                        Err(EncodeError::InsufficientSize(size)) => {
                            self.outgoing.resize(self.outgoing_used + size.required_size, 0);
                        }
                        Err(e) => return Err(Error::Io(format!("TLS: {e}"))),
                    }
                },
                // They go first thing next time round, once what was read has been discarded.
                ConnectionState::TransmitTlsData(transmit) => transmit.done(),
                ConnectionState::BlockedHandshake => need_more = true,
                ConnectionState::WriteTraffic(mut writer) => match goal {
                    Goal::Handshake => done = true,
                    Goal::Read => need_more = true,
                    Goal::Write(bytes) => {
                        let count = loop {
                            match writer.encrypt(bytes, &mut self.outgoing) {
                                Ok(count) => break count,
                                Err(EncryptError::InsufficientSize(size)) => self.outgoing.resize(size.required_size, 0),
                                Err(e) => return Err(Error::Io(format!("TLS: {e}"))),
                            }
                        };
                        self.outgoing_used = count;
                        done = true;
                    }
                },
                ConnectionState::PeerClosed | ConnectionState::Closed => {
                    self.closed = true;
                    if !matches!(goal, Goal::Read) {
                        return Err(Error::Io(String::from("TLS: the peer closed the connection")));
                    }
                    done = true;
                }
                // Not asked for.
                ConnectionState::ReadEarlyData(_) => return Err(Error::Io(String::from("TLS: unexpected early data"))),
                _ => return Err(Error::Io(String::from("TLS: unexpected state"))),
            }
            if discard != 0 {
                self.incoming.copy_within(discard..self.incoming_used, 0);
                self.incoming_used -= discard;
            }
            if done {
                // What was encrypted has been accepted. If it can't go now, it goes before the next thing does.
                return match self.flush(timeout) {
                    Err(Error::WouldBlock) => Ok(()),
                    result => result,
                };
            }
            if need_more {
                if self.incoming_used == self.incoming.len() {
                    return Err(Error::Io(String::from("TLS: record too long")));
                }
                let end = (self.incoming_used + READ_SIZE).min(self.incoming.len());
                let count = self.inner.read(&mut self.incoming[self.incoming_used..end], timeout)?;
                if count == 0 {
                    return Err(Error::Io(String::from("TLS: the connection ended early")));
                }
                self.incoming_used += count;
            }
        }
    }
}

impl<T: Transport> Transport for TlsStream<T> {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        self.finish_handshake(timeout)?;
        while self.plain_at == self.plain.len() {
            self.plain.clear();
            self.plain_at = 0;
            if self.closed {
                return Ok(0);
            }
            self.pump(&mut Goal::Read, timeout)?;
        }
        let count = buffer.len().min(self.plain.len() - self.plain_at);
        buffer[..count].copy_from_slice(&self.plain[self.plain_at..self.plain_at + count]);
        self.plain_at += count;
        Ok(count)
    }
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
        self.finish_handshake(timeout)?;
        self.pump(&mut Goal::Write(bytes), timeout)?;
        Ok(bytes.len())
    }
    #[cfg(feature = "native")]
    fn waiting_on(&self) -> Option<oscar_http::native::WaitingOn<'_>> {
        self.inner.waiting_on()
    }
}

/// Either a plain connection or a TLS one.
#[derive(Clone)]
pub enum MaybeTls<C> {
    Plain(C),
    Tls(TlsConnector<C>),
}

pub enum MaybeTlsStream<T> {
    Plain(T),
    Tls(Box<TlsStream<T>>),
}

impl<C: Connector> Connector for MaybeTls<C> {
    type Stream = MaybeTlsStream<C::Stream>;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        match self {
            MaybeTls::Plain(inner) => inner.connect(address, timeout).map(MaybeTlsStream::Plain),
            MaybeTls::Tls(inner) => inner.connect(address, timeout).map(|stream| MaybeTlsStream::Tls(Box::new(stream))),
        }
    }
    fn begin(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        match self {
            MaybeTls::Plain(inner) => inner.begin(address, timeout).map(MaybeTlsStream::Plain),
            MaybeTls::Tls(inner) => inner.begin(address, timeout).map(|stream| MaybeTlsStream::Tls(Box::new(stream))),
        }
    }
}

impl<T: Transport> Transport for MaybeTlsStream<T> {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        match self {
            MaybeTlsStream::Plain(inner) => inner.read(buffer, timeout),
            MaybeTlsStream::Tls(inner) => inner.read(buffer, timeout),
        }
    }
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
        match self {
            MaybeTlsStream::Plain(inner) => inner.write(bytes, timeout),
            MaybeTlsStream::Tls(inner) => inner.write(bytes, timeout),
        }
    }
    fn write_all(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), Error> {
        match self {
            MaybeTlsStream::Plain(inner) => inner.write_all(bytes, timeout),
            MaybeTlsStream::Tls(inner) => inner.write_all(bytes, timeout),
        }
    }
    #[cfg(feature = "native")]
    fn waiting_on(&self) -> Option<oscar_http::native::WaitingOn<'_>> {
        match self {
            MaybeTlsStream::Plain(inner) => inner.waiting_on(),
            MaybeTlsStream::Tls(inner) => inner.waiting_on(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_http::socks::Socks5;
    use rcgen::{CertificateParams, DistinguishedName, IsCa, KeyPair, date_time_ymd};
    use rustls::pki_types::PrivateKeyDer;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        sync::Mutex,
        thread,
    };

    const TIMEOUT: Duration = Duration::from_secs(5);
    const JUNE_2030: u64 = 1_908_000_000;

    /// TCP from std, for this test only.
    #[derive(Clone)]
    struct Tcp;
    struct TcpTransport(TcpStream);
    impl Transport for TcpTransport {
        fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
            if timeout.is_zero() {
                self.0.set_nonblocking(true).unwrap();
                let result = Read::read(&mut self.0, buffer);
                self.0.set_nonblocking(false).unwrap();
                return result.map_err(|e| match e.kind() {
                    std::io::ErrorKind::WouldBlock => Error::WouldBlock,
                    _ => Error::Io(e.to_string()),
                });
            }
            self.0.set_read_timeout(Some(timeout)).unwrap();
            Read::read(&mut self.0, buffer).map_err(|e| Error::Io(e.to_string()))
        }
        fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
            if timeout.is_zero() {
                self.0.set_nonblocking(true).unwrap();
                let result = Write::write(&mut self.0, bytes);
                self.0.set_nonblocking(false).unwrap();
                return result.map_err(|e| match e.kind() {
                    std::io::ErrorKind::WouldBlock => Error::WouldBlock,
                    _ => Error::Io(e.to_string()),
                });
            }
            Write::write(&mut self.0, bytes).map_err(|e| Error::Io(e.to_string()))
        }
    }
    impl Connector for Tcp {
        type Stream = TcpTransport;
        fn connect(&mut self, address: &str, _: Duration) -> Result<TcpTransport, Error> {
            let port = address.rsplit_once(':').unwrap().1;
            TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap()))
                .map(TcpTransport)
                .map_err(|e| Error::Connect(e.to_string()))
        }
    }

    struct Authority {
        certificate: rcgen::Certificate,
        key: KeyPair,
    }
    fn authority() -> Authority {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name = DistinguishedName::new();
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2040, 1, 1);
        let key = KeyPair::generate().unwrap();
        Authority { certificate: params.self_signed(&key).unwrap(), key }
    }

    /// A server for `name`, signed by `authority`, valid until the year `until`. It reads a line, and sends it back
    /// with `tail` after it, then what `finish` does.
    fn serve(authority: &Authority, name: &str, until: i32, tail: Vec<u8>, close_notify: bool) -> (String, thread::JoinHandle<bool>) {
        let mut params = CertificateParams::new(vec![name.to_string()]).unwrap();
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(until, 1, 1);
        let key = KeyPair::generate().unwrap();
        let certificate = params.signed_by(&key, &authority.certificate, &authority.key).unwrap();
        let chain = vec![certificate.der().clone()];
        let private = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, private)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("{name}:{}", listener.local_addr().unwrap().port());
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut connection = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let mut stream = rustls::Stream::new(&mut connection, &mut socket);
            let mut line = [0; 5];
            if stream.read_exact(&mut line).is_err() {
                return false;
            }
            stream.write_all(&line).unwrap();
            stream.write_all(&tail).unwrap();
            stream.flush().unwrap();
            if close_notify {
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
            true
        });
        (address, server)
    }

    fn client(authority: &Authority, now: fn() -> Option<u64>) -> TlsConnector<Tcp> {
        let roots = authority.certificate.pem();
        TlsConnector { inner: Tcp, config: config(roots.as_bytes(), now).unwrap(), peer: None }
    }
    fn june_2030() -> Option<u64> {
        Some(JUNE_2030)
    }
    fn no_clock() -> Option<u64> {
        None
    }

    fn read_all(stream: &mut impl Transport) -> Result<Vec<u8>, Error> {
        let mut all = Vec::new();
        let mut piece = [0; 4096];
        loop {
            let count = stream.read(&mut piece, TIMEOUT)?;
            if count == 0 {
                return Ok(all);
            }
            all.extend_from_slice(&piece[..count]);
        }
    }

    #[test]
    fn data_crosses_both_ways_including_more_than_a_record() {
        let authority = authority();
        let tail = vec![7; 100_000];
        let (address, server) = serve(&authority, "good.test", 2035, tail.clone(), true);
        let mut stream = client(&authority, june_2030).connect(&address, TIMEOUT).unwrap();
        stream.write_all(b"hello", TIMEOUT).unwrap();
        let all = read_all(&mut stream).unwrap();
        assert_eq!(&all[..5], b"hello");
        assert_eq!(&all[5..], &tail[..]);
        assert!(server.join().unwrap());
    }

    /// Calls `step` until it doesn't have to wait.
    fn patiently<R>(mut step: impl FnMut() -> Result<R, Error>) -> Result<R, Error> {
        loop {
            match step() {
                Err(Error::WouldBlock) => thread::sleep(Duration::from_millis(1)),
                result => return result,
            }
        }
    }

    #[test]
    fn the_handshake_and_data_go_on_without_waiting() {
        let authority = authority();
        let tail = vec![7; 100_000];
        let (address, server) = serve(&authority, "good.test", 2035, tail.clone(), true);
        let mut stream = client(&authority, june_2030).begin(&address, TIMEOUT).unwrap();
        assert!(stream.handshake.is_some());
        patiently(|| stream.write(b"hello", Duration::ZERO)).unwrap();
        let mut all = Vec::new();
        let mut piece = [0; 4096];
        loop {
            let count = patiently(|| stream.read(&mut piece, Duration::ZERO)).unwrap();
            if count == 0 {
                break;
            }
            all.extend_from_slice(&piece[..count]);
        }
        assert_eq!(&all[..5], b"hello");
        assert_eq!(&all[5..], &tail[..]);
        assert!(server.join().unwrap());
    }

    #[test]
    fn a_handshake_that_fails_without_waiting_means_no_connection() {
        let (ours, theirs) = (authority(), authority());
        let (address, _server) = serve(&theirs, "good.test", 2035, vec![], true);
        let mut stream = client(&ours, june_2030).begin(&address, TIMEOUT).unwrap();
        match patiently(|| stream.write(b"hello", Duration::ZERO)) {
            Err(Error::Connect(why)) => assert!(why.contains("certificate"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_connection_cut_without_close_notify_is_an_error() {
        let authority = authority();
        let (address, server) = serve(&authority, "good.test", 2035, vec![1; 10], false);
        let mut stream = client(&authority, june_2030).connect(&address, TIMEOUT).unwrap();
        stream.write_all(b"hello", TIMEOUT).unwrap();
        assert!(server.join().unwrap());
        assert!(matches!(read_all(&mut stream), Err(Error::Io(_))));
    }

    fn refused(connector: &mut TlsConnector<Tcp>, address: &str) -> String {
        match connector.connect(address, TIMEOUT) {
            Err(Error::Connect(why)) => why,
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("connected"),
        }
    }

    #[test]
    fn another_authority_is_refused() {
        let (ours, theirs) = (authority(), authority());
        let (address, _server) = serve(&theirs, "good.test", 2035, vec![], true);
        assert!(refused(&mut client(&ours, june_2030), &address).contains("certificate"));
    }

    #[test]
    fn another_name_is_refused() {
        let authority = authority();
        let (address, _server) = serve(&authority, "good.test", 2035, vec![], true);
        let port = address.rsplit_once(':').unwrap().1;
        let why = refused(&mut client(&authority, june_2030), &format!("other.test:{port}"));
        assert!(why.contains("certificate") || why.contains("name"), "{why}");
    }

    #[test]
    fn an_expired_certificate_is_refused() {
        let authority = authority();
        let (address, _server) = serve(&authority, "good.test", 2025, vec![], true);
        assert!(refused(&mut client(&authority, june_2030), &address).contains("certificate"));
    }

    #[test]
    fn with_no_clock_nothing_is_trusted() {
        let authority = authority();
        let (address, _server) = serve(&authority, "good.test", 2035, vec![], true);
        refused(&mut client(&authority, no_clock), &address);
    }

    #[test]
    fn a_peer_still_has_to_prove_the_name() {
        let authority = authority();
        let (address, server) = serve(&authority, "good.test", 2035, vec![], true);
        let mut connector = client(&authority, june_2030);
        connector.peer = Some(address);
        let mut stream = connector.connect("good.test:1", TIMEOUT).unwrap();
        stream.write_all(b"hello", TIMEOUT).unwrap();
        assert_eq!(read_all(&mut stream).unwrap(), b"hello");
        assert!(server.join().unwrap());
        let (address, _server) = serve(&authority, "other.test", 2035, vec![], true);
        let mut connector = client(&authority, june_2030);
        connector.peer = Some(address);
        assert!(refused(&mut connector, "good.test:1").contains("certificate"));
    }

    #[test]
    fn roots_must_be_certificates() {
        assert!(config(b"", june_2030).is_err());
        assert!(config(b"not a certificate", june_2030).is_err());
    }

    /// The one bundle every image's apps trust (desktop/resources/ca/roots.pem), whole.
    #[test]
    fn the_shared_roots_load() {
        let roots = include_bytes!("../../resources/ca/roots.pem");
        assert!(config(roots, june_2030).is_ok());
    }

    /// A proxy that connects to the port it's asked for, whatever the name, and says what name that was.
    fn socks_proxy() -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let proxy = thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut head = [0; 3];
            client.read_exact(&mut head).unwrap();
            Write::write_all(&mut client, &[5, 0]).unwrap();
            let mut request = [0; 5];
            client.read_exact(&mut request).unwrap();
            let mut name = vec![0; request[4] as usize + 2];
            client.read_exact(&mut name).unwrap();
            let port = u16::from_be_bytes([name[name.len() - 2], name[name.len() - 1]]);
            let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
            Write::write_all(&mut client, &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            let (mut up_from, mut up_to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            thread::spawn(move || {
                let _ = std::io::copy(&mut up_from, &mut up_to);
                let _ = up_to.shutdown(std::net::Shutdown::Write);
            });
            let _ = std::io::copy(&mut server, &mut client);
            name.truncate(name.len() - 2);
            String::from_utf8(name).unwrap()
        });
        (address, proxy)
    }

    /// As on a tailnet: through the proxy to one name, with the server having to prove it is another.
    #[test]
    fn a_proxy_carries_tls_and_doesn_t_change_who_must_prove_what() {
        let authority = authority();
        let (address, server) = serve(&authority, "good.test", 2035, Vec::new(), true);
        let port = address.rsplit_once(':').unwrap().1;
        let (proxy, seen) = socks_proxy();
        let mut connector = TlsConnector {
            inner: Socks5 { inner: Tcp, proxy: Some(proxy) },
            config: client(&authority, june_2030).config,
            peer: Some(format!("far.test:{port}")),
        };
        let mut stream = connector.connect("good.test:443", TIMEOUT).unwrap();
        stream.write_all(b"hello", TIMEOUT).unwrap();
        assert_eq!(read_all(&mut stream).unwrap(), b"hello");
        assert_eq!(seen.join().unwrap(), "far.test");
        let _ = server.join();

        let (address, server) = serve(&authority, "other.test", 2035, Vec::new(), true);
        let port = address.rsplit_once(':').unwrap().1;
        let (proxy, seen) = socks_proxy();
        let mut connector = TlsConnector {
            inner: Socks5 { inner: Tcp, proxy: Some(proxy) },
            config: client(&authority, june_2030).config,
            peer: Some(format!("far.test:{port}")),
        };
        assert!(connector.connect("good.test:443", TIMEOUT).is_err());
        let _ = server.join();
        let _ = seen.join();
    }

    /// Bytes tampered with on the wire end the connection, instead of arriving.
    #[test]
    fn a_tampered_record_is_refused() {
        let authority = authority();
        let (address, server) = serve(&authority, "good.test", 2035, vec![1; 2000], true);
        let port: u16 = address.rsplit_once(':').unwrap().1.parse().unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let front = format!("good.test:{}", proxy.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(0usize));
        let total = seen.clone();
        thread::spawn(move || {
            let (mut client_side, _) = proxy.accept().unwrap();
            let mut server_side = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let (mut up_from, mut up_to) = (client_side.try_clone().unwrap(), server_side.try_clone().unwrap());
            thread::spawn(move || {
                let _ = std::io::copy(&mut up_from, &mut up_to);
            });
            let mut piece = [0; 65536];
            loop {
                let Ok(count) = Read::read(&mut server_side, &mut piece) else { return };
                if count == 0 {
                    return;
                }
                let mut so_far = total.lock().unwrap();
                *so_far += count;
                // Past the handshake, flip a bit of the data.
                if *so_far > 2000 {
                    piece[count / 2] ^= 1;
                }
                drop(so_far);
                if Write::write_all(&mut client_side, &piece[..count]).is_err() {
                    return;
                }
            }
        });
        let result = client(&authority, june_2030).connect(&front, TIMEOUT).and_then(|mut stream| {
            stream.write_all(b"hello", TIMEOUT)?;
            read_all(&mut stream)
        });
        assert!(result.is_err(), "{result:?}");
        assert!(*seen.lock().unwrap() > 0);
        let _ = server.join();
    }
}
