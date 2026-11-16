//! Fixed OEM WLAN domain locator; pure wire handling, no transport authority.
//!
//! linux-msm/pd-mapper 5ecd2fe9: handle_get_domain_list and servreg_loc.c.
//! Mapping is the unchanged OOS11.1.2.2 modemuw.jsn, not caller-supplied data.
use crate::{Error, Result, qmi};
use alloc::vec::Vec;

pub const SERVICE: u32 = 64;
pub const VERSION: u16 = 257;
// The actual libqrtr body computes (instance << 8) | version, without
// masking version. VERSION257/instance0 therefore advertises raw0x101.
pub const RAW_INSTANCE: u32 = 257;
pub const GET_DOMAIN_LIST: u16 = 0x21;
pub const DOMAIN: &[u8] = b"msm/modem/wlan_pd";
pub const DOMAIN_INSTANCE: u32 = 180;
const SERVICES: [&[u8]; 3] = [b"kernel/elf_loader", b"tms/servreg", b"wlan/fw"];

/// Cached diagnostic only: fixed names or a SHA256 prefix, never freeform text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryName { ElfLoader, Servreg, WlanFw, Unknown }
/// Only a bounded opaque byte prefix is rendered; never untrusted text.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct NamePrefix { bytes: [u8; 24], len: u8 }
impl NamePrefix {
    pub fn as_bytes(&self) -> &[u8] { &self.bytes[..usize::from(self.len)] }
}
impl core::fmt::Debug for NamePrefix {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("0x")?;
        for byte in self.as_bytes() { write!(f, "{byte:02x}")?; }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueryObserved {
    pub name: QueryName,
    pub unknown_hash: u64,
    pub unknown_prefix: Option<NamePrefix>,
    pub name_bytes: u16,
    pub transaction: u16,
    pub peer_node: u32,
    pub peer_port: u32,
    pub offset: Option<u32>,
    pub domains: u16,
    pub instance: Option<u32>,
    pub sent: bool,
}
fn observe(source: crate::qrtr::Address, bytes: &[u8], response: &[u8]) -> Option<QueryObserved> {
    use sha2::{Digest, Sha256};
    let query = qmi::Message::parse(bytes).ok()?;
    let name = query.required(1).ok()?;
    let kind = match name {
        b"kernel/elf_loader" => QueryName::ElfLoader,
        b"tms/servreg" => QueryName::Servreg,
        b"wlan/fw" => QueryName::WlanFw,
        _ => QueryName::Unknown,
    };
    let unknown_hash = if kind == QueryName::Unknown {
        let digest = Sha256::digest(name);
        u64::from_be_bytes(digest[..8].try_into().ok()?)
    } else { 0 };
    let unknown_prefix = if kind == QueryName::Unknown {
        let mut bytes = [0; 24];
        let len = name.len().min(bytes.len());
        bytes[..len].copy_from_slice(&name[..len]);
        Some(NamePrefix { bytes, len: len as u8 })
    } else { None };
    let offset = query.field(0x10).ok()?.and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    let reply = qmi::Message::parse(response).ok()?;
    let domains = u16::from_le_bytes(reply.required(0x10).ok()?.try_into().ok()?);
    let instance = reply.field(0x12).ok()?.and_then(|b| {
        let name_bytes = usize::from(*b.get(1)?);
        Some(u32::from_le_bytes(b.get(2+name_bytes..6+name_bytes)?.try_into().ok()?))
    });
    Some(QueryObserved { name: kind, unknown_hash, unknown_prefix, name_bytes: name.len() as u16,
        transaction: query.transaction, peer_node: source.node, peer_port: source.port,
        offset, domains, instance, sent: false })
}

/// Respond only to a bounded GET_DOMAIN_LIST request. The transport must first
/// prove current remote-peer, private listener and retained MSS/power custody.
/// No response here advertises a server, authenticates firmware or makes WLFW ready.
pub fn domain_list(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() > 7 + 3 + 255 + 7 {
        return Err(Error::Length);
    }
    let request = qmi::Message::parse(bytes)?;
    if request.kind != qmi::Kind::Request || request.id != GET_DOMAIN_LIST {
        return Err(Error::Correlation);
    }
    let name = request.required(1)?;
    if name.is_empty() || name.len() > 255 || name.contains(&0) {
        return Err(Error::Malformed);
    }
    if request.field(0x10)?.is_some_and(|offset| offset.len() != 4) {
        return Err(Error::Length);
    }
    // The pinned actual handler ignores offset and searches its finite map.
    // Keep that behavior: this fixed map has at most one domain per service.
    let found = SERVICES.contains(&name);
    let mut reply = qmi::Builder::new(qmi::Kind::Response, request.transaction, GET_DOMAIN_LIST);
    reply.field(2, &[0, 0, 0, 0])?;
    reply.field(0x10, &(u16::from(found)).to_le_bytes())?;
    reply.field(0x11, &1u16.to_le_bytes())?;
    if found {
        let mut entry = Vec::with_capacity(2 + DOMAIN.len() + 9);
        entry.push(1); // variable struct-array count is u8 (actual EI table)
        entry.push(DOMAIN.len() as u8); // nested QMI_STRING length is u8
        entry.extend_from_slice(DOMAIN);
        entry.extend_from_slice(&DOMAIN_INSTANCE.to_le_bytes());
        entry.push(0); // OEM service_data_valid
        entry.extend_from_slice(&0u32.to_le_bytes());
        reply.field(0x12, &entry)?;
    }
    Ok(reply.finish())
}

pub const LISTENER: u32 = 67;
const SLOT_LIMIT: usize = 8;
const REPLY_LIMIT: u8 = 4;

/// Opaque identity of one queued response publication. Its generation changes
/// on a known-complete duplicate; an old receipt cannot retire the new packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket(u64);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Queued,
    Publishing,
    Sent,
}
struct Pending {
    peer: crate::qrtr::Address,
    transaction: u16,
    request: Vec<u8>,
    response: Vec<u8>,
    ticket: Ticket,
    replies: u8,
    state: State,
}

