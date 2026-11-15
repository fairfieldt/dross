//! Fixed IPCRTR/WLFW discovery over a scoped kernel FIFO owner. No radio setup.
//! R11 sends its server list after HELLO and uses control port0000ffff. The
//! generic QRTR parser/router use canonical fffffffe; only this fixed bridge
//! translates control aliases. NEW_LOOKUP10 is not sent to the R11 peer.
#[path="discovery_tftp.rs"] pub mod firmware;
use crate::{
    Error, Result,
    glink::{self, Endpoint, Event, Header},
    qrtr::{self, Address, Packet, Server},
    router::{self, Router},
};
use alloc::{collections::VecDeque, vec::Vec};
const FRAME_MAX: usize = glink::FIFO_BYTES - 16;
const QUEUE_MAX: usize = 128;
const BYTES_MAX: usize = 8 * glink::PACKET_LIMIT;
const LOCAL: Address = Address { node: 1, port: 1 };
const LEGACY_CONTROL: u32 = 0xffff;
pub use qcom_ipc::edge::Edge;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Cold,
    Negotiating,
    Looking,
    Found,
    Uncertain,
}
/// Services a bringup run is judged on, in the order the census prints them:
/// device management (2), network access (3), location (16) and Wi-Fi firmware
/// (69). The bitmap in [`Observed`] records that anything else was announced;
/// these are the ones whose address a later stage would use.
pub const NAMED_SERVICES: [u32; 4] = [2, 3, qrtr::LOC_SERVICE, qrtr::WLFW_SERVICE];

