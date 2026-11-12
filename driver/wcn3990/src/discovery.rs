//! Fixed IPCRTR/WLFW discovery over a scoped kernel FIFO owner. No radio setup.
//! R11 sends its server list after HELLO and uses control port0000ffff. The
//! generic QRTR parser/router use canonical fffffffe; only this fixed bridge
//! translates control aliases. NEW_LOOKUP10 is not sent to the R11 peer.
#[path="discovery_tftp.rs"] pub mod firmware;
use crate::{
    Error, Result,
    glink::{self, Endpoint},
    qrtr::{self, Address, Packet, Server},
    router::{self, Router},
    pump::Pump,
};
use alloc::{collections::VecDeque, vec::Vec};
/// The byte-level channel a run drives. Named here as it has always been named
/// from outside; it lives with the pump that reads and writes it.
pub use crate::pump::Edge;

pub(crate) const FRAME_MAX: usize = glink::FIFO_BYTES - 16;
pub(crate) const QUEUE_MAX: usize = 128;
pub(crate) const BYTES_MAX: usize = 8 * glink::PACKET_LIMIT;
const LOCAL: Address = Address { node: 1, port: 1 };
const LEGACY_CONTROL: u32 = 0xffff;
/// Every successful write has published its head and kicked the fixed modem IPC.
/// Busy means nothing was published. Every other failure poisons this executor;
/// it must remain retained with its actual SMEM/epoch owner until reset.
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
    /// The GLINK channel, its bounded out-queues and the rules for taking one
    /// whole frame off the edge. Everything else in this type is QRTR and Wi-Fi
    /// meaning; the bytes live in `pump`, once, rather than here as well.
    pump: Pump,
    router: Router,
    /// The WLFW server this run bound. The router keeps whatever the modem says
    /// is true now; this says what our MSA and handshake describe, which is the
    /// difference between a re-announcement and a service we no longer have.
    bound: Option<Server>,
    hello: bool,
    state: State,
    observed: Observed,
}
impl Discovery {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pump: Pump::new(Endpoint::new(1)?, glink::wire_size),
            router: Router::new(LOCAL.node)?,
            bound: None,
            hello: false,
            state: State::Cold,
            observed: Observed::default(),
        })
    }
    /// The channel, for the firmware service that drives the same edge while it
    /// loads a modem. One owner of the queue, two producers, by agreement.
    pub fn endpoint(&self) -> &Endpoint {
        self.pump.endpoint()
    }
    pub fn endpoint_mut(&mut self) -> &mut Pump {
        &mut self.pump
    }
    /// Whether the channel still owes the peer anything. A caller with bulk of
    /// its own yields to this run's control replies by asking first.
    pub fn pending(&self) -> bool {
        self.pump.pending()
    }
    pub fn tx_drained(&self) -> bool {
        self.pump.tx_drained()
    }
    /// The transport's own counts, read when a run is reported rather than
    /// copied as it goes, so they cannot disagree with the state printed beside
    /// them.
    pub fn transport(&self) -> (u32, u32, Option<u16>) {
        (self.pump.rx, self.pump.tx, self.pump.command)
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Cached parsed/publication observations only; no FIFO access.
    pub fn observed(&self) -> Observed {
        let mut observed = self.observed;
        let (rx, tx, command) = self.transport();
        observed.rx = rx;
        observed.tx = tx;
        observed.command = command;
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
        self.pump.send(bytes)
    }
    pub fn begin(&mut self) -> Result<()> {
        if self.state != State::Cold {
            return Err(Error::Correlation);
        }
        self.pump.begin()?;
        self.state = State::Negotiating;
        Ok(())
    }
    fn flush(&mut self, edge: &mut impl Edge) -> Result<()> {
        self.pump.flush(edge).map(|_| ())
    }
    fn transmit_packets(&mut self) -> Result<()> {
        self.pump.transmit()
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
        match self.pump.read(edge)? {
            crate::pump::Read::Idle => {
                // Nothing was waiting, and nothing is owed: that is the moment a
                // found service may be published.
                if self.hello && !self.pump.pending() {
                    if let Some(server) = self.bound {
                        self.state = State::Found;
                        return Ok(Some(server));
                    }
                }
            }
            crate::pump::Read::Partial => {}
            // A transport-only frame: not the protocol, not idle. The run's own
            // order of serving and writing follows a read, as it did before the
            // pump existed, because that is what the peer's flow control expects.
            crate::pump::Read::Consumed => {}
            crate::pump::Read::Opened => {
                self.state = State::Looking;
                for hello in self.router.begin()? {
                    self.packet(hello)?;
                }
            }
            crate::pump::Read::Packet(packet) => self.received_packet(packet)?,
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
