//! Temporary dependency-evidence service14: every admitted OPEN truthfully
//! reports unavailable backing. No storage, caller IDs, buffers or DMA exist.
//! Remove this provider if the finite physical evidence run is inconclusive.
//! Wire/source oracle: RMTFS-UPSTREAM.json, actual rmtfs_open() failure branch.
use crate::{Error, Result, qmi, qrtr::Address};
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const SERVICE: u32 = 14;
pub const RAW_INSTANCE: u32 = 1;
pub const LISTENER: u32 = 68;
const OPEN: u16 = 1;
const SLOTS: usize = 8;
const REPLIES: u8 = 4;
const MAX_PACKET: usize = 512;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Path { Fs1, Fs2, Fsg, Fsc, FsgOem1, FsgOem2, Unknown }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Observed {
    pub path: Path,
    pub path_bytes: u16,
    pub unknown_hash: u64,
    pub transaction: u16,
    pub peer: Address,
    pub packet_bytes: u16,
    pub sent: bool,
}
fn parse(bytes: &[u8]) -> Result<(u16, &[u8])> {
    if bytes.len() > MAX_PACKET { return Err(Error::Length); }
    let request = qmi::Message::parse(bytes)?;
    if request.kind != qmi::Kind::Request || request.id != OPEN { return Err(Error::Correlation); }
    for field in qmi::Tlvs::new(request.body) {
        if field?.0 != 1 { return Err(Error::Unsupported); }
    }
    let path = request.required(1)?;
    if path.is_empty() || path.len() > 255 || path.contains(&0) { return Err(Error::Malformed); }
    Ok((request.transaction, path))
}
/// The exact upstream storage_open()==NULL result, never a successful OPEN.
/// This pure function grants no transport or storage authority.
pub fn unavailable(bytes: &[u8]) -> Result<Vec<u8>> {
    let (transaction, _) = parse(bytes)?;
    let mut response = qmi::Builder::new(qmi::Kind::Response, transaction, OPEN);
    response.field(2, &[1, 0, 1, 0])?;
    Ok(response.finish())
}
fn observed(peer: Address, bytes: &[u8]) -> Result<Observed> {
    let (transaction, path) = parse(bytes)?;
    let kind = match path {
        b"/boot/modem_fs1" => Path::Fs1,
        b"/boot/modem_fs2" => Path::Fs2,
        b"/boot/modem_fsg" => Path::Fsg,
        b"/boot/modem_fsc" => Path::Fsc,
        b"/boot/modem_fsg_oem_1" => Path::FsgOem1,
        b"/boot/modem_fsg_oem_2" => Path::FsgOem2,
        _ => Path::Unknown,
    };
    let unknown_hash = if kind == Path::Unknown {
        u64::from_be_bytes(Sha256::digest(path)[..8].try_into().map_err(|_| Error::Length)?)
    } else { 0 };
    Ok(Observed { path: kind, path_bytes: path.len() as u16, unknown_hash,
        transaction, peer, packet_bytes: bytes.len() as u16, sent: false })
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket(u64);
#[derive(Clone, Copy, Eq, PartialEq)]
enum State { Queued, Publishing, Sent }
struct Slot {
    peer: Address,
    transaction: u16,
    request: Vec<u8>,
    response: Vec<u8>,
    ticket: Ticket,
    replies: u8,
    state: State,
}
/// Private per-epoch custody, bound by the adapter to the learned HELLO peer.
/// No port/caller ID is returned. All bytes stay retained through uncertainty.
pub struct Ledger {
    peer: u32,
    serial: u64,
    slots: Vec<Slot>,
    faulted: bool,
    last: Option<(Ticket, Observed)>,
}
impl Ledger {
    pub fn new(peer: u32) -> Self {
        Self { peer, serial: 0, slots: Vec::new(), faulted: false, last: None }
    }
    pub fn receive(&mut self, peer: Address, bytes: &[u8]) -> Result<Option<Ticket>> {
        if self.faulted { return Err(Error::Uncertain); }
        if peer.node != self.peer || [0, 0xffff, crate::qrtr::CONTROL_PORT, u32::MAX].contains(&peer.port) {
            return Err(Error::Correlation);
        }
        let observation = observed(peer, bytes)?;
        let response = unavailable(bytes)?;
        if let Some(slot) = self.slots.iter_mut().find(|s| s.peer == peer && s.transaction == observation.transaction) {
            if slot.request != bytes { return Err(Error::Correlation); }
            if slot.state != State::Sent {
                self.last = Some((slot.ticket, observation));
                return Ok(None);
            }
            if slot.replies >= REPLIES { return Err(Error::Busy); }
            self.serial = self.serial.checked_add(1).ok_or(Error::Range)?;
            slot.ticket = Ticket(self.serial); slot.replies += 1; slot.state = State::Queued;
            self.last = Some((slot.ticket, observation));
            return Ok(Some(slot.ticket));
        }
        if self.slots.len() >= SLOTS { return Err(Error::Busy); }
        self.serial = self.serial.checked_add(1).ok_or(Error::Range)?;
        let ticket = Ticket(self.serial);
        self.slots.push(Slot { peer, transaction: observation.transaction, request: bytes.into(), response,
            ticket, replies: 1, state: State::Queued });
        self.last = Some((ticket, observation));
        Ok(Some(ticket))
    }
    /// Start before any publication; a repeated begin cannot replay a packet.
    pub fn begin(&mut self, ticket: Ticket) -> Result<(Address, &[u8])> {
        if self.faulted { return Err(Error::Uncertain); }
        let slot = self.slots.iter_mut().find(|s| s.ticket == ticket).ok_or(Error::Correlation)?;
        if slot.state != State::Queued { return Err(Error::Busy); }
        slot.state = State::Publishing;
        Ok((slot.peer, &slot.response))
    }
    /// Only the adapter's actual last-fragment receipt can complete publication.
    /// No remote QMI ACK or successful storage operation is invented.
    pub fn sent(&mut self, ticket: Ticket) -> Result<()> {
        if self.faulted { return Err(Error::Uncertain); }
        let slot = self.slots.iter_mut().find(|s| s.ticket == ticket).ok_or(Error::Correlation)?;
        if slot.state != State::Publishing { return Err(Error::Correlation); }
        slot.state = State::Sent;
        if let Some((last, observation)) = &mut self.last {
            if *last == ticket { observation.sent = true; }
        }
        Ok(())
    }
    pub fn quarantine(&mut self) { self.faulted = true; }
    pub fn last(&self) -> Option<Observed> { self.last.map(|(_, o)| o) }
    pub fn drained(&self) -> bool { !self.faulted && self.slots.iter().all(|s| s.state == State::Sent) }
}
