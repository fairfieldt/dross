//! Real fixed RMTFS/RFSA RAM service algorithm. Authority and NC access belong
//! exclusively to the kernel adapter; this pure type supplies no such proof.
use crate::{
    Error, Result,
    image::Images,
    model::{Model, Ticket as ModelTicket},
    plan::{BUFFER_BYTES, Geometry},
    wire::{self, Direction, Operation},
};
use alloc::{collections::VecDeque, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use wcn3990::{
    self as transport,
    file_service::{self as file, Memory, Services},
    qrtr::Address,
};
const QUEUE: usize = 8;
const CHUNK: usize = 65536;
const RFSA_HISTORY: usize = 16;
static NEXT: AtomicU64 = AtomicU64::new(1);
struct Pending {
    local: u32,
    peer: Address,
    bytes: Vec<u8>,
}
struct Seen {
    transaction: u16,
    bytes: Vec<u8>,
    replies: u8,
}
struct Active {
    ticket: file::Ticket,
    model: Option<ModelTicket>,
}
pub struct Service {
    owner: u64,
    serial: u64,
    geometry: Option<Geometry>,
    node: Option<u32>,
    peer: Option<Address>,
    rfsa_peer: Option<Address>,
    images: Option<Images>,
    model: Option<Model>,
    queue: VecDeque<Pending>,
    queued: usize,
    active: Option<Active>,
    seen: Vec<Seen>,
    bounce: Vec<u8>,
    scratch: Vec<u8>,
    poisoned: bool,
    diagnostic: file::Diagnostic,
}
fn bytes(b: &[u8]) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(b.len()).map_err(|_| Error::NoMemory)?;
    v.extend_from_slice(b);
    Ok(v)
}
fn zero(n: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
    v.resize(n, 0);
    Ok(v)
}
fn mapped(e: Error) -> transport::Error {
    match e {
        Error::Length => transport::Error::Length,
        Error::Bounds => transport::Error::Range,
        Error::Correlation => transport::Error::Correlation,
        Error::Busy => transport::Error::Busy,
        _ => transport::Error::Uncertain,
    }
}
impl Service {
    /// Images/bounce/queue allocations must be account-charged by the real kernel
    /// attachment BEFORE its finite guard. Geometry remains purely numerical.
    pub fn new(geometry: Geometry, images: Images) -> Result<Self> {
        let mut service = Self::prepare(images)?;
        service.install_geometry(geometry)?;
        Ok(service)
    }
    /// For a handoff, between requests only (nothing queued or active): the peers, the RFSA history and the
    /// model with its images (or the images, before the modem's first request).
    pub fn save(&self, w: &mut wcn3990::save::Writer) -> Result<()> {
        if self.poisoned || !self.queue.is_empty() || self.active.is_some() {
            return Err(Error::Busy);
        }
        let geometry = self.geometry.ok_or(Error::Busy)?;
        let address = |w: &mut wcn3990::save::Writer, a: Address| {
            w.u32(a.node).u32(a.port);
        };
        w.u32(geometry.base()).option(self.node, |w, n| {
            w.u32(n);
        });
        w.option(self.peer, address).option(self.rfsa_peer, address).u64(self.serial);
        w.u32(self.seen.len() as u32);
        for seen in &self.seen {
            w.u16(seen.transaction).bytes(&seen.bytes).u8(seen.replies);
        }
        match (&self.model, &self.images) {
            (Some(model), _) => {
                w.u8(1);
                model.save(w)?;
            }
            (None, Some(images)) => {
                w.u8(2);
                images.save(w);
            }
            (None, None) => return Err(Error::Uncertain),
        }
        Ok(())
    }
    pub fn load(r: &mut wcn3990::save::Reader<'_>) -> Result<Self> {
        let m = |_| Error::Malformed;
        let geometry = Geometry::new(u64::from(r.u32().map_err(m)?))?;
        let node = r.option(|r| r.u32()).map_err(m)?;
        let peer = r.option(|r| Ok(Address { node: r.u32()?, port: r.u32()? })).map_err(m)?;
        let rfsa_peer = r.option(|r| Ok(Address { node: r.u32()?, port: r.u32()? })).map_err(m)?;
        let serial = r.u64().map_err(m)?;
        let mut seen = Vec::new();
        for _ in 0..r.count(RFSA_HISTORY).map_err(m)? {
            seen.push(Seen { transaction: r.u16().map_err(m)?, bytes: r.bytes().map_err(m)?.to_vec(), replies: r.u8().map_err(m)? });
        }
        let (model, images) = match r.u8().map_err(m)? {
            1 => (Some(Model::load(r)?), None),
            2 => (None, Some(Images::load(r)?)),
            _ => return Err(Error::Malformed),
        };
        // `prepare` takes images; a model's are inside it, so start from a placeholder set and drop it.
        let mut service = Self::prepare(match images {
            Some(images) => images,
            None => Images::new(core::array::from_fn(|_| alloc::vec![0u8; crate::plan::SECTOR]))?,
        })?;
        if model.is_some() {
            service.images = None;
        }
        service.geometry = Some(geometry);
        service.node = node;
        service.peer = peer;
        service.rfsa_peer = rfsa_peer;
        service.serial = serial;
        service.seen = seen;
        service.model = model;
        Ok(service)
    }
    pub fn install_geometry(&mut self, geometry: Geometry) -> Result<()> {
        if self.geometry.is_some() || self.node.is_some() {
            return Err(Error::Busy);
        }
        self.geometry = Some(geometry);
        Ok(())
    }
    pub fn prepare(images: Images) -> Result<Self> {
        let owner =
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).map_err(|_| Error::Bounds)?;
        let mut queue = VecDeque::new();
        queue.try_reserve_exact(QUEUE).map_err(|_| Error::NoMemory)?;
        let mut seen = Vec::new();
        seen.try_reserve_exact(RFSA_HISTORY).map_err(|_| Error::NoMemory)?;
        Ok(Self {
            owner,
            serial: 0,
            geometry: None,
            node: None,
            peer: None,
            rfsa_peer: None,
            images: Some(images),
            model: None,
            queue,
            queued: 0,
            active: None,
            seen,
            bounce: zero(BUFFER_BYTES)?,
            scratch: zero(CHUNK)?,
            poisoned: false,
            diagnostic: file::Diagnostic::default(),
        })
    }
    fn valid(&self) -> Result<()> {
        if self.poisoned { Err(Error::Uncertain) } else { Ok(()) }
    }
    fn receive_inner(&mut self, local: u32, peer: Address, request: &[u8]) -> Result<()> {
        self.diagnostic = file::Diagnostic {
            stage: "receive/valid",
            failed: false,
            request: Some(file::RequestMeta::capture(local, peer, request)),
            expected_rmtfs: self.peer,
            expected_rfsa: self.rfsa_peer,
            refused_alloc: None,
            iovec: None,
        };
        self.valid()?;
        self.diagnostic.stage = "receive/node-port";
        if Some(peer.node) != self.node || [0, 0xffff, 0xffff_fffe, u32::MAX].contains(&peer.port) {
            return Err(Error::Correlation);
        }
        self.diagnostic.stage = "receive/queue";
        if self.queue.len() == QUEUE
            || self.queued.checked_add(request.len()).is_none_or(|n| n > QUEUE * wire::MAX_MESSAGE)
        {
            return Err(Error::Busy);
        }
        match local {
            file::RMTFS_PORT => {
                self.diagnostic.stage = "receive/rmtfs-parse";
                let parsed = wire::parse(request)?;
                // Any port on the admitted node may follow the first caller: the
                // model keeps each port's transactions apart and shares open
                // handles by node, as linux-msm/rmtfs does.
                if self.peer.is_none() {
                    self.diagnostic.stage = "receive/rmtfs-first-operation";
                    if !matches!(parsed.operation, Operation::Open(_)) {
                        return Err(Error::Correlation);
                    }
                    self.model = Some(Model::new(
                        peer,
                        self.geometry.ok_or(Error::Uncertain)?,
                        self.images.take().ok_or(Error::Uncertain)?,
                    )?);
                    self.peer = Some(peer);
                }
            }
            file::RFSA_PORT => {
                self.diagnostic.stage = "receive/rfsa-parse";
                let q = wire::parse_rfsa(request)?;
                self.diagnostic.stage = "receive/rfsa-geometry";
                self.geometry.ok_or(Error::Uncertain)?.rfsa(q)?;
                self.diagnostic.stage = "receive/rfsa-peer";
                if self.rfsa_peer.is_some_and(|p| p != peer) {
                    return Err(Error::Correlation);
                }
                self.rfsa_peer = Some(peer);
            }
            _ => return Err(Error::Unsupported),
        }
        let data = bytes(request)?;
        self.queued += data.len();
        self.queue.push_back(Pending { local, peer, bytes: data });
        Ok(())
    }
    fn poll_inner(&mut self, memory: &mut impl Memory) -> transport::Result<Option<file::Reply>> {
        self.valid().map_err(mapped)?;
        if self.active.is_some() {
            return Ok(None);
        }
        let Some(p) = self.queue.pop_front() else { return Ok(None) };
        self.queued -= p.bytes.len();
        self.diagnostic = file::Diagnostic {
            stage: "poll/context",
            failed: false,
            request: Some(file::RequestMeta::capture(p.local, p.peer, &p.bytes)),
            expected_rmtfs: self.peer,
            expected_rfsa: self.rfsa_peer,
            refused_alloc: None,
            iovec: None,
        };
        memory.begin()?;
        let (model, reply) = if p.local == file::RMTFS_PORT {
            let model = self.model.as_mut().ok_or(transport::Error::Missing)?;
            // Reject foreign/stale callers, wrong transaction and bad absolute ranges
            // before any shared payload read. Prepare validates again before mutation.
            self.diagnostic.stage = "poll/model-validation";
            if let Ok(wire::Request { operation: Operation::Io { direction, entries, .. }, .. }) = wire::parse(&p.bytes) {
                self.diagnostic.iovec = entries
                    .first()
                    .map(|e| ((e.sector, e.address, e.sectors), entries.len(), direction == Direction::Write));
            }
            let io = model.io_plan(p.peer, &p.bytes).map_err(mapped)?;
            memory.mark("plan");
            if let Some((plan, Direction::Write)) = &io {
                self.diagnostic.stage = "poll/shared-read-write-payload";
                for r in plan.ranges() {
                    for at in (0..r.bytes).step_by(CHUNK) {
                        let n = (r.bytes - at).min(CHUNK);
                        memory.read(r.buffer + at, &mut self.bounce[r.buffer + at..r.buffer + at + n])?;
                    }
                }
            }
            self.diagnostic.stage = "poll/model-prepare";
            let prepared = model.prepare(p.peer, &p.bytes, &self.bounce).map_err(mapped)?;
            memory.mark("prepare");
            self.diagnostic.stage = "poll/model-commit";
            let committed = model.commit(prepared, &mut self.bounce).map_err(mapped)?;
            memory.mark("commit");
            if let Some((plan, Direction::Read)) = &io {
                // A read's data goes out through the shared memory and is read back; each step names itself, since
                // the adapter reports every failure as Uncertain.
                for r in plan.ranges() {
                    for at in (0..r.bytes).step_by(CHUNK) {
                        let n = (r.bytes - at).min(CHUNK);
                        let offset = r.buffer + at;
                        let expected = &self.bounce[offset..offset + n];
                        self.diagnostic.stage = "poll/shared-write";
                        memory.write(offset, expected)?;
                        self.diagnostic.stage = "poll/shared-readback";
                        memory.read(offset, &mut self.scratch[..n])?;
                        if self.scratch[..n] != *expected {
                            self.diagnostic.stage = "poll/shared-mismatch";
                            return Err(transport::Error::Uncertain);
                        }
                    }
                }
            }
            let (ticket, body) = committed.into_parts();
            (Some(ticket), body)
        } else {
            self.diagnostic.stage = "poll/rfsa-parse";
            let request = wire::parse_rfsa(&p.bytes).map_err(mapped)?;
            self.diagnostic.stage = "poll/rfsa-replay";
            if let Some(old) = self.seen.iter_mut().find(|s| s.transaction == request.transaction) {
                if old.bytes != p.bytes || old.replies >= 4 {
                    return Err(transport::Error::Correlation);
                }
                old.replies += 1;
            } else {
                if self.seen.len() == RFSA_HISTORY {
                    return Err(transport::Error::Busy);
                }
                self.seen.push(Seen {
                    transaction: request.transaction,
                    bytes: bytes(&p.bytes).map_err(mapped)?,
                    replies: 1,
                });
            }
            (None, self.geometry.ok_or(transport::Error::Missing)?.rfsa(request).map_err(mapped)?)
        };
        self.diagnostic.stage = "poll/context-after-commit";
        memory.end()?;
        self.serial = self.serial.checked_add(1).ok_or(transport::Error::Range)?;
        let ticket = file::Ticket { owner: self.owner, serial: self.serial };
        self.active = Some(Active { ticket, model });
        Ok(Some(file::Reply { ticket, local: p.local, peer: p.peer, bytes: reply }))
    }
}
impl Services for Service {
    fn bind(&mut self, node: u32) -> transport::Result<()> {
        if self.poisoned || self.geometry.is_none() || self.node.is_some() || node == u32::MAX {
            self.quarantine();
            return Err(transport::Error::Correlation);
        }
        self.node = Some(node);
        Ok(())
    }
    fn receive(&mut self, local: u32, peer: Address, b: &[u8]) -> transport::Result<()> {
        let r = self.receive_inner(local, peer, b).map_err(mapped);
        if r.is_err() {
            self.diagnostic.failed = true;
            self.quarantine()
        }
        r
    }
    fn poll(&mut self, m: &mut impl Memory) -> transport::Result<Option<file::Reply>> {
        let r = self.poll_inner(m);
        if r.is_err() {
            self.diagnostic.failed = true;
            self.quarantine()
        }
        r
    }
    fn sent(&mut self, ticket: file::Ticket) -> transport::Result<()> {
        self.diagnostic.stage = "sent/receipt";
        self.diagnostic.failed = false;
        let r = (|| {
            self.valid().map_err(mapped)?;
            let active = self.active.as_ref().ok_or(transport::Error::Correlation)?;
            if active.ticket != ticket {
                return Err(transport::Error::Correlation);
            }
            if let Some(t) = active.model {
                self.model.as_mut().ok_or(transport::Error::Missing)?.sent(t).map_err(mapped)?
            }
            self.active = None;
            Ok(())
        })();
        if r.is_err() {
            self.diagnostic.failed = true;
            self.quarantine()
        }
        r
    }
    fn drained(&self) -> bool {
        !self.poisoned && self.node.is_some() && self.queue.is_empty() && self.active.is_none()
    }
    fn diagnostic(&self) -> file::Diagnostic {
        let mut d = self.diagnostic;
        d.refused_alloc = self.model.as_ref().and_then(|m| m.refused_alloc());
        d
    }
    fn quarantine(&mut self) {
        self.poisoned = true;
        if let Some(m) = &mut self.model {
            m.quarantine()
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        for bytes in [&mut self.bounce, &mut self.scratch] {
            for b in bytes.iter_mut() {
                unsafe { core::ptr::write_volatile(b, 0) }
            }
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
}