/// Bounded response custody. Construction does not grant transport access.
/// The kernel adapter must bind `peer` to the accepted HELLO in its live,
/// process-bound MSS session and use only fixed listener67 for this ledger.
pub struct Ledger {
    peer: u32,
    serial: u64,
    slots: Vec<Pending>,
    faulted: bool,
    last_query: Option<(Ticket, QueryObserved)>,
}
impl Ledger {
    /// A drained ledger's state for the owner's next run: the peer and the ticket count (answered queries'
    /// responses are not kept: the modem doesn't repeat a query it has had answered).
    pub fn save(&self, w: &mut crate::save::Writer) -> Result<()> {
        if !self.drained() {
            return Err(Error::Busy);
        }
        w.u32(self.peer).u64(self.serial);
        Ok(())
    }
    pub fn load(r: &mut crate::save::Reader<'_>) -> Result<Self> {
        let mut ledger = Self::new(r.u32()?);
        ledger.serial = r.u64()?;
        Ok(ledger)
    }
    pub fn new(peer: u32) -> Self {
        Self { peer, serial: 0, slots: Vec::new(), faulted: false, last_query: None }
    }
    pub fn receive(&mut self, source: crate::qrtr::Address, bytes: &[u8]) -> Result<Option<Ticket>> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        if source.node != self.peer || [0, 0xffff, crate::qrtr::CONTROL_PORT, u32::MAX].contains(&source.port) {
            return Err(Error::Correlation);
        }
        let response = domain_list(bytes)?;
        let transaction = qmi::Message::parse(bytes)?.transaction;
        let observed = observe(source, bytes, &response);
        if let Some(slot) = self.slots.iter_mut().find(|s| s.peer == source && s.transaction == transaction) {
            if slot.request != bytes {
                return Err(Error::Correlation);
            }
            if slot.state != State::Sent {
                self.last_query = observed.map(|o| (slot.ticket, o));
                return Ok(None);
            }
            if slot.replies >= REPLY_LIMIT {
                return Err(Error::Busy);
            }
            self.serial = self.serial.checked_add(1).ok_or(Error::Range)?;
            slot.ticket = Ticket(self.serial);
            slot.state = State::Queued;
            slot.replies += 1;
            self.last_query = observed.map(|o| (slot.ticket, o));
            return Ok(Some(slot.ticket));
        }
        if self.slots.len() >= SLOT_LIMIT {
            return Err(Error::Busy);
        }
        self.serial = self.serial.checked_add(1).ok_or(Error::Range)?;
        let ticket = Ticket(self.serial);
        self.slots.push(Pending {
            peer: source,
            transaction,
            request: bytes.into(),
            response,
            ticket,
            replies: 1,
            state: State::Queued,
        });
        self.last_query = observed.map(|o| (ticket, o));
        Ok(Some(ticket))
    }
    /// Begin before the first transport effect, retaining the exact response.
    /// The caller must not replay after any unknown/partial publication.
    pub fn begin(&mut self, ticket: Ticket) -> Result<(crate::qrtr::Address, &[u8])> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        let slot = self.slots.iter_mut().find(|s| s.ticket == ticket).ok_or(Error::Correlation)?;
        if slot.state != State::Queued {
            return Err(Error::Busy);
        }
        slot.state = State::Publishing;
        Ok((slot.peer, &slot.response))
    }
    /// Call only after the actual last successful GLINK fragment. QMI has no
    /// invented response ACK; this is a transport receipt, not remote PD state.
    pub fn sent(&mut self, ticket: Ticket) -> Result<()> {
        if self.faulted {
            return Err(Error::Uncertain);
        }
        let slot = self.slots.iter_mut().find(|s| s.ticket == ticket).ok_or(Error::Correlation)?;
        if slot.state != State::Publishing {
            return Err(Error::Correlation);
        }
        slot.state = State::Sent;
        if let Some((last, query)) = &mut self.last_query {
            if *last == ticket { query.sent = true; }
        }
        Ok(())
    }
    /// Retain all bytes after a partial/unknown publication or remote restart.
    pub fn quarantine(&mut self) {
        self.faulted = true;
    }
    pub fn last_query(&self) -> Option<QueryObserved> { self.last_query.map(|(_, query)| query) }
    pub fn drained(&self) -> bool {
        !self.faulted && self.slots.iter().all(|s| s.state == State::Sent)
    }
}
