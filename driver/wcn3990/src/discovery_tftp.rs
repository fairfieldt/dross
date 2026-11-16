//! Mandatory exact-asset firmware service, child of the real discovery executor.
//! No filesystem/packet selector is exposed through the kernel ABI.
use super::*;
use crate::{
    file_service::{self as files, Memory as FileMemory, Services},
    handshake::{self, Action, Handshake},
    rfs_request, servreg,
    tftp::{self, Ack, Block, ReadRequest, Reader, Writer},
    wlan_asset::{ImmutableSource, Verified},
    wlfw::MsaRange,
};
const LISTENER: u32 = 2;
const FIRST_TRANSFER: u32 = 3;
const TRANSFER_LIMIT: usize = 64;
const ACTIVE_LIMIT: usize = 4;
#[derive(Clone, Copy)]
enum Sent {
    Advertisement,
    LocatorAdvertisement,
    RmtfsAdvertisement,
    RfsaAdvertisement,
    FilesReply(files::Ticket, u32),
    LocatorReply(servreg::Ticket),
    Oack(usize),
    Data(usize, u16, usize),
    Reject(usize),
    WriteAck(usize),
    Control,
    /// A datagram from a client port (QRTR_SEND).
    Client,
}
struct Message {
    bytes: Vec<u8>,
    sent: Sent,
}
struct Frame {
    bytes: Vec<u8>,
    sent: Option<Sent>,
}
struct Transfer {
    peer: Address,
    local: u32,
    reader: Option<Reader>,
    writer: Option<Writer>,
    plans: VecDeque<Block>,
    incoming: VecDeque<Vec<u8>>,
    done: bool,
    /// When the last DATA block was published, when an ACK not yet acted on
    /// arrived, and when the ACK that opened the current window arrived.
    sent_at: u64,
    ack_at: Option<u64>,
    answer_from: Option<u64>,
}
/// Where a read transfer's time goes, in nanoseconds of the edge's clock:
/// waiting for the modem's ACK after a window's last block, answering an ACK
/// with the next window's first block, and waiting for a GLINK intent.
#[derive(Clone, Copy, Debug, Default)]
pub struct TftpTiming {
    pub blocks: u32,
    pub acks: u32,
    pub ack_wait_ns: u64,
    pub ack_wait_max_ns: u64,
    pub answer_ns: u64,
    pub answer_max_ns: u64,
    pub intent_requests: u32,
    pub intent_ns: u64,
}
#[derive(Clone,Copy,Debug)]
pub struct PacketMeta{pub kind:u32,pub source:Address,pub destination:Address,pub bytes:usize,pub qmi:Option<(u8,u16,u16,u16)>}
#[derive(Clone, Copy, Debug, Default)]
pub struct FirmwareObserved {
    pub advertised: bool,
    pub locator_advertised: bool,
    pub locator_requests: u32,
    pub locator_sent: u32,
    pub locator_query: Option<servreg::QueryObserved>,
    pub rmtfs_advertised: bool,
    pub rmtfs_requests: u32,
    pub rmtfs_sent: u32,
    pub rfsa_advertised: bool,
    pub rfsa_requests: u32,
    pub rfsa_sent: u32,
    pub last_request: Option<rfs_request::Observed>,
    pub requests: u32,
    pub rejected: u32,
    pub sent_bytes: u64,
    pub finished: u32,
    pub written: u32,
    pub raw: Option<Error>,
    pub failure_stage:&'static str,
    pub last_parsed_packet:Option<PacketMeta>,
    pub files_diagnostic:files::Diagnostic,
    pub last_glink:Option<(u16,u16,u32)>,
    /// TFTP requests naming a bdwlan.* board file (refused; board data goes over WLFW).
    pub board_requests: u32,
    pub control_sent: u32,
    /// Datagrams client ports sent and were delivered, for QRTR_OPEN holders.
    pub client_sent: u32,
    pub client_received: u32,
    /// What the QRTR router left alone, and why. A run that carried on past a
    /// frame it did not understand is still a healthy run, and still has to
    /// show what it walked past: `stray` a well-formed frame aimed at something
    /// else, `refused` a datagram for a port this run does not hold,
    /// `mismatched` a datagram for a port it does hold but not from the peer
    /// bound to it.
    pub stray: u64,
    pub refused: u64,
    pub mismatched: u64,
    /// Client-withdrawal broadcasts: expected, not ours to route, and not a
    /// stray. Printed with them so a run reads as two different things.
    pub del_client: u64,
    /// The last frame the router left alone. Read with `stray`, never instead of it.
    pub last_stray: Option<router::Stray>,
    pub tftp: TftpTiming,
}
pub struct FirmwareDiscovery<S: ImmutableSource, F: Services> {
    protocol: Discovery,
    asset: Verified<S>,
    peer: Option<u32>,
    locator: Option<servreg::Ledger>,
    files: F,
    advertisement_queued: bool,
    messages: VecDeque<Message>,
    message_bytes: usize,
    frames: VecDeque<Frame>,
    transfers: Vec<Transfer>,
    observed: FirmwareObserved,
    control: Option<Handshake>,
    clock: u64,
    /// The edge's clock when the frame being handled was read, and when the
    /// pending GLINK intent request was published.
    rx_at: u64,
    intent_at: Option<u64>,
}
impl<S: ImmutableSource, F: Services> FirmwareDiscovery<S, F> {
    pub fn new(asset: Verified<S>, files: F) -> Result<Self> {
        Ok(Self {
            protocol: Discovery::new()?,
            asset,
            peer: None,
            locator: None,
            files,
            advertisement_queued: false,
            messages: VecDeque::new(),
            message_bytes: 0,
            frames: VecDeque::new(),
            transfers: Vec::new(),
            observed: FirmwareObserved::default(),
            control: None,
            clock: 0,
            rx_at: 0,
            intent_at: None,
        })
    }
    /// Start the WLFW client on the discovered server. File services keep running.
    pub fn begin_handshake(&mut self, grant: MsaRange, now: u64, deadline: u64) -> Result<()> {
        let server = self.server().ok_or(Error::Correlation)?;
        if self.control.is_some() {
            return Err(Error::Busy);
        }
        let local = Address { node: LOCAL.node, port: handshake::CLIENT_PORT };
        self.control = Some(Handshake::new(local, server, grant, now, deadline)?);
        self.clock = now;
        Ok(())
    }
    pub fn handshake(&self) -> Option<&Handshake> {
        self.control.as_ref()
    }
    pub fn handshake_mut(&mut self) -> Option<&mut Handshake> {
        self.control.as_mut()
    }
    /// A local port bound to a service the modem has announced on this link.
    /// Refused while the service is unannounced: a client that waits for one
    /// asks again after more serving, rather than holding a port to nothing.
    pub fn open_port(&mut self, service: u32) -> Result<u32> {
        if matches!(self.protocol.state, State::Cold | State::Uncertain) {
            return Err(Error::Uncertain);
        }
        if self.protocol.router.find(service).is_none() {
            return Err(Error::Missing);
        }
        self.protocol.router.open(service)
    }
    /// One datagram from a held port to its service, queued behind the file
    /// services' traffic and written by the next `poll`.
    pub fn send_port(&mut self, port: u32, body: &[u8]) -> Result<()> {
        if matches!(self.protocol.state, State::Cold | State::Uncertain) {
            return Err(Error::Uncertain);
        }
        let bytes = self.protocol.router.send(port, body, false)?;
        self.message(bytes, Sent::Client)
    }
    /// The oldest datagram queued for a held port, if any.
    pub fn receive_port(&mut self, port: u32) -> Result<Option<Vec<u8>>> {
        Ok(self.protocol.router.receive(port)?.map(|(_, body)| body))
    }
    /// The link's state for the owner's next run (the modem service's handoff). Only between requests: nothing
    /// queued or half published, every file transfer finished, the file and locator services drained, and no
    /// WLFW handshake in this link (that client is the Wi-Fi service's). Busy otherwise; the owner serves on and
    /// asks again. The files' own state is the caller's to save (`files`).
    pub fn save(&self, w: &mut crate::save::Writer) -> Result<()> {
        if !self.messages.is_empty()
            || !self.frames.is_empty()
            || self.control.is_some()
            || self.intent_at.is_some()
            || !self.files.drained()
            || self.locator.as_ref().is_some_and(|l| !l.drained())
            || !self.protocol.endpoint.tx_drained()
            || self.transfers.iter().any(|t| !t.done || !t.incoming.is_empty() || !t.plans.is_empty())
        {
            return Err(Error::Busy);
        }
        self.protocol.save(w)?;
        w.option(self.peer, |w, p| {
            w.u32(p);
        });
        match &self.locator {
            Some(l) => {
                w.u8(1);
                l.save(w)?;
            }
            None => {
                w.u8(0);
            }
        }
        let o = &self.observed;
        w.bool(self.advertisement_queued)
            .bool(o.advertised)
            .bool(o.locator_advertised)
            .bool(o.rmtfs_advertised)
            .bool(o.rfsa_advertised);
        w.u32(self.transfers.len() as u32);
        for t in &self.transfers {
            w.u32(t.peer.node).u32(t.peer.port).u32(t.local);
        }
        Ok(())
    }
    /// The link `save` wrote, with the same wlanmdsp and the files service restored by the caller.
    pub fn load(r: &mut crate::save::Reader<'_>, asset: Verified<S>, files: F) -> Result<Self> {
        let protocol = Discovery::load(r)?;
        let mut link = Self::new(asset, files)?;
        link.protocol = protocol;
        link.peer = r.option(|r| r.u32())?;
        link.locator = match r.u8()? {
            0 => None,
            1 => Some(servreg::Ledger::load(r)?),
            _ => return Err(Error::Malformed),
        };
        link.advertisement_queued = r.bool()?;
        link.observed.advertised = r.bool()?;
        link.observed.locator_advertised = r.bool()?;
        link.observed.rmtfs_advertised = r.bool()?;
        link.observed.rfsa_advertised = r.bool()?;
        for _ in 0..r.count(TRANSFER_LIMIT)? {
            let peer = Address { node: r.u32()?, port: r.u32()? };
            let local = r.u32()?;
            // A finished transfer: its port stays taken, and anything more on it is refused as before.
            link.transfers.push(Transfer {
                peer,
                local,
                reader: None,
                writer: None,
                plans: VecDeque::new(),
                incoming: VecDeque::new(),
                done: true,
                sent_at: 0,
                ack_at: None,
                answer_from: None,
            });
        }
        Ok(link)
    }
    /// Every port clients hold on this link's router (`QRTR_OPEN` holders, the endpoint's clients, location), for an
    /// owner that resumed the link and has to give up the ones whose holders went with the last run.
    pub fn client_ports(&self) -> Vec<u32> {
        self.protocol.router.ports().iter().map(|p| p.number).collect()
    }
    /// The file services, for the owner's handoff.
    pub fn files(&self) -> &F {
        &self.files
    }
    /// Give up a held port and what is queued for it.
    pub fn close_port(&mut self, port: u32) -> Result<()> {
        self.protocol.router.close(port)
    }
    /// Indications dropped from a held port's full queue.
    pub fn port_dropped(&self, port: u32) -> u64 {
        self.protocol.router.port(port).map_or(0, |p| p.dropped_indications)
    }
    /// Advance the WLFW client. Requests are queued behind file traffic and leave
    /// through the same ordered GLINK publication; SCM and board data go to the caller.
    pub fn handshake_next(&mut self, now: u64) -> Result<Action> {
        self.clock = now;
        let control = self.control.as_mut().ok_or(Error::Missing)?;
        match control.next(now)? {
            Action::Send(bytes) => {
                self.message(bytes, Sent::Control)?;
                Ok(Action::Wait)
            }
            action => Ok(action),
        }
    }
    pub fn begin(&mut self) -> Result<()> {
        self.protocol.begin()
    }
    pub fn state(&self) -> State {
        self.protocol.state()
    }
    pub fn server(&self) -> Option<Server> {
        self.protocol.server()
    }
    pub fn observed(&self) -> Observed {
        self.protocol.observed()
    }
    pub fn firmware_observed(&self) -> FirmwareObserved {
        // The router's own counts are read when asked, not copied at the time:
        // they are what a run is judged on, and they must not lag the state it
        // is printed beside.
        let mut observed = self.observed;
        let qrtr = self.protocol.observed();
        observed.stray = qrtr.stray;
        observed.refused = qrtr.refused;
        observed.mismatched = qrtr.mismatched;
        observed.del_client = qrtr.del_client;
        observed.last_stray = qrtr.last_stray;
        observed
    }
    fn message(&mut self, bytes: Vec<u8>, sent: Sent) -> Result<()> {
        if bytes.len() > glink::PACKET_LIMIT
            || self.messages.len() >= QUEUE_MAX
            || self
                .message_bytes
                .checked_add(bytes.len())
                .is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        self.message_bytes += bytes.len();
        self.messages.push_back(Message { bytes, sent });
        Ok(())
    }
    fn data_message(&mut self, index: usize, body: Vec<u8>, sent: Sent) -> Result<()> {
        let t = self.transfers.get(index).ok_or(Error::Missing)?;
        let bytes = Packet {
            kind: 1,
            source: Address {
                node: LOCAL.node,
                port: t.local,
            },
            destination: t.peer,
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        self.message(bytes, sent)
    }
    fn advertise(&mut self) -> Result<()> {
        if self.advertisement_queued {
            return Ok(());
        }
        let peer = self.peer.ok_or(Error::Missing)?;
        let mut body = Vec::with_capacity(20);
        for w in [4, tftp::SERVICE, tftp::VERSION as u32, LOCAL.node, LISTENER] {
            body.extend_from_slice(&w.to_le_bytes())
        }
        let mut bytes = Packet {
            kind: 4,
            source: Address {
                node: LOCAL.node,
                port: qrtr::CONTROL_PORT,
            },
            destination: Address {
                node: peer,
                port: qrtr::CONTROL_PORT,
            },
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        for offset in [12, 28] {
            bytes[offset..offset + 4].copy_from_slice(&LEGACY_CONTROL.to_le_bytes())
        }
        self.message(bytes, Sent::Advertisement)?;
        let mut body = Vec::with_capacity(20);
        for w in [
            4,
            servreg::SERVICE,
            servreg::RAW_INSTANCE,
            LOCAL.node,
            servreg::LISTENER,
        ] {
            body.extend_from_slice(&w.to_le_bytes())
        }
        let mut bytes = Packet {
            kind: 4,
            source: Address {
                node: LOCAL.node,
                port: qrtr::CONTROL_PORT,
            },
            destination: Address {
                node: peer,
                port: qrtr::CONTROL_PORT,
            },
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        for offset in [12, 28] {
            bytes[offset..offset + 4].copy_from_slice(&LEGACY_CONTROL.to_le_bytes())
        }
        self.message(bytes, Sent::LocatorAdvertisement)?;
        let mut body = Vec::with_capacity(20);
        for w in [4, 14, 1, LOCAL.node, files::RMTFS_PORT] {
            body.extend_from_slice(&w.to_le_bytes())
        }
        let mut bytes = Packet {
            kind: 4,
            source: Address {
                node: LOCAL.node,
                port: qrtr::CONTROL_PORT,
            },
            destination: Address {
                node: peer,
                port: qrtr::CONTROL_PORT,
            },
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        for offset in [12, 28] {
            bytes[offset..offset + 4].copy_from_slice(&LEGACY_CONTROL.to_le_bytes());
        }
        self.message(bytes, Sent::RmtfsAdvertisement)?;
        let mut body = Vec::with_capacity(20);
        for w in [4, 28, 257, LOCAL.node, files::RFSA_PORT] {
            body.extend_from_slice(&w.to_le_bytes())
        }
        let mut bytes = Packet {
            kind: 4,
            source: Address {
                node: LOCAL.node,
                port: qrtr::CONTROL_PORT,
            },
            destination: Address {
                node: peer,
                port: qrtr::CONTROL_PORT,
            },
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        for offset in [12, 28] {
            bytes[offset..offset + 4].copy_from_slice(&LEGACY_CONTROL.to_le_bytes());
        }
        self.message(bytes, Sent::RfsaAdvertisement)?;

        self.advertisement_queued = true;
        Ok(())
    }
    fn finish(&mut self, sent: Sent, now: u64) -> Result<()> {
        match sent {
            Sent::Advertisement => self.observed.advertised = true,
            Sent::LocatorAdvertisement => self.observed.locator_advertised = true,
            Sent::RmtfsAdvertisement => self.observed.rmtfs_advertised = true,
            Sent::RfsaAdvertisement => self.observed.rfsa_advertised = true,
            Sent::FilesReply(ticket, local) => {
                self.observed.failure_stage="file/send-receipt";
                self.files.sent(ticket)?;
                if local == files::RMTFS_PORT {
                    self.observed.rmtfs_sent = self.observed.rmtfs_sent.saturating_add(1)
                } else {
                    self.observed.rfsa_sent = self.observed.rfsa_sent.saturating_add(1)
                }
            }
            Sent::LocatorReply(ticket) => {
                self.observed.failure_stage="locator/send-receipt";
                self.locator.as_mut().ok_or(Error::Missing)?.sent(ticket)?;
                self.observed.locator_query = self.locator.as_ref().and_then(|l| l.last_query());
                self.observed.locator_sent = self.observed.locator_sent.saturating_add(1);
            }
            Sent::Oack(i) => {
                let t = self.transfers.get_mut(i).ok_or(Error::Missing)?;
                t.reader.as_mut().ok_or(Error::Missing)?.sent(0)?;
                t.sent_at = now;
            }
            Sent::Data(i, n, bytes) => {
                let t = self.transfers.get_mut(i).ok_or(Error::Missing)?;
                t.reader.as_mut().ok_or(Error::Missing)?.sent(n)?;
                t.sent_at = now;
                let timing = &mut self.observed.tftp;
                timing.blocks = timing.blocks.saturating_add(1);
                if let Some(from) = t.answer_from.take() {
                    let ns = now.saturating_sub(from);
                    timing.answer_ns = timing.answer_ns.saturating_add(ns);
                    timing.answer_max_ns = timing.answer_max_ns.max(ns);
                }
                self.observed.sent_bytes = self.observed.sent_bytes.saturating_add(bytes as u64)
            }
            Sent::Reject(i) => self.transfers.get_mut(i).ok_or(Error::Missing)?.done = true,
            Sent::WriteAck(_) => {}
            Sent::Control => self.observed.control_sent = self.observed.control_sent.saturating_add(1),
            Sent::Client => self.observed.client_sent = self.observed.client_sent.saturating_add(1),
        }
        Ok(())
    }
    fn flush(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<()> {
        // Source protocol control replies retain priority. One immutable TFTP
        // packet at a time owns its endpoint intent and ordered fragments.
        self.protocol.transmit_packets()?;
        self.protocol.flush(edge)?;
        if !self.protocol.frames.is_empty() || !self.protocol.packets.is_empty() {
            return Ok(());
        }
        if self.frames.is_empty() {
            if let Some(message) = self.messages.front() {
                self.observed.failure_stage="GLINK/data-prepare";
                match self.protocol.endpoint.send(&message.bytes) {
                    Ok(frames) => {
                        if let Some(at) = self.intent_at.take() {
                            let timing = &mut self.observed.tftp;
                            timing.intent_ns = timing.intent_ns.saturating_add(edge.now().saturating_sub(at));
                        }
                        if frames.len() > QUEUE_MAX
                            || frames.iter().any(|f| f.is_empty() || f.len() > FRAME_MAX)
                        {
                            return Err(Error::Range);
                        }
                        let message = self.messages.pop_front().unwrap();
                        self.message_bytes -= message.bytes.len();
                        let count = frames.len();
                        for (i, bytes) in frames.into_iter().enumerate() {
                            self.frames.push_back(Frame {
                                bytes,
                                sent: (i + 1 == count).then_some(message.sent),
                            })
                        }
                    }
                    Err(Error::Busy) => {
                        match self.protocol.endpoint.request_intent(message.bytes.len()) {
                            Ok(frame) => {
                                self.protocol.frames(alloc::vec![frame])?;
                                let timing = &mut self.observed.tftp;
                                timing.intent_requests = timing.intent_requests.saturating_add(1);
                                self.intent_at.get_or_insert(edge.now());
                            }
                            Err(Error::Busy) => {}
                            Err(e) => return Err(e),
                        }
                        self.protocol.flush(edge)?;
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        while let Some(frame) = self.frames.front() {
            self.observed.failure_stage="GLINK/data-publish";
            match Edge::write(edge, &frame.bytes) {
                Ok(()) => {
                    let frame = self.frames.pop_front().unwrap();
                    self.protocol.observed.tx = self.protocol.observed.tx.saturating_add(1);
                    self.protocol.notified = false;
                    if let Some(sent) = frame.sent {
                        self.finish(sent, edge.now())?
                    }
                }
                Err(Error::Busy) => {
                    if !self.protocol.notified {
                        match edge.read_notification() {
                            Ok(()) => self.protocol.notified = true,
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
    fn reject(&mut self, index: usize, code: u16, message: &[u8]) -> Result<()> {
        let mut body = alloc::vec![0, 5];
        body.extend_from_slice(&code.to_be_bytes());
        body.extend_from_slice(message);
        body.push(0);
        self.observed.rejected = self.observed.rejected.saturating_add(1);
        self.data_message(index, body, Sent::Reject(index))
    }
    fn rrq(&mut self, packet: Packet<'_>) -> Result<()> {
        let request = rfs_request::inspect(packet.body);
        if request.path == rfs_request::Path::BoardData {
            self.observed.board_requests = self.observed.board_requests.saturating_add(1);
        }
        self.observed.last_request = Some(request);
        if !self.observed.advertised || self.transfers.len() >= TRANSFER_LIMIT {
            return Err(Error::Range);
        }
        if self
            .transfers
            .iter()
            .any(|t| !t.done && t.peer == packet.source)
        {
            return Err(Error::Correlation);
        }
        let index = self.transfers.len();
        let active = self.transfers.iter().filter(|t| !t.done).count();
        self.transfers.push(Transfer {
            peer: packet.source,
            local: FIRST_TRANSFER + index as u32,
            reader: None,
            writer: None,
            plans: VecDeque::new(),
            incoming: VecDeque::new(),
            done: false,
            sent_at: 0,
            ack_at: None,
            answer_from: None,
        });
        self.observed.requests = self.observed.requests.saturating_add(1);
        if active >= ACTIVE_LIMIT {
            return self.reject(index, 0, b"Resources temporarily unavailable");
        }
        if packet.body.len() < 2 {
            return self.reject(index, 4, b"Malformed request");
        }
        if packet.body[..2] == [0, 2] {
            // tqftpserv answers a path it cannot open with EACCESS.
            let writer = match Writer::new(packet.body) {
                Ok(writer) => writer,
                Err(Error::Missing) => return self.reject(index, 2, b"Access violation"),
                Err(Error::Unsupported) => return self.reject(index, 4, b"Only octet mode supported"),
                Err(Error::Length) => return Err(Error::Length),
                Err(_) => return self.reject(index, 8, b"Option negotiation failed"),
            };
            let reply = writer.first_reply()?;
            self.transfers[index].writer = Some(writer);
            return self.data_message(index, reply, Sent::WriteAck(index));
        }
        if packet.body[..2] != [0, 1] {
            return self.reject(index, 4, b"Illegal TFTP operation");
        }
        let request = match ReadRequest::parse(packet.body) {
            Ok(request) => request,
            Err(Error::Missing) => return self.reject(index, 1, b"File not found"),
            Err(Error::Unsupported) => return self.reject(index, 4, b"Only octet mode supported"),
            Err(Error::Length) => return Err(Error::Length),
            Err(_) => return self.reject(index, 8, b"Option negotiation failed"),
        };
        let reader = match Reader::new(request, self.asset.len()) {
            Ok(reader) => reader,
            Err(_) => return self.reject(index, 8, b"Option negotiation failed"),
        };
        self.transfers[index].reader = Some(reader);
        self.prepare(index)
    }
    fn prepare(&mut self, index: usize) -> Result<()> {
        let reader = self.transfers[index]
            .reader
            .as_mut()
            .ok_or(Error::Missing)?;
        // An option-bearing RRQ first publishes OACK. A no-option RRQ directly
        // prepares DATA. Neither route publishes or cancels unknown wire effects.
        match reader.prepare_oack() {
            Ok(bytes) => {
                reader.publish()?;
                self.data_message(index, bytes, Sent::Oack(index))
            }
            Err(Error::Correlation) => self.window(index),
            Err(e) => Err(e),
        }
    }
    fn window(&mut self, index: usize) -> Result<()> {
        let transfer = &mut self.transfers[index];
        let reader = transfer.reader.as_mut().ok_or(Error::Missing)?;
        let plans = reader.prepare_window()?;
        reader.publish()?;
        transfer.plans = plans.into();
        Ok(())
    }
    fn service(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<()> {
        // Do not process an ACK while another packet is partially published.
        // Its old response stays bounded and retained until that receipt exists.
        if !self.frames.is_empty() || !self.messages.is_empty() {
            return Ok(());
        }
        for i in 0..self.transfers.len() {
            let transfer = &mut self.transfers[i];
            if let Some(writer) = transfer.writer.as_mut() {
                // One ACK at a time, so each is published before the next DATA.
                if let Some(bytes) = transfer.incoming.pop_front() {
                    let was_complete = writer.complete();
                    let reply = writer.accept(&bytes)?;
                    if writer.complete() && !was_complete {
                        transfer.done = true;
                        self.observed.written = self.observed.written.saturating_add(1);
                    }
                    if let Some(reply) = reply {
                        self.data_message(i, reply, Sent::WriteAck(i))?;
                        return Ok(());
                    }
                }
                continue;
            }
            while let Some(bytes) = self.transfers[i].incoming.pop_front() {
                let transfer = &mut self.transfers[i];
                let reader = transfer.reader.as_mut().ok_or(Error::Correlation)?;
                let ack = reader.accept(&bytes)?;
                if let Some(at) = transfer.ack_at.take() {
                    if !matches!(ack, Ack::Duplicate) {
                        let ns = at.saturating_sub(transfer.sent_at);
                        let timing = &mut self.observed.tftp;
                        timing.acks = timing.acks.saturating_add(1);
                        timing.ack_wait_ns = timing.ack_wait_ns.saturating_add(ns);
                        timing.ack_wait_max_ns = timing.ack_wait_max_ns.max(ns);
                        transfer.answer_from = matches!(ack, Ack::Next).then_some(at);
                    }
                }
                match ack {
                    Ack::Duplicate => {}
                    Ack::Complete => {
                        self.transfers[i].done = true;
                        self.transfers[i].plans.clear();
                        self.observed.finished = self.observed.finished.saturating_add(1)
                    }
                    Ack::Next => {
                        self.transfers[i].plans.clear();
                        self.window(i)?
                    }
                }
            }
        }
        if !self.messages.is_empty() {
            return Ok(());
        }
        self.observed.failure_stage="file/commit";
        if let Some(reply) = self.files.poll(edge)? {
            let bytes = Packet {
                kind: 1,
                source: Address {
                    node: LOCAL.node,
                    port: reply.local,
                },
                destination: reply.peer,
                confirm_rx: false,
                body: &reply.bytes,
            }
            .encode()?;
            self.message(bytes, Sent::FilesReply(reply.ticket, reply.local))?;
            return Ok(());
        }
        for i in 0..self.transfers.len() {
            if let Some(block) = self.transfers[i].plans.pop_front() {
                let mut data = alloc::vec![0;block.bytes];
                self.asset.read(block.offset, &mut data)?;
                self.data_message(
                    i,
                    block.encode(&data)?,
                    Sent::Data(i, block.number, block.bytes),
                )?;
                break;
            }
        }
        Ok(())
    }
    fn packet(&mut self, bytes: Vec<u8>) -> Result<()> {
        self.observed.failure_stage="QRTR/parse";
        let rx_at = self.rx_at;
        let packet = Packet::parse(&bytes)?;
        let qmi=if [files::RMTFS_PORT,files::RFSA_PORT,servreg::LISTENER].contains(&packet.destination.port){files::RequestMeta::capture(packet.destination.port,packet.source,packet.body).header}else{None};
        self.observed.last_parsed_packet=Some(PacketMeta{kind:packet.kind,source:packet.source,destination:packet.destination,bytes:packet.body.len(),qmi});
        self.observed.failure_stage="QRTR/control";
        if bytes[0] == 3 && bytes[3] != 0 {
            return Err(Error::Unsupported);
        }
        if packet.kind != 1 {
            if packet.kind == 3 {
                return Err(Error::Uncertain);
            }
            let peer = packet.source.node;
            let hello = packet.kind == 2;
            self.protocol.received_packet(bytes)?;
            if hello {
                if self.peer.is_some_and(|p| p != peer) {
                    return Err(Error::Correlation);
                }
                if self.peer.is_none() {
                    self.locator = Some(servreg::Ledger::new(peer));
                    self.files.bind(peer)?;
                }
                self.peer = Some(peer);
                self.advertise()?
            }
            return Ok(());
        }
        self.observed.failure_stage="QRTR/data-admission";
        if Some(packet.source.node) != self.peer
            || packet.destination.node != LOCAL.node
            || [0, LEGACY_CONTROL, qrtr::CONTROL_PORT, u32::MAX].contains(&packet.source.port)
        {
            return Err(Error::Correlation);
        }
        if packet.destination.port == servreg::LISTENER {
            if !self.observed.locator_advertised {
                return Err(Error::Correlation);
            }
            let locator = self.locator.as_mut().ok_or(Error::Missing)?;
            self.observed.failure_stage="locator/receive";
            let ticket = locator.receive(packet.source, packet.body)?;
            self.observed.locator_query = locator.last_query();
            self.observed.locator_requests = self.observed.locator_requests.saturating_add(1);
            if let Some(ticket) = ticket {
                // Begin before any QRTR/GLINK publication. Retain the ledger
                // response until its actual final successful fragment receipt.
                let (peer, body) = locator.begin(ticket)?;
                let bytes = Packet {
                    kind: 1,
                    source: Address {
                        node: LOCAL.node,
                        port: servreg::LISTENER,
                    },
                    destination: peer,
                    confirm_rx: false,
                    body,
                }
                .encode()?;
                self.message(bytes, Sent::LocatorReply(ticket))?;
            }
        } else if [files::RMTFS_PORT, files::RFSA_PORT].contains(&packet.destination.port) {
            self.observed.failure_stage="file/advertisement-admission";
            if (packet.destination.port == files::RMTFS_PORT && !self.observed.rmtfs_advertised)
                || (packet.destination.port == files::RFSA_PORT && !self.observed.rfsa_advertised)
            {
                return Err(Error::Correlation);
            }
            self.observed.failure_stage="file/receive";
            self.files
                .receive(packet.destination.port, packet.source, packet.body)?;
            if packet.destination.port == files::RMTFS_PORT {
                self.observed.rmtfs_requests = self.observed.rmtfs_requests.saturating_add(1)
            } else {
                self.observed.rfsa_requests = self.observed.rfsa_requests.saturating_add(1)
            }
        } else if packet.destination.port == LISTENER {
            self.rrq(packet)?
        } else if packet.destination.port == handshake::CLIENT_PORT && self.control.is_some() {
            if packet.source != self.server().ok_or(Error::Correlation)?.address {
                return Err(Error::Correlation);
            }
            let now = self.clock;
            self.control.as_mut().ok_or(Error::Missing)?.receive(&bytes, now);
        } else if packet.destination.port >= router::FIRST_CLIENT_PORT {
            // A datagram for a port a client holds (QRTR_OPEN). The router queues
            // it and answers confirm_rx itself, so this returns before the shared
            // RESUME_TX below; a port it does not hold is counted and left alone.
            self.observed.failure_stage = "qrtr/client";
            let routed = self.protocol.router.route(&bytes)?;
            if matches!(routed.event, router::Event::Data { .. }) {
                self.observed.client_received = self.observed.client_received.saturating_add(1);
            }
            for out in routed.transmit {
                self.protocol.packet(out)?;
            }
            return Ok(());
        } else {
            let index = packet
                .destination
                .port
                .checked_sub(FIRST_TRANSFER)
                .ok_or(Error::Correlation)? as usize;
            let transfer = self.transfers.get_mut(index).ok_or(Error::Correlation)?;
            // ACKs to a reader are 4 bytes; DATA to the writer is at most a
            // 64 KiB block, which Writer bounds again by its negotiated size.
            let limit = if transfer.writer.is_some() { 4 + 65464 } else { 128 };
            if transfer.local != packet.destination.port
                || transfer.peer != packet.source
                || (transfer.done && transfer.writer.is_none())
                || (transfer.reader.is_none() && transfer.writer.is_none())
                || packet.body.len() > limit
                || transfer.incoming.len() >= 8
            {
                return Err(Error::Correlation);
            }
            if transfer.reader.is_some() && transfer.ack_at.is_none() {
                transfer.ack_at = Some(rx_at);
            }
            transfer.incoming.push_back(packet.body.to_vec());
        }
        if packet.confirm_rx {
            self.protocol.packet(qrtr::resume(
                Address {
                    node: LOCAL.node,
                    port: packet.destination.port,
                },
                packet.source,
            )?)?
        }
        Ok(())
    }
    fn poll_inner(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<Option<Server>> {
        if matches!(self.protocol.state, State::Cold | State::Uncertain) {
            return Err(Error::Uncertain);
        }
        self.service(edge)?;
        self.flush(edge)?;
        let available = edge.available()?;
        if available > glink::FIFO_BYTES - 8 || available & 7 != 0 {
            return Err(Error::Range);
        }
        if available == 0 {
            if self.observed.advertised
                && self.observed.locator_advertised
                && self.observed.rmtfs_advertised
                && self.observed.rfsa_advertised
                && self.files.drained()
                && self.locator.as_ref().is_some_and(|l| l.drained())
                && self.protocol.hello
                && self.protocol.endpoint.state() == glink::State::Open
                && self.protocol.endpoint.tx_drained()
                && self.protocol.frames.is_empty()
                && self.protocol.packets.is_empty()
                && self.messages.is_empty()
                && self.frames.is_empty()
                && self.transfers.iter().all(|t| t.done)
            {
                if let Some(server) = self.protocol.bound {
                    self.protocol.state = State::Found;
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
        self.protocol.observed.command = Some(header.command);
        if matches!(header.command, 9 | 12) {
            if available < 16 {
                return Ok(None);
            }
            prefix = edge.peek(0, 16)?
        }
        let size = glink::wire_size(&prefix)?;
        if size > FRAME_MAX {
            return Err(Error::Length);
        }
        if size > available {
            return Ok(None);
        }
        let bytes = edge.peek(0, size)?;
        self.rx_at = edge.now();
        self.observed.failure_stage="GLINK/receive";
        self.observed.last_glink=Some((header.command,header.channel,header.value));
        let effects = self.protocol.endpoint.receive(&bytes)?;
        self.protocol.frames(effects.transmit)?;
        edge.consume(size)?;
        self.protocol.observed.rx = self.protocol.observed.rx.saturating_add(1);
        match effects.event {
            Event::Opened => {
                self.protocol.state = State::Looking;
                for hello in self.protocol.router.begin()? {
                    self.protocol.packet(hello)?
                }
            }
            Event::Packet(packet) => self.packet(packet)?,
            Event::ReadNotification => edge.kick()?,
            Event::Closed => return Err(Error::Uncertain),
            _ => {}
        }
        self.service(edge)?;
        self.flush(edge)?;
        Ok(None)
    }
    pub fn poll(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<Option<Server>> {
        let result = self.poll_inner(edge);
        if let Err(e) = result {
            self.observed.raw = Some(e);
            self.observed.files_diagnostic=self.files.diagnostic();
            self.protocol.quarantine();
            if let Some(locator) = &mut self.locator {
                locator.quarantine();
            }
            self.files.quarantine();
            for transfer in &mut self.transfers {
                if let Some(reader) = &mut transfer.reader {
                    reader.quarantine()
                }
            }
        }
        result
    }
}

/// The modem service's QRTR endpoint serves clients' ports from this link's router.
impl<S: ImmutableSource, F: Services> qcom_ipc::client::Ports for FirmwareDiscovery<S, F> {
    fn open(&mut self, service: u32) -> Result<u32> {
        self.open_port(service)
    }
    fn version(&self, service: u32) -> Option<u32> {
        self.protocol.router.find(service).map(|a| u32::from(a.version()))
    }
    fn send(&mut self, port: u32, body: &[u8]) -> Result<()> {
        self.send_port(port, body)
    }
    fn receive(&mut self, port: u32) -> Result<Option<Vec<u8>>> {
        self.receive_port(port)
    }
    fn close(&mut self, port: u32) -> Result<()> {
        self.close_port(port)
    }
    fn bound(&self, port: u32) -> bool {
        self.protocol.router.port(port).is_some_and(|p| p.peer.is_some())
    }
}
