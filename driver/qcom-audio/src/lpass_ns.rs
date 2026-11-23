// SPDX-License-Identifier: GPL-2.0-only
//! IPCRTR on the *same* LPASS GLINK edge as APR; one set of FIFO indices,
//! one VERSION negotiation. Discovery alone sends no power request. The separate
//! NGD1 qualification issues only SELECT and ACTIVE/INACTIVE for this peer.
use crate::{Error, Result};
use alloc::{collections::VecDeque, vec::Vec};
use wcn3990::{
    glink::{self, Endpoint, Event, Header},
    qrtr::{self, Address, BROADCAST_NODE, CONTROL_PORT, Packet},
};
const LOCAL: u16 = 2;
const HOST: u32 = 1;
const SERVICE: u32 = 0x301;
pub struct Channel {
    ep: Endpoint,
    frames: VecDeque<Vec<u8>>,
    pending: VecDeque<Vec<u8>>,
    requested: bool,
    node: Option<u32>,
    pub server: Option<Address>,
    pub packets: u32,
    phase: Vote,
    expires: u64,
    /// The NGD instance this channel selects: 0 for the built-in controller, 1 for the WCN
    /// (`qcom-ngd-ctrl.c:474`: `req.instance = ngd id >> 1`).
    instance: u8,
}
const CLIENT: Address = Address { node: HOST, port: 0x1000 };
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Idle,
    Selecting,
    Selected,
    Enabling,
    Active,
    Disabling,
    Released,
}
impl Channel {
    pub fn new() -> Result<Self> {
        let mut ep = Endpoint::new(LOCAL).map_err(|_| Error::Invalid)?;
        let _ = ep.begin().map_err(|_| Error::Invalid)?;
        Ok(Self {
            ep,
            frames: VecDeque::new(),
            pending: VecDeque::new(),
            requested: false,
            node: None,
            server: None,
            packets: 0,
            phase: Vote::Idle,
            expires: 0,
            instance: 0,
        })
    }

    /// The same channel, voting for another NGD instance: Linux `qcom-ngd-ctrl.c:474` sends
    /// `req.instance = ngd id >> 1`, so the built-in controller (id 0) selects 0 and the WCN
    /// (cell-index 3) selects 1. One channel votes for one instance; the instance is not a free
    /// parameter after construction.
    pub fn for_instance(instance: u8) -> Result<Self> {
        if instance > 3 {
            return Err(Error::Invalid);
        }
        let mut channel = Self::new()?;
        channel.instance = instance;
        Ok(channel)
    }

    /// The instance this channel votes for.
    pub fn instance(&self) -> u8 {
        self.instance
    }

    /// The SELECT instance for one controller, from its **cell-index** (`qcom-ngd-ctrl.c:474`:
    /// `req.instance = ngd id >> 1`). The stock tree gives the built-in controller
    /// `cell-index = <1>` (so 0) and the WCN `/soc/slim@17240000` `cell-index = <3>` (so 1). A
    /// controller this build does not have is refused; there is no default.
    pub fn select_instance(cell_index: u8) -> Result<u8> {
        match cell_index {
            1 => Ok(0),
            3 => Ok(1),
            _ => Err(Error::Unsupported),
        }
    }

    /// The SELECT request for one NGD instance, as the frame goes on the wire. The built-in
    /// controller is 0, the WCN is 1; nothing above 1 is a controller this build has.
    pub fn select_frame(instance: u8, tid: u16) -> Result<Vec<u8>> {
        if instance > 1 {
            return Err(Error::Invalid);
        }
        let mut b = wcn3990::qmi::Builder::new(wcn3990::qmi::Kind::Request, tid, 0x20);
        b.field(1, &u32::from(instance).to_le_bytes()).map_err(|_| Error::Invalid)?;
        b.field(0x10, &2u32.to_le_bytes()).map_err(|_| Error::Invalid)?;
        Ok(b.finish())
    }
    fn push(&mut self, b: Vec<u8>) -> Result<()> {
        if self.frames.len() >= 64 || b.len() > 1040 {
            return Err(Error::Busy);
        }
        self.frames.push_back(b);
        Ok(())
    }
    fn packet(&mut self, b: Vec<u8>) -> Result<()> {
        if self.pending.len() >= 8 {
            return Err(Error::Busy);
        }
        self.pending.push_back(b);
        Ok(())
    }
    pub fn front(&self) -> Option<&[u8]> {
        self.frames.front().map(Vec::as_slice)
    }
    pub fn published(&mut self) {
        self.frames.pop_front();
    }
    pub fn remote(&self) -> Option<u16> {
        self.ep.remote_id()
    }

