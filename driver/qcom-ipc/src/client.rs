//! The QRTR endpoint the router's owner serves to other processes: a client opens a port bound to a service the
//! remote processor announced, sends datagrams on it and receives what the service sends back. The modem service
//! owns the modem's router; the Wi-Fi service is its client for WLFW (service 0x45), and a location or audio
//! service could be one too. The client never sees a GLINK frame, a QRTR header or another client's port.
//!
//! Messages on the client's channel, all little-endian, kind first (u32):
//!
//! | kind | direction | rest |
//! |---|---|---|
//! | `HELLO` 0x10 | to client, first on every connection | generation u64 |
//! | `OPEN` 1 | to owner | tag u32, service u32 |
//! | `OPENED` 0x11 | to client | tag u32, port u32, version u32 (the service's QMI version) |
//! | `REFUSED` 0x12 | to client | tag u32, reason u32 ([`Reason`]) |
//! | `SEND` 2 | to owner | port u32, then the datagram (1..=4096 bytes) |
//! | `DATAGRAM` 0x13 | to client | port u32, then the datagram |
//! | `CLOSE` 3 | to owner | port u32 |
//! | `LOST` 0x14 | to client | port u32: the service went away; the port is closed |
//! | `FAILED` 0x15 | to client | port u32, reason u32: a SEND was not taken |
//!
//! A new `HELLO` generation means a new run of the owner: every port the client held is gone, as after `LOST`
//! (unified-architecture §2.6, "Clients reconnect"). The owner answers `confirm_rx` and flow control itself.
use crate::{Error, Result, le32, le64, router::DATAGRAM_MAX};
use alloc::vec::Vec;

