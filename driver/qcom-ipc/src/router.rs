//! Multi-service QRTR router: every announced server, and one bounded queue per local port.
//!
//! Linux v6.12 `net/qrtr` nameservice records (HELLO 2, LOOKUP 10, SERVICE_FOUND 4,
//! SERVICE_LOST 5, DEL_SERVER 3, RESUME_TX 7) as `qrtr.rs` frames them, with the
//! single-service limit removed: the modem announces several services on one link
//! (remote files, the locator, Wi-Fi firmware 69/0x45, location 16) and a user
//! process must be able to hold a port to one of them while the host services keep
//! answering. Nothing here holds hardware authority or a clock: the kernel bounds
//! every call, and this module only ever does a bounded amount of work per packet.
use crate::{
    Error, Result, qmi,
    qrtr::{self, Address, BROADCAST_NODE, CONTROL_PORT, Packet, Server},
};
use alloc::{collections::VecDeque, vec, vec::Vec};

/// The location service, named with the transport constants in [`crate::qrtr`].
pub const LOC_SERVICE: u32 = crate::qrtr::LOC_SERVICE;
/// Local ports a user process may hold. Below this the fixed host listeners live
/// (2 file transfer, 3.. transfers, 67 locator, 68 remote files, 69 RFSA, 70 Wi-Fi).
pub const FIRST_CLIENT_PORT: u32 = 0x1000;
/// One process holds at most this many ports at a time.
pub const CLIENT_PORTS: usize = 4;
/// Announced servers kept, for the census and for binding a port.
///
/// The OnePlus 6 announces 40 services at or below id 127 and 4 above it
/// (`results/oneplus-6/gps-20261112/stageB.md`), so this is not a limit that
/// would ever be reached here. It is set at the width the census bitmap already
/// has rather than at half of it because dropping a server is silent: a bound
/// that a real modem comes near would hide a missing service behind an
/// unremarkable "not announced".
pub const SERVER_LIMIT: usize = 128;
/// Datagrams held for one port before the oldest indication is dropped. A
/// response is never dropped, and at most one request can be outstanding, so a
/// queue holds at most one frame more than this.
pub const QUEUE_LIMIT: usize = 8;
/// The largest QRTR v1 body. Longer datagrams are refused, never truncated. WLFW's board-data download is the largest
/// the phone sends: 6144 bytes of data (wcn3990::wlfw::BOARD_CHUNK) and its QMI header and TLVs in one request.
pub const DATAGRAM_MAX: usize = 8192;

/// One announced server. `instance` carries the QMI version in its low byte, as
/// `qrtr::Server::is_wlfw` already assumes; `version` reads it back.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Announcement {
    pub service: u32,
    pub instance: u32,
    pub node: u32,
    pub port: u32,
}
impl Announcement {
    pub fn version(self) -> u16 {
        (self.instance & 0xff) as u16
    }
    pub fn address(self) -> Address {
        Address { node: self.node, port: self.port }
    }
    /// The same server in the form the rest of this crate names a peer by.
    /// A service is identified by service and instance, and reached at an
    /// address; an announcement is exactly that, already parsed.
    pub fn as_server(self) -> Server {
        Server { service: self.service, instance: self.instance, address: self.address() }
    }
    /// The identity a service is known by: service and instance, not the port,
    /// which changes when the remote process restarts.
    pub fn same_service(self, other: Self) -> bool {
        self.service == other.service && self.instance == other.instance
    }
}

/// What a received packet meant to the router.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event<'a> {
    None,
    /// A peer answered HELLO; its node is the modem node for this session.
    Hello {
        node: u32,
    },
    Announcement(Announcement),
    /// A server stopped being reachable. The announcement names it; a node
    /// record - which names no server and takes every service on that node with
    /// it - is marked by a service of zero, which no real announcement has.
    Withdrawal(Announcement),
    /// A datagram was placed on a client port's queue.
    Data {
        port: u32,
        from: Address,
        bytes: &'a [u8],
    },
}

pub struct Routed<'a> {
    /// Packets to publish, in order, before this call returns.
    pub transmit: Vec<Vec<u8>>,
    pub event: Event<'a>,
}
impl<'a> Default for Routed<'a> {
    fn default() -> Self {
        Self { transmit: Vec::new(), event: Event::None }
    }
}