    fn pump(&mut self) -> Result<()> {
        while let Some(b) = self.pending.front() {
            match self.ep.send(b) {
                Ok(frames) => {
                    self.pending.pop_front();
                    for f in frames {
                        self.push(f)?
                    }
                }
                Err(wcn3990::Error::Busy) => {
                    if !self.requested {
                        let f = self.ep.request_intent(b.len()).map_err(|_| Error::Busy)?;
                        self.requested = true;
                        self.push(f)?;
                    }
                    break;
                }
                Err(_) => return Err(Error::Malformed),
            }
        }
        Ok(())
    }
    pub fn vote(&self) -> Vote {
        self.phase
    }
    /// Exact v6.12 qcom-ngd-ctrl.c select-inst (NGD1 id>>1=0, ADSP master),
    /// then power active/inactive. No public arbitrary datagram or peer override.
    pub fn advance(&mut self, now: u64) -> Result<()> {
        use Vote::*;
        let (phase, tid, id, value) = match self.phase {
            // The SELECT request's instance field: 0 for the built-in controller, 1 for the WCN.
            Idle => (Selecting, 1u16, 0x20u16, u32::from(self.instance)),
            Selected => (Enabling, 2u16, 0x21u16, 2),
            Active => (Disabling, 3u16, 0x21u16, 1),
            _ => return Err(Error::Busy),
        };
        let peer = self.server.ok_or(Error::Busy)?;
        let body = if id == 0x20 {
            Self::select_frame(self.instance, tid)?
        } else {
            let mut b = wcn3990::qmi::Builder::new(wcn3990::qmi::Kind::Request, tid, id);
            b.field(1, &value.to_le_bytes()).map_err(|_| Error::Invalid)?;
            b.finish()
        };
        self.packet(
            Packet { kind: 1, source: CLIENT, destination: peer, confirm_rx: false, body: &body }
                .encode()
                .map_err(|_| Error::Malformed)?,
        )?;
        self.phase = phase;
        self.expires = now.checked_add(1_000_000).ok_or(Error::Timeout)?;
        self.pump()
    }
    pub fn time(&self, now: u64) -> Result<()> {
        if matches!(self.phase, Vote::Selecting | Vote::Enabling | Vote::Disabling) && now >= self.expires {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }
    fn route(&mut self, bytes: &[u8]) -> Result<()> {
        let p = Packet::parse(bytes).map_err(|_| Error::Malformed)?;
        self.packets = self.packets.checked_add(1).ok_or(Error::Busy)?;
        if p.kind == 1 && p.destination == CLIENT {
            if Some(p.source) != self.server {
                return Err(Error::Malformed);
            }
            use Vote::*;
            let (tid, id, next) = match self.phase {
                Selecting => (1, 0x20, Selected),
                Enabling => (2, 0x21, Active),
                Disabling => (3, 0x21, Released),
                _ => return Err(Error::Malformed),
            };
            let m = wcn3990::qmi::Message::parse(p.body).map_err(|_| Error::Malformed)?;
            if m.kind != wcn3990::qmi::Kind::Response || m.transaction != tid || m.id != id || m.body.len() != 7 {
                return Err(Error::Malformed);
            }
            m.status().map_err(|_| Error::Readback)?;
            if p.confirm_rx {
                self.packet(qrtr::resume(CLIENT, p.source).map_err(|_| Error::Malformed)?)?;
            }
            self.phase = next;
            return Ok(());
        }
        if p.source.port != CONTROL_PORT
            || p.destination.port != CONTROL_PORT
            || ![HOST, BROADCAST_NODE].contains(&p.destination.node)
        {
            return Ok(());
        }
        let b = p.body;
        if b.len() != 20 || u32::from_le_bytes(b[..4].try_into().unwrap()) != p.kind {
            return Ok(());
        }
        match p.kind {
            2 => {
                if p.source.node == HOST
                    || p.source.node == BROADCAST_NODE
                    || self.node.is_some_and(|n| n != p.source.node)
                {
                    return Err(Error::Malformed);
                }
                if self.node.is_none() {
                    self.node = Some(p.source.node);
                    self.packet(qrtr::hello(HOST, p.source.node).map_err(|_| Error::Malformed)?)?;
                    let mut lookup = [0u8; 20];
                    lookup[0] = 10;
                    lookup[4..8].copy_from_slice(&SERVICE.to_le_bytes());
                    self.packet(
                        Packet {
                            kind: 10,
                            source: Address { node: HOST, port: CONTROL_PORT },
                            destination: p.source,
                            confirm_rx: false,
                            body: &lookup,
                        }
                        .encode()
                        .map_err(|_| Error::Malformed)?,
                    )?;
                }
            }
            4 | 5 if self.node == Some(p.source.node) => {
                let w = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
                if w(4) == SERVICE && w(8) == 1 && w(12) == p.source.node {
                    let peer = Address { node: w(12), port: w(16) };
                    if peer.port == 0
                        || peer.port >= CONTROL_PORT
                        || p.kind == 5
                        || self.server.is_some_and(|s| s != peer)
                    {
                        return Err(Error::Poisoned);
                    }
                    self.server = Some(peer);
                }
            }
            3 if self.node == Some(p.source.node) => return Err(Error::Poisoned),
            _ => (),
        };
        Ok(())
    }
    /// `false` lets APR handle link-wide version frames and traffic not for IPCRTR.
    pub fn accept(&mut self, frame: &[u8], h: Header, apr_id: Option<u16>) -> Result<bool> {
        let version = h.command <= 1;
        let ours = match h.command {
            0 | 1 => true,
            2 => frame.get(8..8 + h.value as usize) == Some(b"IPCRTR\0"),
            4 | 11 => h.channel == LOCAL,
            3 | 5 | 6 | 7 | 8 | 9 | 12 | 14 | 15 => self.ep.remote_id() == Some(h.channel),
            _ => false,
        };
        if !ours {
            return Ok(false);
        }
        if !version && h.command != 4 && h.command != 11 && apr_id == Some(h.channel) {
            return Err(Error::Malformed);
        }
        let effects = self.ep.receive(frame).map_err(|_| Error::Malformed)?;
        for f in effects.transmit {
            let cmd = glink::Header::parse(&f).map_err(|_| Error::Malformed)?.command;
            if cmd > 1 {
                self.push(f)?;
            }
        }
        match effects.event {
            Event::Opened => self.packet(qrtr::hello(HOST, BROADCAST_NODE).map_err(|_| Error::Malformed)?)?,
            Event::Packet(b) => self.route(&b)?,
            Event::Closed | Event::IntentGranted(false) => return Err(Error::Poisoned),
            _ => (),
        }
        if h.command == 5 {
            self.requested = false;
        }
        self.pump()?;
        Ok(!version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ctrl(kind: u32, source: u32, to: u32, words: [u32; 4]) -> Vec<u8> {
        let mut body = Vec::new();
        for w in core::iter::once(kind).chain(words) {
            body.extend_from_slice(&w.to_le_bytes());
        }
        Packet {
            kind,
            source: Address { node: source, port: CONTROL_PORT },
            destination: Address { node: to, port: CONTROL_PORT },
            confirm_rx: false,
            body: &body,
        }
        .encode()
        .unwrap()
    }
    #[test]
    fn only_slim_v1_on_the_negotiated_peer() {
        let mut c = Channel::new().unwrap();
        let add = ctrl(4, 4, HOST, [SERVICE, 1, 4, 32]);
        c.route(&add).unwrap();
        assert_eq!(c.server, None);
        c.route(&qrtr::hello(4, HOST).unwrap()).unwrap();
        assert_eq!(c.pending.len(), 2);
        let q = Packet::parse(c.pending.back().unwrap()).unwrap();
        assert_eq!((q.kind, q.body[4], q.body[5]), (10, 1, 3));
        for bad in [
            ctrl(4, 7, HOST, [SERVICE, 1, 7, 32]),
            ctrl(4, 4, HOST, [SERVICE, 2, 4, 32]),
            ctrl(4, 4, HOST, [SERVICE, 1, 7, 32]),
            ctrl(4, 4, 9, [SERVICE, 1, 4, 32]),
        ] {
            c.route(&bad).unwrap();
            assert_eq!(c.server, None);
        }
        c.route(&add).unwrap();
        assert_eq!(c.server, Some(Address { node: 4, port: 32 }));
        assert!(c.route(&ctrl(5, 4, HOST, [SERVICE, 1, 4, 32])).is_err());
    }
    #[test]
    fn one_version_negotiation_two_distinct_opens() {
        let mut c = Channel::new().unwrap();
        let ver = Header { command: 0, channel: 1, value: 1 };
        assert!(!c.accept(&ver.encode(), ver, None).unwrap());
        assert!(c.front().is_none());
        let ack = Header { command: 1, ..ver };
        assert!(!c.accept(&ack.encode(), ack, None).unwrap());
        let open = c.front().unwrap();
        assert_eq!(&open[8..15], b"IPCRTR\0");
        assert_eq!(Header::parse(open).unwrap().channel, 2);
        c.published();
        let ap = Header { command: 4, channel: 1, value: 0 };
        assert!(!c.accept(&ap.encode(), ap, Some(7)).unwrap());
    }
    #[test]
    fn votes_require_own_peer_id_tid_and_result_at_each_phase() {
        use Vote::*;
        let peer = Address { node: 5, port: 11 };
        let mut c = Channel::new().unwrap();
        c.server = Some(peer);
        for (phase, id, tid, next) in
            [(Selecting, 0x20, 1, Selected), (Enabling, 0x21, 2, Active), (Disabling, 0x21, 3, Released)]
        {
            c.phase = phase;
            c.expires = 100;
            assert_eq!(c.time(100), Err(Error::Timeout));
            assert_eq!(c.time(99), Ok(()));
            for (source, t, i, status, ok) in [
                (Address { node: 5, port: 12 }, tid, id, 0, false),
                (peer, tid + 1, id, 0, false),
                (peer, tid, id + 1, 0, false),
                (peer, tid, id, 1, false),
                (peer, tid, id, 0, true),
            ] {
                let mut b = wcn3990::qmi::Builder::new(wcn3990::qmi::Kind::Response, t, i);
                b.field(2, &[status, 0, 0, 0]).unwrap();
                let pkt = Packet { kind: 1, source, destination: CLIENT, confirm_rx: false, body: &b.finish() }
                    .encode()
                    .unwrap();
                assert_eq!(c.route(&pkt).is_ok(), ok);
                assert_eq!(c.phase, if ok { next } else { phase });
            }
        }
    }
}

/// Two IPCRTR clients on the one LPASS GLINK endpoint: the built-in controller's (instance 0) and
/// the WCN's (instance 1). One `Endpoint`, one set of FIFO indices, one VERSION negotiation — the
/// multiplexing is the local QRTR port each client sends from and receives on.
///
/// The ports are distinct (`0x1000 + instance`), and so are the QMI transaction ids: instance 0
/// uses 1..=0x7f and instance 1 uses 0x80..=0xff, so a reply can never be taken for the other
/// client's. A received packet is accepted only by the client whose port it is addressed to, and
/// only when its source is that client's server, its transaction id is the one outstanding for the
/// phase, its message id is that phase's, and its status is a success. Anything else — the other
/// client's reply, a reply whose request has already been answered (expired), a foreign source — is
/// refused and changes nothing.
pub struct Mux {
    ep: Endpoint,
    frames: VecDeque<Vec<u8>>,
    pending: VecDeque<Vec<u8>>,
    requested: bool,
    /// The peer node the control-port discovery negotiated, and the service peer it named. Both
    /// clients send to that one peer: it is bound here, from the verified add, and nowhere else.
    node: Option<u32>,
    server: Option<Address>,
    clients: [Client; 2],
}

/// One client of [`Mux`]: its instance, its local port, its own transaction ids, and the vote it is
/// driving.
#[derive(Clone, Copy, Debug)]
pub struct Client {
    pub instance: u8,
    /// The local QRTR port this client sends from and is answered on.
    pub port: u32,
    pub server: Option<Address>,
    pub packets: u32,
    phase: Vote,
    /// The request in flight: transaction id, message id, and the phase its answer moves to.
    outstanding: Option<(u16, u16, Vote)>,
    expires: u64,
}

impl Client {
    const fn new(instance: u8) -> Self {
        Client {
            instance,
            port: 0x1000 + instance as u32,
            server: None,
            packets: 0,
            phase: Vote::Idle,
            outstanding: None,
            expires: 0,
        }
    }

    /// The transaction ids this client may use: 1..=0x7f for instance 0, 0x80..=0xff for instance 1.
    /// The two ranges do not overlap, so no answer can be taken for the other client's.
    pub const fn tids(instance: u8) -> core::ops::RangeInclusive<u16> {
        let (start, end) = if instance == 0 { (1u16, 0x7fu16) } else { (0x80, 0xff) };
        start..=end
    }

    pub fn vote(&self) -> Vote {
        self.phase
    }

    /// The request in flight, if any: its transaction id and message id.
    pub fn outstanding(&self) -> Option<(u16, u16)> {
        self.outstanding.map(|(tid, id, _)| (tid, id))
    }
}

impl Mux {
    pub fn new() -> Result<Self> {
        let mut ep = Endpoint::new(LOCAL).map_err(|_| Error::Invalid)?;
        let _ = ep.begin().map_err(|_| Error::Invalid)?;
        Ok(Self {
            ep,
            frames: VecDeque::new(),
            pending: VecDeque::new(),
            requested: false,
            node: None,
            server: None,
            clients: [Client::new(0), Client::new(1)],
        })
    }

    /// The service peer the discovery named, once it has.
    pub fn server(&self) -> Option<Address> {
        self.server
    }

    pub fn client(&self, instance: u8) -> Option<&Client> {
        self.clients.get(instance as usize)
    }

    /// Binds the service peer the verified add named: both clients send to it, and only from here.
    fn bind(&mut self, server: Address) {
        self.server = Some(server);
        for client in &mut self.clients {
            client.server = Some(server);
        }
    }

    /// The control-port half: the peer's hello, the service lookup, and the add that names the
    /// service peer. Every field is checked; an announcement that does not match is refused and
    /// binds nothing.
    fn discover(&mut self, bytes: &[u8]) -> Result<()> {
        let p = Packet::parse(bytes).map_err(|_| Error::Malformed)?;
        if p.source.port != CONTROL_PORT
            || p.destination.port != CONTROL_PORT
            || ![HOST, BROADCAST_NODE].contains(&p.destination.node)
        {
            return Ok(());
        }
        let b = p.body;
        if b.len() != 20 || u32::from_le_bytes(b[..4].try_into().unwrap()) != p.kind {
            return Ok(());
        }
        match p.kind {
            2 => {
                if p.source.node == HOST
                    || p.source.node == BROADCAST_NODE
                    || self.node.is_some_and(|n| n != p.source.node)
                {
                    return Err(Error::Malformed);
                }
                if self.node.is_none() {
                    self.node = Some(p.source.node);
                    self.packet(qrtr::hello(HOST, p.source.node).map_err(|_| Error::Malformed)?)?;
                    let mut lookup = [0u8; 20];
                    lookup[0] = 10;
                    lookup[4..8].copy_from_slice(&SERVICE.to_le_bytes());
                    self.packet(
                        Packet {
                            kind: 10,
                            source: Address { node: HOST, port: CONTROL_PORT },
                            destination: p.source,
                            confirm_rx: false,
                            body: &lookup,
                        }
                        .encode()
                        .map_err(|_| Error::Malformed)?,
                    )?;
                }
            }
            4 | 5 if self.node == Some(p.source.node) => {
                let w = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
                if w(4) == SERVICE && w(8) == 1 && w(12) == p.source.node {
                    let peer = Address { node: w(12), port: w(16) };
                    if peer.port == 0 || peer.port >= CONTROL_PORT || p.kind == 5 || self.server.is_some_and(|s| s != peer) {
                        return Err(Error::Poisoned);
                    }
                    self.bind(peer);
                }
            }
            3 if self.node == Some(p.source.node) => return Err(Error::Poisoned),
            _ => (),
        }
        Ok(())
    }

    pub fn front(&self) -> Option<&[u8]> {
        self.frames.front().map(Vec::as_slice)
    }

    pub fn published(&mut self) {
        self.frames.pop_front();
    }

    /// The frames waiting for the link: the discovery's hello and lookup before it is up.
    pub fn queued(&self) -> impl Iterator<Item = &[u8]> {
        self.pending.iter().map(Vec::as_slice)
    }

    pub fn remote(&self) -> Option<u16> {
        self.ep.remote_id()
    }

    fn push(&mut self, b: Vec<u8>) -> Result<()> {
        if self.frames.len() >= 64 || b.len() > 1040 {
            return Err(Error::Busy);
        }
        self.frames.push_back(b);
        Ok(())
    }

    fn packet(&mut self, b: Vec<u8>) -> Result<()> {
        if self.pending.len() >= 8 {
            return Err(Error::Busy);
        }
        self.pending.push_back(b);
        Ok(())
    }

    fn pump(&mut self) -> Result<()> {
        while let Some(b) = self.pending.front() {
            match self.ep.send(b) {
                Ok(frames) => {
                    self.pending.pop_front();
                    for f in frames {
                        self.push(f)?
                    }
                }
                Err(wcn3990::Error::Busy) => {
                    if !self.requested {
                        let f = self.ep.request_intent(b.len()).map_err(|_| Error::Busy)?;
                        self.requested = true;
                        self.push(f)?;
                    }
                    break;
                }
                Err(_) => return Err(Error::Malformed),
            }
        }
        Ok(())
    }

    /// Sends one client's next request: SELECT, then ACTIVE, then INACTIVE, with that client's own
    /// transaction id and its own instance.
    pub fn advance(&mut self, instance: u8, now: u64) -> Result<()> {
        use Vote::*;
        let client = self.clients.get_mut(instance as usize).ok_or(Error::Invalid)?;
        let (phase, id, value) = match client.phase {
            Idle => (Selecting, 0x20u16, u32::from(client.instance)),
            Selected => (Enabling, 0x21u16, 2),
            Active => (Disabling, 0x21u16, 1),
            _ => return Err(Error::Busy),
        };
        if client.outstanding.is_some() {
            return Err(Error::Busy);
        }
        let peer = client.server.ok_or(Error::Busy)?;
        let tid = match client.outstanding {
            Some(_) => return Err(Error::Busy),
            None => Client::tids(client.instance).start() + client.packets as u16 % 0x7f,
        };
        let body = if id == 0x20 {
            Channel::select_frame(client.instance, tid)?
        } else {
            let mut b = wcn3990::qmi::Builder::new(wcn3990::qmi::Kind::Request, tid, id);
            b.field(1, &value.to_le_bytes()).map_err(|_| Error::Invalid)?;
            b.finish()
        };
        let port = client.port;
        let packet = Packet {
            kind: 1,
            source: Address { node: HOST, port },
            destination: peer,
            confirm_rx: false,
            body: &body,
        }
        .encode()
        .map_err(|_| Error::Malformed)?;
        client.outstanding = Some((tid, id, phase_of(phase)));
        client.phase = phase;
        client.expires = now.checked_add(1_000_000).ok_or(Error::Timeout)?;
        if self.pending.len() >= 8 {
            return Err(Error::Busy);
        }
        self.pending.push_back(packet);
        // The frame stays queued when the link is not up yet; the state is the client's either way.
        let _ = self.pump();
        Ok(())
    }

    pub fn time(&self, instance: u8, now: u64) -> Result<()> {
        let client = self.clients.get(instance as usize).ok_or(Error::Invalid)?;
        if matches!(client.phase, Vote::Selecting | Vote::Enabling | Vote::Disabling) && now >= client.expires {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }

    /// Routes one received packet. Returns the instance whose client accepted it, or `None` when no
    /// client did (a foreign port, the other client's reply, an expired or mismatched answer): such a
    /// packet changes nothing.
    pub fn route(&mut self, bytes: &[u8], now_us: u64) -> Result<Option<u8>> {
        let p = Packet::parse(bytes).map_err(|_| Error::Malformed)?;
        // The control port is the discovery: the peer's hello, the lookup, the add.
        if p.destination.port == CONTROL_PORT || p.source.port == CONTROL_PORT {
            self.discover(bytes)?;
            // The hello and the lookup stay queued when the link is not up yet.
            let _ = self.pump();
            return Ok(None);
        }
        if p.kind != 1 {
            return Ok(None);
        }
        let Some(index) = self.clients.iter().position(|c| c.port == p.destination.port) else {
            return Ok(None);
        };
        let client = &mut self.clients[index];
        client.packets = client.packets.saturating_add(1);
        // The source must be this client's server, and the request it answers must still be the one
        // outstanding.
        if Some(p.source) != client.server {
            return Err(Error::Malformed);
        }
        let Some((tid, id, next)) = client.outstanding else {
            // Nothing is outstanding: a repeated reply.
            return Ok(None);
        };
        // The request's absolute deadline, enforced here: a reply that arrives at or after it is
        // too late, whatever the caller's own clock says.
        if now_us >= client.expires {
            return Ok(None);
        }
        let m = wcn3990::qmi::Message::parse(p.body).map_err(|_| Error::Malformed)?;
        if m.kind != wcn3990::qmi::Kind::Response || m.transaction != tid || m.id != id {
            return Ok(None);
        }
        m.status().map_err(|_| Error::Readback)?;
        client.outstanding = None;
        client.phase = next;
        Ok(Some(client.instance))
    }
}

/// The phase a request's answer moves to.
const fn phase_of(request: Vote) -> Vote {
    match request {
        Vote::Selecting => Vote::Selected,
        Vote::Enabling => Vote::Active,
        Vote::Disabling => Vote::Released,
        other => other,
    }
}