pub const OPEN: u32 = 1;
pub const SEND: u32 = 2;
pub const CLOSE: u32 = 3;
pub const HELLO: u32 = 0x10;
pub const OPENED: u32 = 0x11;
pub const REFUSED: u32 = 0x12;
pub const DATAGRAM: u32 = 0x13;
pub const LOST: u32 = 0x14;
pub const FAILED: u32 = 0x15;
/// The longest message either side sends: a datagram and its 8-byte header.
pub const MESSAGE_MAX: usize = 8 + DATAGRAM_MAX;
/// Ports one client may hold at once.
pub const CLIENT_PORTS: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// The service hasn't been announced (yet, or since the remote restarted).
    NotAnnounced = 1,
    /// This client, or the router, holds as many ports as it may.
    NoPorts = 2,
    /// The link isn't up, or is full for now; try again later.
    Busy = 3,
    /// The link failed. The owner will not serve it again this run.
    Failed = 4,
    /// Not a port this client holds, or a malformed message.
    Refused = 5,
}
impl Reason {
    fn of(e: Error) -> Self {
        match e {
            Error::Missing => Self::NotAnnounced,
            Error::Busy => Self::Busy,
            Error::Uncertain => Self::Failed,
            _ => Self::Refused,
        }
    }
    fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::NotAnnounced,
            2 => Self::NoPorts,
            3 => Self::Busy,
            4 => Self::Failed,
            5 => Self::Refused,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request<'a> {
    Open { tag: u32, service: u32 },
    Send { port: u32, body: &'a [u8] },
    Close { port: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reply<'a> {
    Hello { generation: u64 },
    Opened { tag: u32, port: u32, version: u32 },
    Refused { tag: u32, reason: Reason },
    Datagram { port: u32, body: &'a [u8] },
    Lost { port: u32 },
    Failed { port: u32, reason: Reason },
}

fn words(kind: u32, rest: &[u32], tail: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + rest.len() * 4 + tail.len());
    b.extend_from_slice(&kind.to_le_bytes());
    for w in rest {
        b.extend_from_slice(&w.to_le_bytes());
    }
    b.extend_from_slice(tail);
    b
}
fn word(b: &[u8], n: usize) -> Result<u32> {
    le32(b.get(n * 4..n * 4 + 4).ok_or(Error::Length)?)
}
fn exact(b: &[u8], words: usize) -> Result<()> {
    if b.len() != words * 4 { Err(Error::Length) } else { Ok(()) }
}
fn datagram(b: &[u8]) -> Result<&[u8]> {
    let body = &b[8..];
    if body.is_empty() || body.len() > DATAGRAM_MAX { Err(Error::Length) } else { Ok(body) }
}

impl<'a> Request<'a> {
    pub fn encode(self) -> Result<Vec<u8>> {
        Ok(match self {
            Self::Open { tag, service } => words(OPEN, &[tag, service], &[]),
            Self::Send { port, body } => {
                if body.is_empty() || body.len() > DATAGRAM_MAX {
                    return Err(Error::Length);
                }
                words(SEND, &[port], body)
            }
            Self::Close { port } => words(CLOSE, &[port], &[]),
        })
    }
    pub fn parse(b: &'a [u8]) -> Result<Self> {
        match word(b, 0)? {
            OPEN => exact(b, 3).and(Ok(Self::Open { tag: word(b, 1)?, service: word(b, 2)? })),
            SEND => Ok(Self::Send { port: word(b, 1)?, body: datagram(b)? }),
            CLOSE => exact(b, 2).and(Ok(Self::Close { port: word(b, 1)? })),
            _ => Err(Error::Unsupported),
        }
    }
}

impl<'a> Reply<'a> {
    pub fn encode(self) -> Result<Vec<u8>> {
        Ok(match self {
            Self::Hello { generation } => {
                let mut b = words(HELLO, &[], &[]);
                b.extend_from_slice(&generation.to_le_bytes());
                b
            }
            Self::Opened { tag, port, version } => words(OPENED, &[tag, port, version], &[]),
            Self::Refused { tag, reason } => words(REFUSED, &[tag, reason as u32], &[]),
            Self::Datagram { port, body } => {
                if body.is_empty() || body.len() > DATAGRAM_MAX {
                    return Err(Error::Length);
                }
                words(DATAGRAM, &[port], body)
            }
            Self::Lost { port } => words(LOST, &[port], &[]),
            Self::Failed { port, reason } => words(FAILED, &[port, reason as u32], &[]),
        })
    }
    pub fn parse(b: &'a [u8]) -> Result<Self> {
        let reason = |v| Reason::from_u32(v).ok_or(Error::Malformed);
        match word(b, 0)? {
            HELLO => {
                if b.len() != 12 {
                    return Err(Error::Length);
                }
                Ok(Self::Hello { generation: le64(&b[4..12])? })
            }
            OPENED => exact(b, 4).and(Ok(Self::Opened { tag: word(b, 1)?, port: word(b, 2)?, version: word(b, 3)? })),
            REFUSED => exact(b, 3).and(Ok(Self::Refused { tag: word(b, 1)?, reason: reason(word(b, 2)?)? })),
            DATAGRAM => Ok(Self::Datagram { port: word(b, 1)?, body: datagram(b)? }),
            LOST => exact(b, 2).and(Ok(Self::Lost { port: word(b, 1)? })),
            FAILED => exact(b, 3).and(Ok(Self::Failed { port: word(b, 1)?, reason: reason(word(b, 2)?)? })),
            _ => Err(Error::Unsupported),
        }
    }
}

/// The owner's router, as the endpoint uses it. The modem link (`wcn3990::discovery::firmware`) implements it.
pub trait Ports {
    /// A port bound to `service`; `Missing` while it isn't announced.
    fn open(&mut self, service: u32) -> Result<u32>;
    /// The QMI version the service announced (the low byte of its instance).
    fn version(&self, service: u32) -> Option<u32>;
    /// Queue one datagram from `port` to its service.
    fn send(&mut self, port: u32, body: &[u8]) -> Result<()>;
    /// The oldest datagram for `port`.
    fn receive(&mut self, port: u32) -> Result<Option<Vec<u8>>>;
    fn close(&mut self, port: u32) -> Result<()>;
    /// Whether `port`'s service is still announced.
    fn bound(&self, port: u32) -> bool;
}

/// One connected client and the ports it holds.
struct Client {
    id: u64,
    ports: Vec<u32>,
}

/// The owner's side: who holds which port, and what each client is told.
#[derive(Default)]
pub struct Endpoint {
    clients: Vec<Client>,
}

impl Endpoint {
    pub fn new() -> Self {
        Self::default()
    }
    /// A client connected; its first message is this `HELLO`.
    pub fn connect(&mut self, id: u64, generation: u64) -> Result<Vec<u8>> {
        if self.clients.iter().any(|c| c.id == id) {
            return Err(Error::Duplicate);
        }
        self.clients.push(Client { id, ports: Vec::new() });
        Reply::Hello { generation }.encode()
    }
    /// A client went away: its ports are closed.
    pub fn disconnect(&mut self, ports: &mut impl Ports, id: u64) {
        if let Some(i) = self.clients.iter().position(|c| c.id == id) {
            for port in self.clients.remove(i).ports {
                let _ = ports.close(port);
            }
        }
    }
    /// Ports a client holds, for the owner's handoff and diagnostics.
    pub fn held(&self, id: u64) -> &[u32] {
        self.clients.iter().find(|c| c.id == id).map_or(&[], |c| &c.ports)
    }

    /// One message from client `id`; the answer to send back, if any. A message that isn't one is answered with
    /// `Refused`/`Failed`, never by closing the client.
    pub fn request(&mut self, ports: &mut impl Ports, id: u64, message: &[u8]) -> Result<Option<Vec<u8>>> {
        let client = self.clients.iter_mut().find(|c| c.id == id).ok_or(Error::Correlation)?;
        let Ok(request) = Request::parse(message) else {
            return Reply::Failed { port: 0, reason: Reason::Refused }.encode().map(Some);
        };
        let reply = match request {
            Request::Open { tag, service } => {
                if client.ports.len() >= CLIENT_PORTS {
                    Reply::Refused { tag, reason: Reason::NoPorts }
                } else {
                    match ports.open(service) {
                        Ok(port) => {
                            client.ports.push(port);
                            Reply::Opened { tag, port, version: ports.version(service).unwrap_or(0) }
                        }
                        Err(Error::Busy) => Reply::Refused { tag, reason: Reason::NoPorts },
                        Err(e) => Reply::Refused { tag, reason: Reason::of(e) },
                    }
                }
            }
            Request::Send { port, body } => {
                if !client.ports.contains(&port) {
                    Reply::Failed { port, reason: Reason::Refused }
                } else {
                    match ports.send(port, body) {
                        Ok(()) => return Ok(None),
                        Err(e) => Reply::Failed { port, reason: Reason::of(e) },
                    }
                }
            }
            Request::Close { port } => {
                if let Some(i) = client.ports.iter().position(|p| *p == port) {
                    client.ports.remove(i);
                    let _ = ports.close(port);
                }
                return Ok(None);
            }
        };
        reply.encode().map(Some)
    }

    /// What arrived for client `id`'s ports, and `LOST` for any whose service went away (that port is then
    /// closed). At most `limit` messages, so one busy client can't hold up the rest.
    pub fn pump(&mut self, ports: &mut impl Ports, id: u64, limit: usize, out: &mut impl FnMut(Vec<u8>)) -> Result<usize> {
        let client = self.clients.iter_mut().find(|c| c.id == id).ok_or(Error::Correlation)?;
        let mut sent = 0;
        let mut i = 0;
        while i < client.ports.len() && sent < limit {
            let port = client.ports[i];
            while sent < limit {
                match ports.receive(port) {
                    Ok(Some(body)) => {
                        out(Reply::Datagram { port, body: &body }.encode()?);
                        sent += 1;
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            if !ports.bound(port) && sent < limit {
                out(Reply::Lost { port }.encode()?);
                sent += 1;
                let _ = ports.close(port);
                client.ports.remove(i);
                continue;
            }
            i += 1;
        }
        Ok(sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{collections::VecDeque, vec};

    #[derive(Default)]
    struct Fake {
        announced: Vec<u32>,
        open: Vec<(u32, u32)>,
        next: u32,
        sent: Vec<(u32, Vec<u8>)>,
        queued: VecDeque<(u32, Vec<u8>)>,
        limit: usize,
    }
    impl Ports for Fake {
        fn open(&mut self, service: u32) -> Result<u32> {
            if !self.announced.contains(&service) {
                return Err(Error::Missing);
            }
            if self.open.len() >= self.limit {
                return Err(Error::Busy);
            }
            self.next += 1;
            self.open.push((0x1000 + self.next, service));
            Ok(0x1000 + self.next)
        }
        fn version(&self, service: u32) -> Option<u32> {
            self.announced.contains(&service).then_some(1)
        }
        fn send(&mut self, port: u32, body: &[u8]) -> Result<()> {
            self.sent.push((port, body.to_vec()));
            Ok(())
        }
        fn receive(&mut self, port: u32) -> Result<Option<Vec<u8>>> {
            let at = self.queued.iter().position(|(p, _)| *p == port);
            Ok(at.and_then(|i| self.queued.remove(i)).map(|(_, b)| b))
        }
        fn close(&mut self, port: u32) -> Result<()> {
            self.open.retain(|(p, _)| *p != port);
            Ok(())
        }
        fn bound(&self, port: u32) -> bool {
            self.open.iter().any(|(p, s)| *p == port && self.announced.contains(s))
        }
    }

    fn reply(b: &[u8]) -> Reply<'_> {
        Reply::parse(b).unwrap()
    }

    #[test]
    fn messages_round_trip_and_bounds_hold() {
        for r in [
            Request::Open { tag: 7, service: 0x45 },
            Request::Send { port: 0x1001, body: b"qmi" },
            Request::Close { port: 0x1001 },
        ] {
            assert_eq!(Request::parse(&r.encode().unwrap()).unwrap(), r);
        }
        for r in [
            Reply::Hello { generation: 1 << 32 | 3 },
            Reply::Opened { tag: 7, port: 0x1001, version: 1 },
            Reply::Refused { tag: 7, reason: Reason::NotAnnounced },
            Reply::Datagram { port: 0x1001, body: &[1, 2, 3] },
            Reply::Lost { port: 0x1001 },
            Reply::Failed { port: 0x1001, reason: Reason::Busy },
        ] {
            assert_eq!(Reply::parse(&r.encode().unwrap()).unwrap(), r);
        }
        assert!(Request::Send { port: 1, body: &[] }.encode().is_err());
        assert!(Request::Send { port: 1, body: &[0; DATAGRAM_MAX + 1] }.encode().is_err());
        // WLFW's board-data request: a 6144-byte chunk and its QMI header and TLVs (OnePlus 6T boot 18 timed out at
        // BoardData when the limit was 4096).
        assert!(Request::Send { port: 1, body: &[0; 6144 + 64] }.encode().is_ok());
        assert_eq!(Request::parse(&words(OPEN, &[1], &[])), Err(Error::Length));
        assert_eq!(Request::parse(&words(9, &[], &[])), Err(Error::Unsupported));
        assert_eq!(Reply::parse(&words(REFUSED, &[1, 99], &[])), Err(Error::Malformed));
    }

    #[test]
    fn a_client_opens_sends_and_receives_on_its_own_ports_only() {
        let mut ports = Fake { announced: vec![0x45], limit: 4, ..Default::default() };
        let mut e = Endpoint::new();
        assert_eq!(reply(&e.connect(1, 5).unwrap()), Reply::Hello { generation: 5 });
        e.connect(2, 5).unwrap();
        let open = Request::Open { tag: 9, service: 16 }.encode().unwrap();
        let r = e.request(&mut ports, 1, &open).unwrap().unwrap();
        assert_eq!(reply(&r), Reply::Refused { tag: 9, reason: Reason::NotAnnounced });
        let open = Request::Open { tag: 10, service: 0x45 }.encode().unwrap();
        let r = e.request(&mut ports, 1, &open).unwrap().unwrap();
        let Reply::Opened { port, version: 1, tag: 10 } = reply(&r) else { panic!() };
        let send = Request::Send { port, body: b"req" }.encode().unwrap();
        assert_eq!(e.request(&mut ports, 1, &send).unwrap(), None);
        assert_eq!(ports.sent, vec![(port, b"req".to_vec())]);
        let r = e.request(&mut ports, 2, &send).unwrap().unwrap();
        assert_eq!(reply(&r), Reply::Failed { port, reason: Reason::Refused }, "another client's port");
        ports.queued.push_back((port, b"resp".to_vec()));
        let mut got = Vec::new();
        assert_eq!(e.pump(&mut ports, 2, 8, &mut |m| got.push(m)).unwrap(), 0);
        assert_eq!(e.pump(&mut ports, 1, 8, &mut |m| got.push(m)).unwrap(), 1);
        assert_eq!(reply(&got[0]), Reply::Datagram { port, body: b"resp" });
        let r = e.request(&mut ports, 1, b"junk").unwrap().unwrap();
        assert_eq!(reply(&r), Reply::Failed { port: 0, reason: Reason::Refused });
    }

    #[test]
    fn a_withdrawn_service_is_lost_once_and_a_gone_client_frees_its_ports() {
        let mut ports = Fake { announced: vec![0x45, 16], limit: 4, ..Default::default() };
        let mut e = Endpoint::new();
        e.connect(1, 1).unwrap();
        for (tag, service) in [(1, 0x45), (2, 16), (3, 16)] {
            e.request(&mut ports, 1, &Request::Open { tag, service }.encode().unwrap()).unwrap();
        }
        assert_eq!(e.held(1).len(), CLIENT_PORTS, "the third open was refused");
        ports.announced.retain(|s| *s != 0x45);
        let mut got = Vec::new();
        e.pump(&mut ports, 1, 8, &mut |m| got.push(m)).unwrap();
        assert_eq!(got.len(), 1);
        assert!(matches!(reply(&got[0]), Reply::Lost { .. }));
        assert_eq!(e.held(1).len(), 1);
        got.clear();
        e.pump(&mut ports, 1, 8, &mut |m| got.push(m)).unwrap();
        assert!(got.is_empty(), "lost is said once");
        e.disconnect(&mut ports, 1);
        assert!(ports.open.is_empty());
        assert!(e.request(&mut ports, 1, &[]).is_err(), "not connected");
    }

    #[test]
    fn a_full_router_refuses_with_no_ports() {
        let mut ports = Fake { announced: vec![0x45], limit: 0, ..Default::default() };
        let mut e = Endpoint::new();
        e.connect(1, 1).unwrap();
        let r = e.request(&mut ports, 1, &Request::Open { tag: 4, service: 0x45 }.encode().unwrap()).unwrap().unwrap();
        assert_eq!(reply(&r), Reply::Refused { tag: 4, reason: Reason::NoPorts });
    }
}
