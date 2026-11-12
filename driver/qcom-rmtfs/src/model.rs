//! Serialized CPU model of caller generations, volatile commits and reply
//! receipts. No transport is provided. Geometry/model state is not hardware proof.
use crate::{
    Error, Result,
    image::Images,
    plan::{BUFFER_BYTES, Geometry, Plan},
    wire::{self, Direction, Operation, Path},
};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
static NEXT_MODEL: AtomicU64 = AtomicU64::new(1);
use wcn3990::qrtr::Address;
const CALLERS: usize = 10;
/// QRTR client ports of the admitted node with their own QMI transaction space.
/// linux-msm/rmtfs b30a3eb3 keys open handles by node only (storage_open and
/// storage_get) and replies to each sender's (node, port); the modem opens its
/// partitions from more than one port (results/oneplus-6/port-20261111/rfsa-files-2)
/// and uses a new port for nearly every request (rfsa-files-10). Past this many
/// ports the least recently used one's history is forgotten: a retransmission
/// from it would then run again, which linux-msm/rmtfs always does.
const CLIENTS: usize = CALLERS;
const SEEN_BYTES: usize = 8192;
const REPLIES: u8 = 4;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    model: u64,
    serial: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Token {
    id: u32,
    generation: u64,
    path: Path,
}
struct Caller {
    token: Token,
    live: bool,
}
struct Segment {
    offset: usize,
    bytes: Vec<u8>,
}
impl Drop for Segment {
    fn drop(&mut self) {
        for b in &mut self.bytes {
            unsafe { core::ptr::write_volatile(b, 0) }
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
}

enum Change {
    Open(Token),
    Close(Token),
    Read(Token, Vec<Segment>),
    Write(Token, Vec<Segment>),
    Unchanged(Token),
    Reject,
    Replay(Option<Token>, Vec<Segment>),
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Idle,
    Prepared(Ticket),
    Publishing(Ticket),
    Uncertain,
}
/// One client port's transaction history. Transaction numbers are per QMI client,
/// so replay and retirement are tracked per port, never across ports.
struct Client {
    port: u32,
    seen: Vec<u8>,
    last: Option<Last>,
    used: u64,
}
impl Client {
    fn new(port: u32) -> Result<Self> {
        let mut seen = Vec::new();
        seen.try_reserve_exact(SEEN_BYTES).map_err(|_| Error::NoMemory)?;
        seen.resize(SEEN_BYTES, 0);
        Ok(Self { port, seen, last: None, used: 0 })
    }
    fn seen(&self, transaction: u16) -> bool {
        self.seen[transaction as usize / 8] & (1 << (transaction % 8)) != 0
    }
}
struct Last {
    transaction: u16,
    request: Vec<u8>,
    response: Vec<u8>,
    dependency: Option<Token>,
    reads: Vec<Segment>,
    replies: u8,
}
#[must_use]
pub struct Prepared {
    ticket: Ticket,
    request: Vec<u8>,
    response: Vec<u8>,
    change: Change,
    replies: u8,
    replay: bool,
    transaction: u16,
    port: u32,
    client: Option<Client>,
}
impl Prepared {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
}
#[must_use]
pub struct Committed {
    ticket: Ticket,
    response: Vec<u8>,
}
impl Committed {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
    pub fn bytes(&self) -> &[u8] {
        &self.response
    }
    pub fn into_parts(self) -> (Ticket, Vec<u8>) {
        (self.ticket, self.response)
    }
}
pub struct Model {
    identity: u64,
    node: u32,
    geometry: Geometry,
    images: Images,
    callers: Vec<Caller>,
    phase: Phase,
    serial: u64,
    clients: Vec<Client>,
    writes: u64,
    refused_alloc: Option<u32>,
}
fn copy(b: &[u8]) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(b.len()).map_err(|_| Error::NoMemory)?;
    v.extend_from_slice(b);
    Ok(v)
}
fn clone_segments(segments: &[Segment]) -> Result<Vec<Segment>> {
    let mut out = Vec::new();
    out.try_reserve_exact(segments.len()).map_err(|_| Error::NoMemory)?;
    for s in segments {
        out.push(Segment { offset: s.offset, bytes: copy(&s.bytes)? });
    }
    Ok(out)
}
impl Model {
    /// Admits `peer`'s node. Later requests may come from any valid port on it.
    pub fn new(peer: Address, geometry: Geometry, images: Images) -> Result<Self> {
        Self::port(peer.node, peer)?;
        let mut clients = Vec::new();
        clients.try_reserve_exact(CLIENTS).map_err(|_| Error::NoMemory)?;
        let mut callers = Vec::new();
        callers.try_reserve_exact(CALLERS).map_err(|_| Error::NoMemory)?;
        let identity = NEXT_MODEL
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Bounds)?;
        Ok(Self {
            identity,
            node: peer.node,
            geometry,
            images,
            callers,
            phase: Phase::Idle,
            serial: 0,
            clients,
            writes: 0,
            refused_alloc: None,
        })
    }
    fn port(node: u32, peer: Address) -> Result<u32> {
        if peer.node == u32::MAX
            || peer.node != node
            || [0, 0xffff, wcn3990::qrtr::CONTROL_PORT, u32::MAX].contains(&peer.port)
        {
            return Err(Error::Correlation);
        }
        Ok(peer.port)
    }
    /// The sender's history, or None for an admitted port not yet seen.
    fn client(&self, peer: Address) -> Result<Option<&Client>> {
        let port = Self::port(self.node, peer)?;
        Ok(self.clients.iter().find(|c| c.port == port))
    }
    fn token(&self, id: u32) -> Result<Token> {
        self.callers.iter().find(|c| c.live && c.token.id == id).map(|c| c.token).ok_or(Error::Correlation)
    }
    fn live(&self, t: Token) -> Result<()> {
        if self.token(t.id)? != t {
            return Err(Error::Correlation);
        }
        Ok(())
    }
    fn ticket(&mut self) -> Result<Ticket> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Bounds)?;
        Ok(Ticket { model: self.identity, serial: self.serial })
    }
    fn ready(&self) -> Result<()> {
        match self.phase {
            Phase::Idle => Ok(()),
            Phase::Uncertain => Err(Error::Uncertain),
            _ => Err(Error::Busy),
        }
    }
    /// Validate caller/transaction/ranges BEFORE a hardware adapter reads an
    /// IOVEC's shared payload. This returns geometry, never memory authority.
    pub fn io_plan(&self, peer: Address, bytes: &[u8]) -> Result<Option<(Plan, Direction)>> {
        self.ready()?;
        let client = self.client(peer)?;
        let request = wire::parse(bytes)?;
        if let Some(client) = client {
            match &client.last {
                Some(last) if request.transaction == last.transaction => {
                    if bytes != last.request || last.replies >= REPLIES {
                        return Err(Error::Correlation);
                    }
                    if let Some(t) = last.dependency {
                        self.live(t)?;
                    }
                }
                _ if client.seen(request.transaction) => return Err(Error::Correlation),
                _ => {}
            }
        }
        match request.operation {
            Operation::Io { caller, direction, entries, .. } => {
                self.token(caller)?;
                Ok(Some((Plan::new(self.geometry, &entries, direction == Direction::Write)?, direction)))
            }
            _ => Ok(None),
        }
    }
    pub fn prepare(&mut self, peer: Address, bytes: &[u8], shared: &[u8]) -> Result<Prepared> {
        self.ready()?;
        let port = Self::port(self.node, peer)?;
        let request = wire::parse(bytes)?;
        let known = self.clients.iter().position(|c| c.port == port);
        if let Some(last) = known.and_then(|i| self.clients[i].last.as_ref()) {
            if request.transaction == last.transaction {
                if bytes != last.request {
                    return Err(Error::Correlation);
                }
                if last.replies >= REPLIES {
                    return Err(Error::Busy);
                }
                if let Some(t) = last.dependency {
                    self.live(t)?;
                }
                let change = Change::Replay(last.dependency, clone_segments(&last.reads)?);
                let response = copy(&last.response)?;
                let request_bytes = copy(bytes)?;
                let replies = last.replies + 1;
                let ticket = self.ticket()?;
                self.phase = Phase::Prepared(ticket);
                return Ok(Prepared {
                    ticket,
                    request: request_bytes,
                    response,
                    change,
                    replies,
                    replay: true,
                    transaction: request.transaction,
                    port,
                    client: None,
                });
            }
        }
        // A new port's history is allocated here, so commit never allocates.
        let client = match known {
            Some(i) if self.clients[i].seen(request.transaction) => return Err(Error::Correlation),
            Some(_) => None,
            None => Some(Client::new(port)?),
        };
        let (change, value, status) = match request.operation {
            Operation::Open(None) => (Change::Reject, None, (1, 1)),
            Operation::Open(Some(path)) => {
                if let Some(c) = self.callers.iter().find(|c| c.live && c.token.path == path) {
                    (Change::Unchanged(c.token), Some(copy(&c.token.id.to_le_bytes())?), (0, 0))
                } else {
                    if self.callers.len() >= CALLERS {
                        return Err(Error::Busy);
                    }
                    let token = Token {
                        id: self.callers.len() as u32 + 1,
                        generation: self.serial.checked_add(1).ok_or(Error::Bounds)?,
                        path,
                    };
                    (Change::Open(token), Some(copy(&token.id.to_le_bytes())?), (0, 0))
                }
            }
            Operation::Close(id) => (Change::Close(self.token(id)?), None, (0, 0)),
            Operation::Alloc { caller, bytes } => {
                let t = self.token(caller)?;
                // linux-msm/rmtfs gives the region's base for any size up to the
                // region, zero included, and answers a larger one with
                // QMI_RMTFS_ERR_INTERNAL and keeps serving; the phone's modem
                // sends one it refuses (results/oneplus-6/port-20261111/rfsa-files-4).
                match self.geometry.allocation(bytes.max(1)) {
                    Ok(address) => (Change::Unchanged(t), Some(copy(&address.to_le_bytes())?), (0, 0)),
                    Err(Error::Bounds) => {
                        self.refused_alloc = Some(bytes);
                        (Change::Unchanged(t), None, (1, 1))
                    }
                    Err(e) => return Err(e),
                }
            }
            Operation::Io { caller, direction, force: _, entries } => {
                let t = self.token(caller)?;
                if shared.len() != BUFFER_BYTES {
                    return Err(Error::Length);
                }
                let write = direction == Direction::Write;
                let plan = Plan::new(self.geometry, &entries, write)?;
                let mut segments = Vec::new();
                segments.try_reserve_exact(plan.ranges().len()).map_err(|_| Error::NoMemory)?;
                for r in plan.ranges() {
                    let mut data = Vec::new();
                    data.try_reserve_exact(r.bytes).map_err(|_| Error::NoMemory)?;
                    data.resize(r.bytes, 0);
                    if write {
                        data.copy_from_slice(&shared[r.buffer..r.buffer + r.bytes]);
                        segments.push(Segment { offset: r.image, bytes: data });
                    } else {
                        self.images.read(t.path, r.image, &mut data)?;
                        segments.push(Segment { offset: r.buffer, bytes: data });
                    }
                }
                (if write { Change::Write(t, segments) } else { Change::Read(t, segments) }, None, (0, 0))
            }
        };
        let response = wire::response(request.transaction, request.id, status, value.as_deref())?;
        let request_bytes = copy(bytes)?;
        let ticket = self.ticket()?;
        self.phase = Phase::Prepared(ticket);
        Ok(Prepared {
            ticket,
            request: request_bytes,
            response,
            change,
            replies: 1,
            replay: false,
            transaction: request.transaction,
            port,
            client,
        })
    }
    /// Applies only validated CPU-memory effects. A success reply is inaccessible
    /// until this returns. No allocation/fallible operation follows first mutation.
    pub fn commit(&mut self, prepared: Prepared, shared: &mut [u8]) -> Result<Committed> {
        if self.phase == Phase::Uncertain {
            return Err(Error::Uncertain);
        }
        if self.phase != Phase::Prepared(prepared.ticket) {
            return Err(Error::Correlation);
        }
        let response = copy(&prepared.response)?;
        match &prepared.change {
            Change::Close(t) | Change::Read(t, _) | Change::Write(t, _) | Change::Unchanged(t) => self.live(*t)?,
            Change::Replay(Some(t), _) => self.live(*t)?,
            _ => {}
        }
        let reads = match &prepared.change {
            Change::Read(_, s) | Change::Replay(_, s) => !s.is_empty(),
            _ => false,
        };
        if reads && shared.len() != BUFFER_BYTES {
            return Err(Error::Length);
        }
        let (dependency, retained) = match prepared.change {
            Change::Open(token) => {
                self.callers.push(Caller { token, live: true });
                (Some(token), Vec::new())
            }
            Change::Close(token) => {
                self.callers.iter_mut().find(|c| c.token == token).unwrap().live = false;
                (None, Vec::new())
            }
            Change::Read(token, segments) => {
                for s in &segments {
                    shared[s.offset..s.offset + s.bytes.len()].copy_from_slice(&s.bytes);
                }
                (Some(token), segments)
            }
            Change::Write(token, segments) => {
                for s in segments {
                    self.images.sector(token.path, s.offset, &s.bytes);
                }
                self.writes += 1;
                (Some(token), Vec::new())
            }
            Change::Unchanged(token) => (Some(token), Vec::new()),
            Change::Reject => (None, Vec::new()),
            Change::Replay(dependency, segments) => {
                for s in &segments {
                    shared[s.offset..s.offset + s.bytes.len()].copy_from_slice(&s.bytes);
                }
                (dependency, segments)
            }
        };
        let used = self.serial;
        let client = match prepared.client {
            // Capacity was reserved in new(), so push never reallocates; a full
            // table replaces its least recently used port instead.
            Some(c) if self.clients.len() < CLIENTS => {
                self.clients.push(c);
                self.clients.last_mut().unwrap()
            }
            Some(c) => {
                let oldest = self.clients.iter_mut().min_by_key(|c| c.used).unwrap();
                *oldest = c;
                oldest
            }
            None => self.clients.iter_mut().find(|c| c.port == prepared.port).unwrap(),
        };
        client.used = used;
        if !prepared.replay {
            client.seen[prepared.transaction as usize / 8] |= 1 << (prepared.transaction % 8);
        }
        client.last = Some(Last {
            transaction: prepared.transaction,
            request: prepared.request,
            response: prepared.response,
            dependency,
            reads: retained,
            replies: prepared.replies,
        });
        self.phase = Phase::Publishing(prepared.ticket);
        Ok(Committed { ticket: prepared.ticket, response })
    }
    /// Only a later integrated adapter's actual last-fragment receipt may call
    /// this. It is modeled, not an assertion of a real wire ACK or hardware owner.
    pub fn sent(&mut self, ticket: Ticket) -> Result<()> {
        if self.phase == Phase::Uncertain {
            return Err(Error::Uncertain);
        }
        if self.phase != Phase::Publishing(ticket) {
            return Err(Error::Correlation);
        }
        self.phase = Phase::Idle;
        Ok(())
    }
    pub fn quarantine(&mut self) {
        self.phase = Phase::Uncertain;
    }
    pub fn read_image(&self, path: Path, at: usize, out: &mut [u8]) -> Result<()> {
        self.images.read(path, at, out)
    }
    pub fn refused_alloc(&self) -> Option<u32> {
        self.refused_alloc
    }
    pub fn committed_writes(&self) -> u64 {
        self.writes
    }
}