#[derive(Clone, Copy, Debug, Default)]
pub struct Observed {
    pub rx: u32,
    pub tx: u32,
    pub command: Option<u16>,
    pub hello: bool,
    pub last_server: Option<Server>,
    pub servers: u32,
    pub services: [u64; 2],
    pub higher_services: u32,
    pub wlfw: Option<Server>,
    /// The first receipt of each entry of [`NAMED_SERVICES`], in that order. A
    /// later announcement after a modem restart is a different session and is
    /// not recorded here; the counts above still move.
    pub named: [Option<Server>; NAMED_SERVICES.len()],
    /// What the router did not deliver, and which of the two reasons it was.
    /// A run that carried on past a frame it did not understand is still a
    /// healthy run, and still has to show what it walked past.
    /// `stray` is a well-formed frame aimed at something else, `refused` a
    /// datagram for a port this run does not hold, `mismatched` a datagram for
    /// a port it does hold but not from the peer bound to it.
    pub stray: u64,
    pub refused: u64,
    pub mismatched: u64,
    /// Expected traffic the router has nothing to route: client-withdrawal
    /// broadcasts. Printed beside `stray` so the two read differently.
    pub del_client: u64,
    /// The last frame the router left alone, so that a non-zero `stray` on a
    /// boot can be read as something rather than as a worry.
    pub last_stray: Option<router::Stray>,
}
pub struct Discovery {
    endpoint: Endpoint,
    router: Router,
    /// The WLFW server this run bound. The router keeps whatever the modem says
    /// is true now; this says what our MSA and handshake describe, which is the
    /// difference between a re-announcement and a service we no longer have.
    bound: Option<Server>,
    frames: VecDeque<Vec<u8>>,
    frame_bytes: usize,
    packets: VecDeque<Vec<u8>>,
    packet_bytes: usize,
    notified: bool,
    hello: bool,
    state: State,
    observed: Observed,
}
impl Discovery {
    /// The link's state for the owner's next run, between frames only: nothing queued to publish.
    pub fn save(&self, w: &mut crate::save::Writer) -> Result<()> {
        if !self.frames.is_empty() || !self.packets.is_empty() || matches!(self.state, State::Cold | State::Uncertain) {
            return Err(Error::Busy);
        }
        self.endpoint.save(w)?;
        self.router.save(w)?;
        w.option(self.bound, |w, s| {
            w.u32(s.service).u32(s.instance).u32(s.address.node).u32(s.address.port);
        })
        .bool(self.notified)
        .bool(self.hello)
        .u8(match self.state { State::Negotiating => 0, State::Looking => 1, _ => 2 });
        Ok(())
    }
    pub fn load(r: &mut crate::save::Reader<'_>) -> Result<Self> {
        let endpoint = Endpoint::load(r)?;
        let router = Router::load(r)?;
        let bound = r.option(|r| {
            Ok(Server { service: r.u32()?, instance: r.u32()?, address: Address { node: r.u32()?, port: r.u32()? } })
        })?;
        let notified = r.bool()?;
        let hello = r.bool()?;
        let state = match r.u8()? {
            0 => State::Negotiating,
            1 => State::Looking,
            2 => State::Found,
            _ => return Err(Error::Malformed),
        };
        let mut d = Self::new()?;
        d.endpoint = endpoint;
        d.router = router;
        d.bound = bound;
        d.notified = notified;
        d.hello = hello;
        d.state = state;
        Ok(d)
    }
    pub fn new() -> Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new(1)?,
            router: Router::new(LOCAL.node)?,
            bound: None,
            frames: VecDeque::new(),
            frame_bytes: 0,
            packets: VecDeque::new(),
            packet_bytes: 0,
            notified: false,
            hello: false,
            state: State::Cold,
            observed: Observed::default(),
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Cached parsed/publication observations only; no FIFO access.
    pub fn observed(&self) -> Observed {
        let mut observed = self.observed;
        observed.stray = self.router.stray();
        observed.refused = self.router.refused();
        observed.mismatched = self.router.mismatched();
        observed.del_client = self.router.del_client();
        observed.last_stray = self.router.last_stray();
        observed
    }
    pub fn local(&self) -> Address {
        LOCAL
    }
    pub fn server(&self) -> Option<Server> {
        if self.state == State::Found { self.bound } else { None }
    }
    pub fn quarantine(&mut self) {
        self.state = State::Uncertain;
    }
    fn frames(&mut self, frames: Vec<Vec<u8>>) -> Result<()> {
        let bytes = frames.iter().try_fold(0usize, |a, b| a.checked_add(b.len()).ok_or(Error::Range))?;
        if frames.iter().any(|b| b.is_empty() || b.len() > FRAME_MAX)
            || self.frames.len() + frames.len() > QUEUE_MAX
            || self.frame_bytes.checked_add(bytes).is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        self.frame_bytes += bytes;
        self.frames.extend(frames);
        Ok(())
    }
    fn packet(&mut self, mut bytes: Vec<u8>) -> Result<()> {
        let (kind, source, destination) = {
            let packet = Packet::parse(&bytes)?;
            (packet.kind, packet.source, packet.destination)
        };
        // This older peer's source has no NEW_LOOKUP control case. HELLO alone
        // triggers its real complete server list; do not probe command variants.
        if kind == 10 {
            return Ok(());
        }
        if !matches!(kind, 2 | 7) {
            return Err(Error::Correlation);
        }
        if bytes.len() > glink::PACKET_LIMIT
            || self.packets.len() == QUEUE_MAX
            || self.packet_bytes.checked_add(bytes.len()).is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        if source.port == qrtr::CONTROL_PORT {
            bytes[12..16].copy_from_slice(&LEGACY_CONTROL.to_le_bytes());
        }
        if destination.port == qrtr::CONTROL_PORT {
            bytes[28..32].copy_from_slice(&LEGACY_CONTROL.to_le_bytes());
        }
        // R11's first HELLO uses the zero-initialized remote_node_id, not its
        // send_hello_msg() dummy destination argument. Control handling learns
        // the peer from HELLO's source and does not route it as DATA.
        if kind == 2 && destination.node == qrtr::BROADCAST_NODE {
            bytes[24..28].copy_from_slice(&0u32.to_le_bytes());
        }
        self.packet_bytes += bytes.len();
        self.packets.push_back(bytes);
        Ok(())
    }
    pub fn begin(&mut self) -> Result<()> {
        if self.state != State::Cold {
            return Err(Error::Correlation);
        }
        let frame = self.endpoint.begin()?;
        self.frames(alloc::vec![frame])?;
        self.state = State::Negotiating;
        Ok(())
    }
    fn flush(&mut self, edge: &mut impl Edge) -> Result<()> {
        // Bounded queues: every successful iteration removes one whole frame.
        while let Some(frame) = self.frames.front() {
            match edge.write(frame) {
                Ok(()) => {
                    self.observed.tx = self.observed.tx.saturating_add(1);
                    self.frame_bytes -= self.frames.pop_front().unwrap().len();
                    self.notified = false;
                }
                Err(Error::Busy) => {
                    if !self.notified {
                        match edge.read_notification() {
                            Ok(()) => self.notified = true,
                            Err(Error::Busy) => {}
                            Err(e) => return Err(e),
                        }
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn transmit_packets(&mut self) -> Result<()> {
        if self.endpoint.state() != glink::State::Open {
            return Ok(());
        }
        // This private producer only queues bounded HELLO/flow-control packets.
        // Its reserve covers one complete52B QRTR packet plus GLINK headers.
        while let Some(packet) = self.packets.front() {
            if self.frames.len() + 2 > QUEUE_MAX || self.frame_bytes + packet.len() + 24 > BYTES_MAX {
                break;
            }
            match self.endpoint.send(packet) {
                Ok(frames) => {
                    self.frames(frames)?;
                    self.packet_bytes -= self.packets.pop_front().unwrap().len();
                }
                Err(Error::Busy) => {
                    match self.endpoint.request_intent(packet.len()) {
                        Ok(frame) => self.frames(alloc::vec![frame])?,
                        Err(Error::Busy) => {}
                        Err(e) => return Err(e),
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn received_packet(&mut self, mut bytes: Vec<u8>) -> Result<()> {
        // Canonicalize only the two source-defined control-port encodings.
        if bytes.first() == Some(&1) && bytes.len() >= 32 {
            for offset in [12, 28] {
                if u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) == LEGACY_CONTROL {
                    bytes[offset..offset + 4].copy_from_slice(&qrtr::CONTROL_PORT.to_le_bytes());
                }
            }
        } else if bytes.first() == Some(&3) && bytes.len() >= 16 {
            // R11 counts optional-header length in words; the generic modern
            // decoder has a different convention. This fixed v1 profile never
            // negotiates such options, so refuse them rather than misparse.
            if bytes[3] != 0 {
                return Err(Error::Unsupported);
            }
            for offset in [10, 14] {
                if u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()) == 0xffff {
                    bytes[offset..offset + 2].copy_from_slice(&0xfffeu16.to_le_bytes());
                }
            }
        }
        let (kind, source, destination) = {
            let header = Packet::parse(&bytes)?;
            (header.kind, header.source, header.destination)
        };
        if kind == 2
            && source.port == qrtr::CONTROL_PORT
            && destination.port == qrtr::CONTROL_PORT
            && destination.node == 0
        {
            // The same source-defined initial HELLO convention, receive side.
            // No DATA/server address or other control command is redirected.
            if bytes[0] == 1 {
                bytes[24..28].copy_from_slice(&LOCAL.node.to_le_bytes());
            } else {
                bytes[12..14].copy_from_slice(&(LOCAL.node as u16).to_le_bytes());
            }
        }
        let header = Packet::parse(&bytes)?;
        if header.kind == 4 && !self.hello {
            return Err(Error::Correlation);
        }
        let routed = self.router.route(&bytes)?;
        if header.kind == 2 {
            self.hello = true;
            self.observed.hello = true;
        }
        if header.kind == 4 {
            let server = Server::announcement(header)?;
            self.observed.last_server = Some(server);
            self.observed.servers = self.observed.servers.saturating_add(1);
            if server.service < 128 {
                self.observed.services[server.service as usize / 64] |= 1 << (server.service % 64);
            } else {
                self.observed.higher_services = self.observed.higher_services.saturating_add(1);
            }
            if server.service == qrtr::WLFW_SERVICE {
                self.observed.wlfw = Some(server);
            }
            if let Some(index) =
                NAMED_SERVICES.iter().position(|named| *named == server.service)
            {
                if self.observed.named[index].is_none() {
                    self.observed.named[index] = Some(server);
                }
            }
        }
        let event = match routed.event {
            router::Event::Announcement(announced) => {
                let server = announced.as_server();
                if !server.is_wlfw() {
                    // Another service on the link, or the Wi-Fi service at a
                    // version this handshake does not speak, is not this run's
                    // business. The router keeps it for a caller holding a port
                    // to it; announcing it changed nothing about ours.
                    None
                } else {
                    match self.bound {
                        // The same server announced again says nothing new.
                        Some(bound) if bound == server => None,
                        // A different WLFW server while we hold one means the
                        // modem restarted the service. Our MSA ranges, the
                        // handshake state and any firmware already loaded
                        // describe the old one, so this run is over - the same
                        // conclusion the single-service router reached.
                        Some(_) => return Err(Error::Duplicate),
                        None => {
                            if server.address.node == LOCAL.node
                                || server.address.node == qrtr::BROADCAST_NODE
                                || server.address.port == LEGACY_CONTROL
                                || server.address.port == u32::MAX
                            {
                                return Err(Error::Correlation);
                            }
                            self.bound = Some(server);
                            Some(server)
                        }
                    }
                }
            }
            router::Event::Withdrawal(gone) => {
                // A server record names exactly one server; the router marks a
                // node record with no service, because it names none and takes
                // every service on that node with it. Either way the run loses
                // the service only when the record reaches the server it bound:
                // the same conclusion the single-service router drew, and not a
                // moment before it.
                let node_record = gone.service == 0;
                let reaches = self.bound.is_some_and(|bound| {
                    (node_record && gone.node == bound.address.node) || bound == gone.as_server()
                });
                if reaches {
                    self.bound = None;
                    self.state = State::Looking;
                }
                None
            }
            router::Event::Data { .. } => return Err(Error::Correlation), // No QMI request exists in this milestone.
            _ => None,
        };
        for packet in routed.transmit {
            self.packet(packet)?;
        }
        if event.is_some() {
            self.state = State::Looking;
        } // Found is published only after queues/RX drain.
        Ok(())
    }
    fn poll_inner(&mut self, edge: &mut impl Edge) -> Result<Option<Server>> {
        if matches!(self.state, State::Cold | State::Uncertain) {
            return Err(Error::Uncertain);
        }
        self.transmit_packets()?;
        self.flush(edge)?;
        let available = edge.available()?;
        if available > glink::FIFO_BYTES - 8 || available & 7 != 0 {
            return Err(Error::Range);
        }
        if available == 0 {
            if self.hello
                && self.endpoint.state() == glink::State::Open
                && self.frames.is_empty()
                && self.packets.is_empty()
            {
                if let Some(server) = self.bound {
                    self.state = State::Found;
                    return Ok(Some(server));
                }
            }
            return Ok(None);
        }
        if available < 8 {
            return Ok(None);
        }
        let mut prefix = edge.peek(0, 8)?;
        let header = Header::parse(&prefix)?;
        self.observed.command = Some(header.command);
        if matches!(header.command, 9 | 12) {
            if available < 16 {
                return Ok(None);
            }
            prefix = edge.peek(0, 16)?;
        }
        let size = glink::wire_size(&prefix)?;
        if size > FRAME_MAX {
            return Err(Error::Length);
        }
        if size > available {
            return Ok(None);
        }
        let bytes = edge.peek(0, size)?;
        let effects = self.endpoint.receive(&bytes)?;
        self.frames(effects.transmit)?;
        edge.consume(size)?;
        self.observed.rx = self.observed.rx.saturating_add(1);
        match effects.event {
            Event::Opened => {
                self.state = State::Looking;
                for hello in self.router.begin()? {
                    self.packet(hello)?;
                }
            }
            Event::Packet(packet) => self.received_packet(packet)?,
            Event::ReadNotification => edge.kick()?,
            Event::Closed => return Err(Error::Uncertain),
            _ => {}
        }
        self.transmit_packets()?;
        self.flush(edge)?;
        Ok(None)
    }
    /// At most one inbound command, bounded queued writes. The actual kernel
    /// owner verifies its process, live MSS epoch/power/IRQ and finite deadline
    /// before every edge effect. A deadline never permits reconstruction/replay.
    pub fn poll(&mut self, edge: &mut impl Edge) -> Result<Option<Server>> {
        let result = self.poll_inner(edge);
        if result.is_err() {
            self.quarantine();
        }
        result
    }
}