/// A frame the router left alone, kept as it arrived.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stray {
    pub kind: u32,
    pub body: usize,
    pub source: Address,
    pub destination: Address,
}

/// What a datagram is, for the drop rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
    /// A QMI request: the caller waits for one response.
    Request,
    /// A QMI response to the request this port has outstanding.
    Response,
    /// Anything else: an indication, or a frame that is not a QMI message.
    Indication,
}
impl Class {
    /// The QMI kind and transaction, or `Indication`/nothing for a frame that is
    /// not a QMI message.
    pub fn of(body: &[u8]) -> (Self, Option<u16>) {
        let Ok(message) = qmi::Message::parse(body) else {
            return (Self::Indication, None);
        };
        let class = match message.kind {
            qmi::Kind::Request => Self::Request,
            qmi::Kind::Response => Self::Response,
            _ => Self::Indication,
        };
        (class, Some(message.transaction))
    }
}

fn classify(body: &[u8]) -> (Class, Option<u16>) {
    Class::of(body)
}

/// One local port bound to exactly one remote service.
#[derive(Clone, Debug)]
pub struct Port {
    pub number: u32,
    pub service: u32,
    /// Where datagrams go once the service has been announced.
    pub peer: Option<Address>,
    queue: VecDeque<(Address, Vec<u8>)>,
    /// The transaction of a request this port sent whose response is not yet read.
    pub outstanding: Option<u16>,
    pub dropped_indications: u64,
    pub refused: u64,
    /// Frames that arrived for this port but belonged to no request it made.
    pub mismatched: u64,
    pub sent: u64,
    pub received: u64,
}

/// The state a modem link is in. Only `Live` routes datagrams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    /// Nothing has been heard from the modem yet.
    Silent,
    /// HELLO answered; the peer node is known and datagrams may be sent.
    Live,
    /// The peer went away or was withdrawn. Ports keep their binding so a
    /// re-announcement can serve them, but datagrams are refused until then.
    Stale,
}

pub struct Router {
    local: u32,
    link: Link,
    node: Option<u32>,
    servers: Vec<Announcement>,
    ports: Vec<Port>,
    next_port: u32,
    hello: bool,
    /// Well-formed frames that are not ours or not understood: another node's
    /// traffic, a control record with a shape we do not know, a second peer
    /// announcing itself. A session this long will see all of them, and none of
    /// them is a reason to stop - but a run has to say how many it saw.
    stray: u64,
    /// The last frame the router left alone, as it arrived. A count on its own
    /// cannot be acted on: a boot that says "23" has learned only that some-
    /// thing is out there. This says what it looked like, which is what turns
    /// the number into a next step.
    last_stray: Option<Stray>,
    /// Datagrams aimed at a port we do not hold, which the caller routes itself.
    refused: u64,
    /// Name-service records that say a client went away, kind 6. The modem
    /// broadcasts these for every client on the link, including ones that were
    /// never ours, and there is nothing to route. The first boot that printed
    /// the counts - results/oneplus-6/port-20261111/gps-gate-2 - showed 24 of
    /// 24 strays were exactly this: kind 6, n=20, control to control. A count
    /// of what is expected has to be kept apart from a count of what is not, so
    /// `stray` is now only kinds this router cannot name.
    del_client: u64,
    /// A partial or unknown publication: the session is over until reset.
    faulted: bool,
}

