//! Connections through a SOCKS5 proxy (RFC 1928), as `tailscaled` offers one on this machine: no sign-in, and names
//! resolved at the proxy, so a tailnet's names work with no resolver here.
use crate::{Connector, Error, Transport};
use alloc::{format, string::String, vec, vec::Vec};
use core::time::Duration;

const VERSION: u8 = 5;
const NO_AUTHENTICATION: u8 = 0;
const CONNECT: u8 = 1;
const IPV4: u8 = 1;
const NAME: u8 = 3;
const IPV6: u8 = 4;
/// A reply is at most this: four bytes, a name's length and 255 of it, and a port.
const MOST_REPLY: usize = 4 + 1 + 255 + 2;
const METHOD_REPLY: usize = 2;
const REQUEST_REPLY_HEAD: usize = 4;

/// Connections to `HOST:PORT` through `inner`, by way of the proxy at `proxy`, or straight there without one.
#[derive(Clone, Debug)]
pub struct Socks5<C> {
    pub inner: C,
    pub proxy: Option<String>,
}

impl<C: Connector> Connector for Socks5<C> {
    type Stream = Socks5Stream<C::Stream>;
    fn connect(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        let Some(proxy) = &self.proxy else {
            return Ok(Socks5Stream { inner: self.inner.connect(address, timeout)?, handshake: None });
        };
        let request = Handshake::new(address)?;
        let mut stream = Socks5Stream { inner: self.inner.connect(proxy, timeout)?, handshake: Some(request) };
        stream.settle(timeout)?;
        Ok(stream)
    }
    fn begin(&mut self, address: &str, timeout: Duration) -> Result<Self::Stream, Error> {
        let Some(proxy) = &self.proxy else {
            return Ok(Socks5Stream { inner: self.inner.begin(address, timeout)?, handshake: None });
        };
        let request = Handshake::new(address)?;
        Ok(Socks5Stream { inner: self.inner.begin(proxy, timeout)?, handshake: Some(request) })
    }
}

/// How far a proxy has got.
enum Step {
    /// Waiting to hear it takes no sign-in.
    Method,
    /// Waiting for the head of its answer to the request.
    Head,
    /// Waiting for the rest of that answer, which is what's connected. Nothing past it is read.
    Bound,
}

struct Handshake {
    address: String,
    step: Step,
    /// What's to send, and how much of it has gone.
    out: Vec<u8>,
    sent: usize,
    /// The request, once the proxy has said it takes no sign-in.
    request: Vec<u8>,
    reply: [u8; MOST_REPLY],
    got: usize,
    wanted: usize,
}

