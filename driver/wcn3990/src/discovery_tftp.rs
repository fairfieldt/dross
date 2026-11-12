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
}
struct Message {
    bytes: Vec<u8>,
    sent: Sent,
}
struct Transfer {
    peer: Address,
    local: u32,
    reader: Option<Reader>,
    writer: Option<Writer>,
    plans: VecDeque<Block>,
    incoming: VecDeque<Vec<u8>>,
    done: bool,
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
    /// The TFTP state whose last fragment is still owed the wire. One message at
    /// a time owns the channel, so one marker is enough, and the pump calls it
    /// back by number when the frame goes.
    sending: Option<Sent>,
    transfers: Vec<Transfer>,
    observed: FirmwareObserved,
    control: Option<Handshake>,
    clock: u64,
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
            sending: None,
            transfers: Vec::new(),
            observed: FirmwareObserved::default(),
            control: None,
            clock: 0,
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
    fn finish(&mut self, sent: Sent) -> Result<()> {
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
            Sent::Oack(i) => self
                .transfers
                .get_mut(i)
                .and_then(|t| t.reader.as_mut())
                .ok_or(Error::Missing)?
                .sent(0)?,
            Sent::Data(i, n, bytes) => {
                self.transfers
                    .get_mut(i)
                    .and_then(|t| t.reader.as_mut())
                    .ok_or(Error::Missing)?
                    .sent(n)?;
                self.observed.sent_bytes = self.observed.sent_bytes.saturating_add(bytes as u64)
            }
            Sent::Reject(i) => self.transfers.get_mut(i).ok_or(Error::Missing)?.done = true,
            Sent::WriteAck(_) => {}
            Sent::Control => self.observed.control_sent = self.observed.control_sent.saturating_add(1),
        }
        Ok(())
    }
    fn flush(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<()> {
        // Source protocol control replies retain priority: the channel is asked
        // for, and yielded, before any firmware data is put on it.
        // Named before the step that can fail, so a failed run's stage is the
        // step that failed and not the last one that succeeded. `Endpoint::send`
        // answers Correlation when its channel is not open, and that is a
        // different fault from a refused TX_DATA on the read side; with a stale
        // stage the two print the same line.
        self.observed.failure_stage = "GLINK/frame";
        self.protocol.transmit_packets()?;
        self.protocol.flush(edge)?;
        if self.protocol.pending() {
            return Ok(());
        }
        // One immutable TFTP packet at a time owns its endpoint intent and its
        // ordered fragments. Queuing it is the pump's; this only remembers what
        // its last fragment completes.
        if self.sending.is_none() {
            if let Some(message) = self.messages.front() {
                self.observed.failure_stage = "GLINK/data-prepare";
                if self.protocol.pump.frame(&message.bytes, Some(0))? {
                    let message = self.messages.pop_front().unwrap();
                    self.message_bytes -= message.bytes.len();
                    self.sending = Some(message.sent);
                } else {
                    // No room: the intent request is queued, and the packet
                    // stays at the head for the next caller, in order.
                    self.protocol.flush(edge)?;
                    return Ok(());
                }
            }
        }
        self.observed.failure_stage = "GLINK/data-publish";
        for _ in self.protocol.pump.flush(edge)? {
            if let Some(sent) = self.sending.take() {
                self.finish(sent)?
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
        if self.sending.is_some() || !self.messages.is_empty() {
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
                let reader = self.transfers[i]
                    .reader
                    .as_mut()
                    .ok_or(Error::Correlation)?;
                match reader.accept(&bytes)? {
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
            // Named, because a refused read request is one of the few things on
            // this path that ends a run outright, and until now it ended one
            // with whatever stage the last received frame had left behind -
            // `GLINK/receive`, which says only that a packet arrived.
            self.observed.failure_stage="tftp/rrq";
            self.rrq(packet)?
        } else if packet.destination.port == handshake::CLIENT_PORT && self.control.is_some() {
            self.observed.failure_stage="wlfw/receive";
            if packet.source != self.server().ok_or(Error::Correlation)?.address {
                return Err(Error::Correlation);
            }
            let now = self.clock;
            self.control.as_mut().ok_or(Error::Missing)?.receive(&bytes, now);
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
            self.observed.failure_stage="tftp/continuation";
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
    /// A message the peer has taken but this run has not yet finished is not a
    /// reason to wait: its bulk frames are in the pump, and the queue being
    /// empty says they are gone. `sending` exists to complete a TFTP transfer
    /// when its last frame reaches the wire; making it a second gate on the
    /// same fact asked the handshake to wait for a marker that only the writing
    /// of a frame under peer pressure could clear, and under that pressure a run
    /// never published (gps-gate-6: `raw: None`, the loop idle, the window
    /// expired). The completion still runs from the pump's callback.
    ///
    /// Everything a run may publish its endpoint only when all of this is true:
    /// every host service it must answer is advertised and drained, the
    /// handshake has been joined, the channel has nothing queued and owes the
    /// peer nothing, and no transfer is mid-flight. Asked once, in one place,
    /// when the pump reports the link idle.
    fn idle_publish(&self) -> bool {
        self.observed.advertised
            && self.observed.locator_advertised
            && self.observed.rmtfs_advertised
            && self.observed.rfsa_advertised
            && self.files.drained()
            && self.locator.as_ref().is_some_and(|l| l.drained())
            && self.protocol.hello
            && self.protocol.pump.state() == glink::State::Open
            && self.protocol.pump.tx_drained()
            && !self.protocol.pump.pending_all()
            && self.messages.is_empty()
            && self.transfers.iter().all(|t| t.done)
            && self.protocol.bound.is_some()
    }
    /// The transport's own view, for the one place that prints a failed run.
    /// A refusal says nothing about which intent was open without it.
    pub fn view(&self) -> glink::EndpointView {
        self.protocol.pump.endpoint().view()
    }
    fn poll_inner(&mut self, edge: &mut (impl Edge + FileMemory)) -> Result<Option<Server>> {
        if matches!(self.protocol.state, State::Cold | State::Uncertain) {
            return Err(Error::Uncertain);
        }
        self.service(edge)?;
        self.flush(edge)?;
        self.observed.failure_stage = "GLINK/receive";
        let read = self.protocol.pump.read(edge);
        // Recorded before the result is examined, so a run that fails on a frame
        // reports that frame. Updated only on success, it reported the last frame
        // that worked, and a refusal was read as a shape two frames late: gate-5
        // said "fresh command 9, nothing partial", a combination the endpoint
        // cannot produce, because the command 9 it named had already been
        // completed and the frame that refused was the one after it.
        self.observed.last_glink = self.protocol.pump.last_header;
        match read? {
            crate::pump::Read::Idle => {
                if self.idle_publish() {
                    return Ok(Some(self.protocol.bound.unwrap()));
                }
                return Ok(None);
            }
            crate::pump::Read::Partial => return Ok(None),
            // A transport-only frame: not the protocol, not idle. The run's own
            // order of serving and writing follows a read, as it did before the
            // pump existed, because that is what the peer's flow control expects.
            crate::pump::Read::Consumed => {}
            crate::pump::Read::Opened => {
                self.protocol.state = State::Looking;
                for hello in self.protocol.router.begin()? {
                    self.protocol.packet(hello)?
                }
            }
            crate::pump::Read::Packet(packet) => self.packet(packet)?,
        }
        // The second half of a step is where a run does its own work, and until
        // now nothing here said which half refused: a fault from either of these
        // two carried the stage of the last frame received, `GLINK/receive`,
        // which is a statement about the peer and not about us.
        self.observed.failure_stage="run/service";
        self.service(edge)?;
        self.observed.failure_stage="run/flush";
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