impl Router {
    /// The router's state for the owner's next run: the peer, its announced servers and the client ports (their
    /// queues are not carried: a client of a new run starts again, `qcom_ipc::client`'s HELLO). Counters restart.
    pub fn save(&self, w: &mut crate::save::Writer) -> Result<()> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        w.u32(self.local)
            .u8(match self.link { Link::Silent => 0, Link::Live => 1, Link::Stale => 2 })
            .option(self.node, |w, n| {
                w.u32(n);
            })
            .u32(self.next_port)
            .bool(self.hello);
        w.u32(self.servers.len() as u32);
        for a in &self.servers {
            w.u32(a.service).u32(a.instance).u32(a.node).u32(a.port);
        }
        w.u32(self.ports.len() as u32);
        for p in &self.ports {
            w.u32(p.number).u32(p.service).option(p.peer, |w, a| {
                w.u32(a.node).u32(a.port);
            });
        }
        Ok(())
    }
    pub fn load(r: &mut crate::save::Reader<'_>) -> Result<Self> {
        let mut router = Self::new(r.u32()?)?;
        router.link = match r.u8()? {
            0 => Link::Silent,
            1 => Link::Live,
            2 => Link::Stale,
            _ => return Err(Error::Malformed),
        };
        router.node = r.option(|r| r.u32())?;
        router.next_port = r.u32()?;
        router.hello = r.bool()?;
        for _ in 0..r.count(SERVER_LIMIT)? {
            router.servers.push(Announcement { service: r.u32()?, instance: r.u32()?, node: r.u32()?, port: r.u32()? });
        }
        for _ in 0..r.count(CLIENT_PORTS)? {
            let (number, service) = (r.u32()?, r.u32()?);
            let peer = r.option(|r| Ok(Address { node: r.u32()?, port: r.u32()? }))?;
            router.ports.push(Port {
                number,
                service,
                peer,
                queue: VecDeque::new(),
                outstanding: None,
                dropped_indications: 0,
                refused: 0,
                mismatched: 0,
                sent: 0,
                received: 0,
            });
        }
        Ok(router)
    }
    pub fn new(local_node: u32) -> Result<Self> {
        if local_node == 0 || local_node == BROADCAST_NODE {
            return Err(Error::Range);
        }
        Ok(Self {
            local: local_node,
            link: Link::Silent,
            node: None,
            servers: Vec::new(),
            ports: Vec::new(),
            next_port: FIRST_CLIENT_PORT,
            hello: false,
            stray: 0,
            last_stray: None,
            refused: 0,
            del_client: 0,
            faulted: false,
        })
    }
    pub fn link(&self) -> Link {
        self.link
    }
    /// Well-formed frames whose record kind this router cannot name. A long run
    /// that reports a large number is seeing traffic it does not understand,
    /// which is worth knowing before a session is called healthy. Traffic that
    /// is understood and simply not ours is counted elsewhere, so that a
    /// non-zero `stray` always means "look at this".
    pub fn stray(&self) -> u64 {
        self.stray
    }
    /// What the most recent frame the router left alone was, for the same
    /// reason `stray` is counted. Only frames that parsed have a shape to show.
    pub fn last_stray(&self) -> Option<Stray> {
        self.last_stray
    }
    /// Datagrams that arrived for a port we hold, from a peer it is not bound
    /// to or as a response to a request it never made. A run that is being
    /// answered by two sessions looks like this.
    pub fn mismatched(&self) -> u64 {
        self.ports.iter().map(|port| port.mismatched).sum()
    }
    /// Datagrams for a port this router does not hold, which it left alone.
    /// A single-purpose run used to stop on one of these; a session carries on,
    /// so the count is the only trace that a frame was aimed somewhere else.
    pub fn refused(&self) -> u64 {
        self.refused
    }
    /// Client-withdrawal broadcasts, which are expected traffic and are not
    /// counted as stray. See the field.
    pub fn del_client(&self) -> u64 {
        self.del_client
    }
    pub fn node(&self) -> Option<u32> {
        self.node
    }
    pub fn faulted(&self) -> bool {
        self.faulted
    }
    /// Every server announced so far, in the order it was heard.
    pub fn servers(&self) -> &[Announcement] {
        &self.servers
    }
    pub fn find(&self, service: u32) -> Option<Announcement> {
        self.servers.iter().copied().find(|a| a.service == service)
    }
    pub fn ports(&self) -> &[Port] {
        &self.ports
    }
    pub fn port(&self, number: u32) -> Option<&Port> {
        self.ports.iter().find(|p| p.number == number)
    }
    /// Datagrams held for a port right now.
    pub fn queued(&self, number: u32) -> usize {
        self.port(number).map_or(0, |p| p.queue.len())
    }

    /// The first thing to publish on a newly opened GLINK edge.
    pub fn begin(&mut self) -> Result<Vec<Vec<u8>>> {
        if self.hello {
            return Err(Error::Correlation);
        }
        self.hello = true;
        Ok(vec![qrtr::hello(self.local, BROADCAST_NODE)?])
    }

    /// Ask for every service the peer knows. Sent after HELLO, and again whenever
    /// a service is wanted and not held.
    pub fn browse(&self, service: u32) -> Result<Vec<u8>> {
        if self.node.is_none() {
            return Err(Error::Missing);
        }
        let node = self.node.ok_or(Error::Missing)?;
        let mut body = Vec::new();
        // The nameservice matches a whole nonzero instance, so ask for all
        // instances of the service and keep whatever version is announced.
        for word in [10u32, service, 0, 0, 0] {
            body.extend_from_slice(&word.to_le_bytes());
        }
        Ok(Packet {
            kind: 10,
            source: Address { node: self.local, port: CONTROL_PORT },
            destination: Address { node, port: CONTROL_PORT },
            confirm_rx: false,
            body: &body,
        }
        .encode()?)
    }

    /// Take a port bound to `service`. If the service is already announced the
    /// port is usable at once; otherwise the caller publishes what `browse` asks
    /// for and calls `bind` when the announcement arrives.
    pub fn open(&mut self, service: u32) -> Result<u32> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        if service == 0 || self.ports.len() >= CLIENT_PORTS {
            return Err(if service == 0 { Error::Range } else { Error::Busy });
        }
        if self.next_port == 0 {
            return Err(Error::Range);
        }
        let number = self.next_port;
        self.next_port = self.next_port.checked_add(1).ok_or(Error::Range)?;
        self.ports.push(Port {
            number,
            service,
            peer: self.find(service).map(Announcement::address),
            queue: VecDeque::new(),
            outstanding: None,
            dropped_indications: 0,
            refused: 0,
            mismatched: 0,
            sent: 0,
            received: 0,
        });
        Ok(number)
    }
    /// Give up a port and everything queued for it.
    pub fn close(&mut self, number: u32) -> Result<()> {
        let before = self.ports.len();
        self.ports.retain(|p| p.number != number);
        if self.ports.len() == before {
            return Err(Error::Correlation);
        }
        Ok(())
    }
    /// Point every port at the current announcement of its service. Called when
    /// an announcement arrives or a stale link becomes present again.
    pub fn bind(&mut self) {
        let peers: Vec<(u32, Option<Address>)> =
            self.ports.iter().map(|port| (port.service, self.find(port.service).map(Announcement::address))).collect();
        for port in &mut self.ports {
            if let Some((_, peer)) = peers.iter().find(|(service, _)| *service == port.service) {
                port.peer = *peer;
            }
        }
    }

    /// One datagram out of `number` to the service it is bound to.
    pub fn send(&mut self, number: u32, body: &[u8], confirm_rx: bool) -> Result<Vec<u8>> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        if body.is_empty() || body.len() > DATAGRAM_MAX {
            return Err(Error::Length);
        }
        let port = self.ports.iter_mut().find(|p| p.number == number).ok_or(Error::Correlation)?;
        let peer = port.peer.ok_or(Error::Missing)?;
        if self.link != Link::Live {
            return Err(Error::Busy);
        }
        let bytes =
            Packet { kind: 1, source: Address { node: self.local, port: number }, destination: peer, confirm_rx, body }
                .encode()?;
        if let (Class::Response, _) = classify(body) {
            // A client does not send responses on its own port.
            return Err(Error::Correlation);
        }
        if let (_, Some(transaction)) = classify(body) {
            port.outstanding = Some(transaction);
        }
        port.sent += 1;
        Ok(bytes)
    }

    /// The oldest datagram held for `number`, or `None` when the queue is empty.
    pub fn receive(&mut self, number: u32) -> Result<Option<(Address, Vec<u8>)>> {
        let port = self.ports.iter_mut().find(|p| p.number == number).ok_or(Error::Correlation)?;
        let Some((from, bytes)) = port.queue.pop_front() else {
            return Ok(None);
        };
        if let (Class::Response, Some(transaction)) = classify(&bytes)
            && port.outstanding == Some(transaction)
        {
            port.outstanding = None;
        }
        port.received += 1;
        Ok(Some((from, bytes)))
    }

    /// A whole QRTR packet in. `transmit` must be published before the call ends;
    /// every `confirm_rx` is answered, on every port, as the modem requires.
    pub fn route<'a>(&mut self, bytes: &'a [u8]) -> Result<Routed<'a>> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        let packet = match Packet::parse(bytes) {
            Ok(packet) => packet,
            // A header in a version we speak, carrying a record kind the codec
            // does not name. The framing is intact and the record is simply not
            // ours; only a header that will not parse at all says the stream is
            // lost, which is the one thing that ends a session here.
            Err(Error::Unsupported) if matches!(bytes.first(), Some(1) | Some(3)) => {
                self.stray += 1;
                return Ok(Routed::default());
            }
            Err(e) => {
                self.faulted = true;
                return Err(e);
            }
        };
        let mut out = Routed::default();
        if packet.destination.node != self.local && packet.destination.node != BROADCAST_NODE {
            // Not addressed to us. A modem with more than one node on the link
            // sends this routinely; af_qrtr drops it the same way.
            self.left_alone(packet);
            return Ok(out);
        }
        if packet.kind == 1 {
            out.event = self.data(packet)?;
            if packet.confirm_rx {
                out.transmit
                    .push(qrtr::resume(Address { node: self.local, port: packet.destination.port }, packet.source)?);
            }
            return Ok(out);
        }
        if packet.kind == 7 {
            // A confirmation of something we sent. Nothing waits on it.
            return Ok(out);
        }
        if packet.destination.port != CONTROL_PORT
            || packet.source.port != CONTROL_PORT
            || packet.body.len() != 20
            || crate::le32(&packet.body[..4])? != packet.kind
        {
            // A well-formed frame carrying a control record we cannot read is a
            // record about something else, not a broken link: only a header that
            // will not parse can end a session.
            self.left_alone(packet);
            return Ok(out);
        }
        match packet.kind {
            2 => {
                if self.node.is_some_and(|n| n != packet.source.node) {
                    // One link, one modem. A second peer is not a second chance
                    // at a node: the ports we hold belong to the first one.
                    self.left_alone(packet);
                } else if self.node.is_none() {
                    self.node = Some(packet.source.node);
                    self.link = Link::Live;
                    // Answer once; a repeated HELLO must not ping-pong.
                    out.transmit.push(qrtr::hello(self.local, packet.source.node)?);
                    out.transmit
                        .push(qrtr::lookup(Address { node: self.local, port: CONTROL_PORT }, packet.source.node)?);
                    out.event = Event::Hello { node: packet.source.node };
                }
            }
            4 => {
                let server = Announcement {
                    service: crate::le32(&packet.body[4..8])?,
                    instance: crate::le32(&packet.body[8..12])?,
                    node: crate::le32(&packet.body[12..16])?,
                    port: crate::le32(&packet.body[16..20])?,
                };
                // A server is only worth keeping if it can be reached: it needs
                // a port to be reached at and a service to be asked for. The
                // node it lives on is not part of that. The modem on this device
                // *is* node 0 - the census in
                // results/oneplus-6/port-20261111/gps-gate-1 reads service 69 v1
                // at node 0 port 82 and 16 v2 at node 0 port 70 - so refusing
                // node 0 here refuses the only peer the link has, and does it
                // silently, which is the worst way to lose a service.
                if server.port == 0
                    || server.port == CONTROL_PORT
                    || server.port == u32::MAX
                    || server.service == 0
                {
                    self.left_alone(packet);
                    return Ok(out);
                }
                if let Some(old) = self.servers.iter().find(|a| a.service == server.service) {
                    if *old == server {
                        return Ok(out);
                    }
                    // A different instance or port for a service we already hold
                    // means the old one is gone; keep exactly one per service.
                    self.servers.retain(|a| a.service != server.service);
                    for port in &mut self.ports {
                        if port.service == server.service {
                            port.outstanding = None;
                        }
                    }
                } else if self.servers.len() >= SERVER_LIMIT {
                    return Ok(out);
                }
                self.servers.push(server);
                for port in &mut self.ports {
                    if port.service == server.service {
                        port.peer = Some(server.address());
                    }
                }
                out.event = Event::Announcement(server);
            }
            5 | 3 => {
                // DEL_SERVER names one server (service, instance, node, port);
                // a node record names the node that went away and takes all of
                // its services with it.
                let (node, port) = if packet.kind == 5 {
                    (crate::le32(&packet.body[12..16])?, crate::le32(&packet.body[16..20])?)
                } else {
                    (crate::le32(&packet.body[4..8])?, u32::MAX)
                };
                let gone: Vec<Announcement> = self
                    .servers
                    .iter()
                    .copied()
                    .filter(|a| a.node == node && (packet.kind != 5 || a.port == port))
                    .collect();
                self.servers.retain(|a| !gone.contains(a));
                for state in &mut self.ports {
                    if packet.kind == 3 || gone.iter().any(|g| g.service == state.service) {
                        state.peer = None;
                        state.outstanding = None;
                    }
                }
                if packet.kind == 3 && self.node == Some(node) {
                    self.node = None;
                    self.link = Link::Stale;
                    out.event = Event::Withdrawal(Announcement { service: 0, instance: 0, node, port: 0 });
                } else if let Some(first) = gone.first() {
                    out.event = Event::Withdrawal(*first);
                }
            }
            // A client went away: a name-service record about a peer that holds
            // no port we know, so there is nothing to route, and one arrives for
            // every client on the link whether it was ours or not. Kept apart
            // from `stray` because this is what a working link does, and a
            // number that counts routine traffic cannot point at the traffic
            // that is not routine. See the field for the boot that showed it.
            6 => {
                self.del_client += 1;
            }
            _ => {
                self.left_alone(packet);
            }
        }
        if packet.confirm_rx {
            out.transmit
                .push(qrtr::resume(Address { node: self.local, port: packet.destination.port }, packet.source)?);
        }
        Ok(out)
    }

    /// A data packet: to a host listener the caller owns, or to a client port.
    /// A frame that belongs to no port we hold is not ours to deliver: it is
    /// left alone, but still confirmed, so the sender does not stall.
    fn data<'a>(&mut self, packet: Packet<'a>) -> Result<Event<'a>> {
        if packet.destination.node != self.local || self.link == Link::Stale {
            return Ok(Event::None);
        }
        if [0, CONTROL_PORT, u32::MAX].contains(&packet.source.port) || packet.body.len() > DATAGRAM_MAX {
            return Ok(Event::None);
        }
        let Some(port) = self.ports.iter_mut().find(|p| p.number == packet.destination.port) else {
            // Port 2, 3.., 67, 68, 69 and 70 belong to the host services and the
            // Wi-Fi handshake; the caller routes those itself.
            self.refused += 1;
            return Ok(Event::None);
        };
        if self.node != Some(packet.source.node) || port.peer != Some(packet.source) {
            port.mismatched += 1;
            return Ok(Event::None);
        }
        let (class, transaction) = classify(packet.body);
        if class == Class::Response && port.outstanding != transaction {
            // A response to a request this port never made, or to one already
            // answered. It is not this session's; never read it as ours.
            port.mismatched += 1;
            return Ok(Event::None);
        }
        enqueue(port, (packet.source, packet.body.to_vec()), class);
        Ok(Event::Data { port: port.number, from: packet.source, bytes: packet.body })
    }

    /// One frame left alone, counted and remembered.
    fn left_alone(&mut self, packet: Packet<'_>) {
        self.stray += 1;
        self.last_stray = Some(Stray {
            kind: packet.kind,
            body: packet.body.len(),
            source: packet.source,
            destination: packet.destination,
        });
    }

    /// The peer restarted or the link went stale: keep the ports, lose the world.
    pub fn invalidate(&mut self) {
        self.link = Link::Stale;
        self.node = None;
        self.servers.clear();
        for port in &mut self.ports {
            port.peer = None;
            port.outstanding = None;
            port.queue.clear();
        }
    }
    /// A known-complete reset of the transport: forget the ports too.
    pub fn reset(&mut self) {
        self.invalidate();
        self.link = Link::Silent;
        self.ports.clear();
        self.hello = false;
        self.stray = 0;
        self.last_stray = None;
        self.refused = 0;
        self.del_client = 0;
        self.faulted = false;
    }
    /// A partial or unknown publication. Nothing may be sent until a reset.
    pub fn quarantine(&mut self) {
        self.faulted = true;
    }
}

/// Never drop a response to an outstanding request; drop the oldest
/// indication instead, and count what was dropped or refused.
fn enqueue(port: &mut Port, frame: (Address, Vec<u8>), class: Class) {
    if port.queue.len() < QUEUE_LIMIT {
        port.queue.push_back(frame);
        return;
    }
    if class == Class::Response {
        // At most one request is outstanding, so this adds at most one frame.
        port.queue.push_back(frame);
        return;
    }
    if let Some(index) = port.queue.iter().position(|(_, body)| classify(body).0 == Class::Indication) {
        port.queue.remove(index);
        port.dropped_indications += 1;
        port.queue.push_back(frame);
        return;
    }
    port.refused += 1;
}