impl Handshake {
    fn new(address: &str) -> Result<Self, Error> {
        let failed = |why: &str| Error::Connect(format!("can't connect to {address}: {why}"));
        let (host, port) = address.rsplit_once(':').ok_or(failed("no port"))?;
        let port: u16 = port.parse().map_err(|_| failed("bad port"))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let length = u8::try_from(host.len()).map_err(|_| failed("the name is too long"))?;
        let mut request = vec![VERSION, CONNECT, 0, NAME, length];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&port.to_be_bytes());
        Ok(Self {
            address: String::from(address),
            step: Step::Method,
            out: vec![VERSION, 1, NO_AUTHENTICATION],
            sent: 0,
            request,
            reply: [0; MOST_REPLY],
            got: 0,
            wanted: METHOD_REPLY,
        })
    }

    fn failed(&self, why: &str) -> Error {
        Error::Connect(format!("can't connect to {} through the proxy: {why}", self.address))
    }

    /// Goes on with what has arrived. False once it's over.
    fn advance(&mut self) -> Result<bool, Error> {
        match self.step {
            Step::Method => {
                if self.reply[0] != VERSION || self.reply[1] != NO_AUTHENTICATION {
                    return Err(self.failed("it wants a sign-in"));
                }
                self.out = core::mem::take(&mut self.request);
                self.sent = 0;
                self.got = 0;
                self.wanted = REQUEST_REPLY_HEAD;
                self.step = Step::Head;
            }
            Step::Head => {
                if self.reply[0] != VERSION {
                    return Err(self.failed("it isn't SOCKS5"));
                }
                if self.reply[1] != 0 {
                    return Err(self.failed(refusal(self.reply[1])));
                }
                self.wanted = REQUEST_REPLY_HEAD
                    + 2
                    + match self.reply[3] {
                        IPV4 => 4,
                        IPV6 => 16,
                        // One more byte says how long a name is, so read that and come back.
                        NAME => 1,
                        _ => return Err(self.failed("it answered with an unknown kind of address")),
                    };
                self.step = Step::Bound;
            }
            Step::Bound => {
                if self.reply[3] == NAME && self.wanted == REQUEST_REPLY_HEAD + 3 {
                    self.wanted += self.reply[REQUEST_REPLY_HEAD] as usize;
                    if self.got < self.wanted {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn refusal(code: u8) -> &'static str {
    match code {
        1 => "it failed",
        2 => "it isn't allowed",
        3 => "the network is unreachable",
        4 => "the host is unreachable",
        5 => "the connection was refused",
        6 => "the connection timed out",
        7 => "it can't make that kind of connection",
        8 => "it can't reach that kind of address",
        _ => "it said no",
    }
}

/// A connection through a proxy, or one on its way there. See [`Transport`] for what a zero timeout does.
pub struct Socks5Stream<T> {
    inner: T,
    handshake: Option<Handshake>,
}

impl<T: Transport> Socks5Stream<T> {
    /// Takes the handshake as far as it goes. `WouldBlock` loses nothing: it's for calling again.
    fn settle(&mut self, timeout: Duration) -> Result<(), Error> {
        while let Some(handshake) = &mut self.handshake {
            if handshake.sent < handshake.out.len() {
                match self.inner.write(&handshake.out[handshake.sent..], timeout) {
                    Ok(count) => handshake.sent += count,
                    Err(Error::WouldBlock) => return Err(Error::WouldBlock),
                    Err(Error::Connect(why)) => return Err(Error::Connect(why)),
                    Err(e) => return Err(handshake.failed(&format!("{e}"))),
                }
                continue;
            }
            if handshake.got < handshake.wanted {
                let (got, wanted) = (handshake.got, handshake.wanted);
                match self.inner.read(&mut handshake.reply[got..wanted], timeout) {
                    Ok(0) => return Err(handshake.failed("it hung up")),
                    Ok(count) => handshake.got += count,
                    Err(Error::WouldBlock) => return Err(Error::WouldBlock),
                    Err(Error::Connect(why)) => return Err(Error::Connect(why)),
                    Err(e) => return Err(handshake.failed(&format!("{e}"))),
                }
                continue;
            }
            if !handshake.advance()? {
                self.handshake = None;
            }
        }
        Ok(())
    }
}

impl<T: Transport> Transport for Socks5Stream<T> {
    fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        self.settle(timeout)?;
        self.inner.read(buffer, timeout)
    }
    fn write(&mut self, bytes: &[u8], timeout: Duration) -> Result<usize, Error> {
        self.settle(timeout)?;
        self.inner.write(bytes, timeout)
    }
    #[cfg(feature = "native")]
    fn waiting_on(&self) -> Option<crate::native::WaitingOn<'_>> {
        self.inner.waiting_on()
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::host::HostNetwork;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        string::ToString,
        thread,
        vec::Vec,
    };

    const LONG: Duration = Duration::from_secs(10);

    /// A proxy that takes one connection: what it's asked for comes back on the channel, and `then` does the rest.
    fn proxy(then: impl FnOnce(TcpStream) + Send + 'static) -> (String, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            Write::write_all(&mut stream, &[5, 0]).unwrap();
            let mut head = [0; 5];
            stream.read_exact(&mut head).unwrap();
            assert_eq!(&head[..4], &[5, 1, 0, 3]);
            let mut request = vec![0; head[4] as usize + 2];
            stream.read_exact(&mut request).unwrap();
            then(stream);
            request
        });
        (address, server)
    }

    fn echo(mut stream: TcpStream) {
        let mut byte = [0];
        while Read::read(&mut stream, &mut byte).unwrap_or(0) == 1 {
            Write::write_all(&mut stream, &byte).unwrap();
        }
    }

    fn through(proxy: String) -> Socks5<HostNetwork> {
        Socks5 { inner: HostNetwork, proxy: Some(proxy) }
    }

    fn asked(name: &str, port: u16) -> Vec<u8> {
        let mut bytes = name.as_bytes().to_vec();
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes
    }

    #[test]
    fn asks_for_the_name_and_carries_bytes() {
        let (address, server) = proxy(|mut stream| {
            Write::write_all(&mut stream, &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            echo(stream);
        });
        let mut stream = through(address).connect("webb3.example:443", LONG).unwrap();
        stream.write_all(b"ping", LONG).unwrap();
        let mut back = [0; 4];
        let mut got = 0;
        while got < 4 {
            got += stream.read(&mut back[got..], LONG).unwrap();
        }
        assert_eq!(&back, b"ping");
        drop(stream);
        assert_eq!(server.join().unwrap(), asked("webb3.example", 443));
    }

    #[test]
    fn keeps_what_comes_right_after_the_answer() {
        // A name in the answer, a byte at a time, and then the far end's first words at once.
        let (address, server) = proxy(|mut stream| {
            let mut answer = vec![5, 0, 0, 3, 4];
            answer.extend_from_slice(b"name");
            answer.extend_from_slice(&[0, 80]);
            for byte in answer {
                Write::write_all(&mut stream, &[byte]).unwrap();
                stream.flush().unwrap();
                thread::sleep(Duration::from_millis(2));
            }
            Write::write_all(&mut stream, b"hello").unwrap();
        });
        let mut stream = through(address).connect("a.example:80", LONG).unwrap();
        let mut words = [0; 5];
        let mut got = 0;
        while got < 5 {
            got += stream.read(&mut words[got..], LONG).unwrap();
        }
        assert_eq!(&words, b"hello");
        server.join().unwrap();
    }

    #[test]
    fn goes_on_without_waiting() {
        let (address, server) = proxy(|mut stream| {
            thread::sleep(Duration::from_millis(50));
            Write::write_all(&mut stream, &[5, 0, 0, 4]).unwrap();
            thread::sleep(Duration::from_millis(50));
            Write::write_all(&mut stream, &[0; 18]).unwrap();
            echo(stream);
        });
        let mut stream = through(address).begin("b.example:80", LONG).unwrap();
        let mut blocked = 0;
        loop {
            match stream.write(b"x", Duration::ZERO) {
                Ok(1) => break,
                Err(Error::WouldBlock) => {
                    blocked += 1;
                    thread::sleep(Duration::from_millis(1));
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(blocked > 0, "it waited");
        let mut byte = [0];
        loop {
            match stream.read(&mut byte, Duration::ZERO) {
                Ok(1) => break,
                Err(Error::WouldBlock) => thread::sleep(Duration::from_millis(1)),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(&byte, b"x");
        drop(stream);
        server.join().unwrap();
    }

    #[test]
    fn says_why_a_proxy_refused() {
        let (address, server) = proxy(|mut stream| Write::write_all(&mut stream, &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap());
        let Err(Error::Connect(why)) = through(address).connect("c.example:80", LONG) else { panic!("connected") };
        assert!(why.contains("c.example:80") && why.contains("refused"), "{why}");
        server.join().unwrap();
    }

    #[test]
    fn a_proxy_hanging_up_is_a_failure_to_connect() {
        let (address, server) = proxy(drop);
        let Err(Error::Connect(why)) = through(address).connect("d.example:80", LONG) else { panic!("connected") };
        assert!(why.contains("hung up"), "{why}");
        server.join().unwrap();
    }

    #[test]
    fn won_t_sign_in() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).unwrap();
            Write::write_all(&mut stream, &[5, 0xff]).unwrap();
        });
        let Err(Error::Connect(why)) = through(address).connect("e.example:80", LONG) else { panic!("connected") };
        assert!(why.contains("sign-in"), "{why}");
        server.join().unwrap();
    }

    #[test]
    fn asks_for_bare_addresses_by_name_too() {
        let (address, server) = proxy(|mut stream| Write::write_all(&mut stream, &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap());
        through(address).connect("[fd7a::1]:22", LONG).map(drop).unwrap();
        assert_eq!(server.join().unwrap(), asked("fd7a::1", 22));
    }

    #[test]
    fn a_bad_address_goes_nowhere() {
        let mut connector = through(String::from("127.0.0.1:1"));
        let long = format!("{}:80", "a".repeat(256));
        for address in ["noport", "bad:port", long.as_str()] {
            assert!(matches!(connector.begin(address, LONG), Err(Error::Connect(_))), "{address}");
        }
    }

    #[test]
    fn with_no_proxy_it_goes_straight_there() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || echo(listener.accept().unwrap().0));
        let mut stream = Socks5 { inner: HostNetwork, proxy: None }.connect(&address, LONG).unwrap();
        stream.write_all(b"z", LONG).unwrap();
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte, LONG).unwrap(), 1);
        assert_eq!(&byte, b"z");
        drop(stream);
        server.join().unwrap();
    }
}
