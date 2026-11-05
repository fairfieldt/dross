//! Fixed, read-only cold0405 parent receipt. No bridge lease or PM authority.
//! Trusted caller retains its actual owned0405 endpoint and a quiet duplicate.
//! Ancestry is sampled from the enumerated bridge roster, never atomically pinned.
pub const LEAF: u16 = 0x0405;
pub const PARENT: u16 = 0x0041;
pub const REQUEST_LEN: usize = 32;
pub const REPLY_LEN: usize = 272;
pub const MAX_BRIDGES: usize = 32;
pub const SAMPLE_NS: u64 = 500_000_000;
/// Logical config fields; native Pcid::read uses aligned32-bit ECAM loads.
/// Known standard headers are checked before their payload; no vendor reads.
pub const READS: [(u16, u8); 22] = [
    (0, 4),
    (8, 4),
    (14, 1),
    (4, 2),
    (6, 2),
    (0x34, 1),
    (0x50, 2),
    (0x58, 2),
    (0xa0, 2),
    (0xc0, 2),
    (0xc4, 4),
    (0x52, 2),
    (0x54, 2),
    (0x5a, 2),
    (0x62, 2),
    (0x64, 4),
    (0x68, 2),
    (0x6a, 2),
    (0x18, 4),
    (0x20, 4),
    (0x1e, 2),
    (0x3e, 2),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub phase: u32,
    pub nonce: u64,
    pub sequence: u64,
}
impl Request {
    pub fn encode(self) -> [u8; REQUEST_LEN] {
        let mut b = [0; REQUEST_LEN];
        b[..4].copy_from_slice(b"APR1");
        b[4..8].copy_from_slice(&self.phase.to_le_bytes());
        b[8..16].copy_from_slice(&self.nonce.to_le_bytes());
        b[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != REQUEST_LEN || !is_request(b) || b[24..] != [0; 8] {
            return None;
        }
        let r = Self {
            phase: u32::from_le_bytes(b[4..8].try_into().ok()?),
            nonce: u64::from_le_bytes(b[8..16].try_into().ok()?),
            sequence: u64::from_le_bytes(b[16..24].try_into().ok()?),
        };
        ((1..=4).contains(&r.phase) && r.nonce != 0 && r.sequence != 0).then_some(r)
    }
}
pub fn is_request(b: &[u8]) -> bool {
    b.starts_with(b"APR1")
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Frame = 1,
    Owner,
    Cold,
    Sequence,
    Identity,
    Capability,
    Power,
    Decode,
    Topology,
    Changed,
    Deadline,
}
impl Error {
    fn from_status(v: i32) -> Option<Option<Self>> {
        Some(match v {
            0 => None,
            -1 => Some(Self::Frame),
            -2 => Some(Self::Owner),
            -3 => Some(Self::Cold),
            -4 => Some(Self::Sequence),
            -5 => Some(Self::Identity),
            -6 => Some(Self::Capability),
            -7 => Some(Self::Power),
            -8 => Some(Self::Decode),
            -9 => Some(Self::Topology),
            -10 => Some(Self::Changed),
            -11 => Some(Self::Deadline),
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub error: Error,
    pub bdf: u16,
    pub offset: u16,
}
type Result<T> = core::result::Result<T, Fault>;
fn fault(error: Error, bdf: u16, offset: u16) -> Fault {
    Fault { error, bdf, offset }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bridge {
    pub bdf: u16,
    pub id: u32,
    pub class: u32,
}
/// Metadata copied from the provider's actual Function.Info; not a wire decoder
/// or a caller-supplied assignment. Keeping this module runtime-free lets the
/// same read-only policy and native routing run under host tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bar {
    pub phys: u64,
    pub size: u64,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Leaf {
    pub bdf: u16,
    pub id: u32,
    pub class: u32,
    pub bars: [Bar; 6],
}
pub struct Context<'a> {
    pub client: usize,
    pub owner: Option<usize>,
    pub domain: Option<u32>,
    pub irq_count: usize,
    pub running: bool,
    pub power_epoch: u64,
    pub saved_count: usize,
    pub first_bus: u8,
    pub last_bus: u8,
    pub leaf: Option<Leaf>,
    pub bridges: &'a [Bridge],
}
/// Deliberately has no config write, BAR/table access, IRQ, lease or DMA method.
pub trait Host {
    fn now_ns(&mut self) -> u64;
    fn read(&mut self, bdf: u16, offset: u16, width: u8) -> u32;
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Route {
    bdf: u16,
    id: u32,
    class_revision: u32,
    header: u8,
    buses: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub request: Request,
    pub error: Option<Fault>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub power_epoch: u64,
    pub bar_start: u64,
    pub bar_size: u64,
    pub bar_flags: u32,
    pub first_bus: u8,
    pub last_bus: u8,
    pub bridge_count: u16,
    pub running: bool,
    pub saved_count: u32,
    pub first: [u32; READS.len()],
    pub last: [u32; READS.len()],
}
impl Reply {
    fn new(request: Request, c: &Context<'_>) -> Self {
        let bar = c.leaf.unwrap_or_default().bars[0];
        Self {
            request,
            error: None,
            start_ns: 0,
            end_ns: 0,
            power_epoch: c.power_epoch,
            bar_start: bar.phys,
            bar_size: bar.size,
            bar_flags: bar.flags,
            first_bus: c.first_bus,
            last_bus: c.last_bus,
            bridge_count: c.bridges.len().min(u16::MAX as usize) as u16,
            running: c.running,
            saved_count: c.saved_count.min(u32::MAX as usize) as u32,
            first: [0; READS.len()],
            last: [0; READS.len()],
        }
    }
    pub fn encode(&self) -> [u8; REPLY_LEN] {
        let mut b = [0; REPLY_LEN];
        b[..4].copy_from_slice(b"APA1");
        b[4..8].copy_from_slice(&self.request.phase.to_le_bytes());
        b[8..16].copy_from_slice(&self.request.nonce.to_le_bytes());
        b[16..24].copy_from_slice(&self.request.sequence.to_le_bytes());
        let (status, bdf, offset) = self
            .error
            .map_or((0, 0xffff, 0), |f| (-(f.error as i32), f.bdf, f.offset));
        b[24..28].copy_from_slice(&status.to_le_bytes());
        b[28..30].copy_from_slice(&bdf.to_le_bytes());
        b[30..32].copy_from_slice(&offset.to_le_bytes());
        for (at, v) in [
            (32, self.start_ns),
            (40, self.end_ns),
            (48, self.power_epoch),
            (56, self.bar_start),
            (64, self.bar_size),
        ] {
            b[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[72..76].copy_from_slice(&self.bar_flags.to_le_bytes());
        b[76..78].copy_from_slice(&PARENT.to_le_bytes());
        b[78..80].copy_from_slice(&LEAF.to_le_bytes());
        b[80] = self.first_bus;
        b[81] = self.last_bus;
        b[82..84].copy_from_slice(&self.bridge_count.to_le_bytes());
        b[84..86].copy_from_slice(&(READS.len() as u16).to_le_bytes());
        b[86] = u8::from(!self.running);
        b[88..92].copy_from_slice(&self.saved_count.to_le_bytes());
        for (base, values) in [(96, &self.first), (184, &self.last)] {
            for (i, v) in values.iter().enumerate() {
                b[base + i * 4..base + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Option<Self> {
        if handles != 0
            || b.len() != REPLY_LEN
            || &b[..4] != b"APA1"
            || b[86] > 1
            || b[87] != 0
            || b[92..96] != [0; 4]
        {
            return None;
        }
        let u16_at = |a| u16::from_le_bytes(b[a..a + 2].try_into().unwrap());
        let u32_at = |a| u32::from_le_bytes(b[a..a + 4].try_into().unwrap());
        let u64_at = |a| u64::from_le_bytes(b[a..a + 8].try_into().unwrap());
        if u16_at(76) != PARENT || u16_at(78) != LEAF || u16_at(84) != READS.len() as u16 {
            return None;
        }
        let error = Error::from_status(u32_at(24) as i32)?.map(|error| Fault {
            error,
            bdf: u16_at(28),
            offset: u16_at(30),
        });
        if error.is_none() && (u16_at(28) != 0xffff || u16_at(30) != 0) {
            return None;
        }
        let mut r = Self {
            request: Request {
                phase: u32_at(4),
                nonce: u64_at(8),
                sequence: u64_at(16),
            },
            error,
            start_ns: u64_at(32),
            end_ns: u64_at(40),
            power_epoch: u64_at(48),
            bar_start: u64_at(56),
            bar_size: u64_at(64),
            bar_flags: u32_at(72),
            first_bus: b[80],
            last_bus: b[81],
            bridge_count: u16_at(82),
            running: b[86] == 0,
            saved_count: u32_at(88),
            first: [0; READS.len()],
            last: [0; READS.len()],
        };
        for (base, values) in [(96, &mut r.first), (184, &mut r.last)] {
            for (i, v) in values.iter_mut().enumerate() {
                *v = u32_at(base + i * 4);
            }
        }
        if r.error.is_none() && !r.accepts(r.request) {
            return None;
        }
        Some(r)
    }
    /// Correlation and success shape; consumer additionally checks its leaf guards.
    pub fn accepts(&self, r: Request) -> bool {
        self.request == r
            && self.error.is_none()
            && (1..=4).contains(&r.phase)
            && r.nonce != 0
            && r.sequence == r.phase as u64
            && self.power_epoch == 0
            && self.running
            && self.saved_count == 0
            && self.first_bus == 0
            && self.last_bus >= 4
            && (1..=MAX_BRIDGES as u16).contains(&self.bridge_count)
            && self.bar_size == 0x40000
            && self.bar_flags == 0
            && self.bar_start != 0
            && self.bar_start & 0x3ffff == 0
            && self
                .bar_start
                .checked_add(self.bar_size)
                .is_some_and(|n| n <= 0x1_0000_0000)
            && self.end_ns >= self.start_ns
            && self.start_ns.checked_add(SAMPLE_NS).is_some()
            && self.end_ns - self.start_ns < SAMPLE_NS
            && self.first == self.last
            && validate_parent(&self.first).is_ok()
            && window_covers(&self.first, self.bar_start, self.bar_size)
    }
}
#[derive(Clone, Copy)]
struct Proof {
    parent: [u32; READS.len()],
    routes: [Route; MAX_BRIDGES],
    bar_start: u64,
}
#[derive(Default)]
struct Slot {
    client: usize,
    nonce: u64,
    next: u32,
    failed: bool,
    proof: Option<Proof>,
}
#[derive(Default)]
pub struct Observer {
    slot: Option<Slot>,
}
impl Observer {
    /// Uncertain reply delivery poisons only this observer, never global PCI.
    pub fn delivery_failed(&mut self, client: usize) {
        if let Some(s) = self.slot.as_mut().filter(|s| s.client == client) {
            s.failed = true;
        }
    }
    /// The native loop calls this BEFORE legacy Request::decode, on the SAME
    /// owned client channel. Non-APR1 frames return None to the unchanged handler.
    /// Refusal only poisons this owner's observer slot; never global PCI power.
    pub fn route(
        &mut self,
        host: &mut impl Host,
        c: &Context<'_>,
        bytes: &[u8],
        handles: usize,
    ) -> Option<[u8; REPLY_LEN]> {
        if !is_request(bytes) {
            return None;
        }
        let echo = Request {
            phase: bytes
                .get(4..8)
                .map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap())),
            nonce: bytes
                .get(8..16)
                .map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap())),
            sequence: bytes
                .get(16..24)
                .map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap())),
        };
        let mut reply = Reply::new(echo, c);
        let result = (|| {
            if c.owner != Some(c.client) || c.client >= 64 || c.domain.is_some() || c.irq_count != 0
            {
                // A later restoration cannot erase an uncertainty that this
                // SAME retained caller already observed. Foreign callers must
                // not poison the actual owner's observation session.
                self.delivery_failed(c.client);
                return Err(fault(Error::Owner, LEAF, 0));
            }
            let slot = self.slot.get_or_insert_with(|| Slot {
                client: c.client,
                ..Slot::default()
            });
            if slot.client != c.client {
                return Err(fault(Error::Owner, LEAF, 0));
            }
            if slot.failed {
                return Err(fault(Error::Sequence, LEAF, 0));
            }
            let result = (|| {
                if handles != 0 {
                    return Err(fault(Error::Frame, LEAF, 0));
                }
                let r = Request::decode(bytes).ok_or(fault(Error::Frame, LEAF, 0))?;
                if !c.running || c.power_epoch != 0 || c.saved_count != 0 {
                    return Err(fault(Error::Cold, LEAF, 0));
                }
                let next = if slot.next == 0 { 1 } else { slot.next };
                if r.phase != next
                    || r.sequence != next as u64
                    || (next != 1 && slot.nonce != r.nonce)
                {
                    return Err(fault(Error::Sequence, LEAF, 0));
                }
                let proof = sample(host, c, &mut reply)?;
                if slot.proof.is_some_and(|first: Proof| {
                    first.parent != proof.parent
                        || first.routes != proof.routes
                        || first.bar_start != proof.bar_start
                }) {
                    return Err(fault(Error::Changed, PARENT, 0x18));
                }
                slot.proof = Some(proof);
                slot.nonce = r.nonce;
                slot.next = next + 1;
                Ok(())
            })();
            if result.is_err() {
                slot.failed = true;
            }
            result
        })();
        if let Err(error) = result {
            reply.error = Some(error);
        }
        Some(reply.encode())
    }
}
struct Reader<'a, H> {
    host: &'a mut H,
    start: u64,
    last: u64,
}
impl<'a, H: Host> Reader<'a, H> {
    fn new(host: &'a mut H) -> Result<Self> {
        let start = host.now_ns();
        if start.checked_add(SAMPLE_NS).is_none() {
            return Err(fault(Error::Deadline, PARENT, 0));
        }
        Ok(Self {
            host,
            start,
            last: start,
        })
    }
    fn clock(&mut self) -> Result<u64> {
        let now = self.host.now_ns();
        if now < self.last
            || now
                .checked_sub(self.start)
                .is_none_or(|elapsed| elapsed >= SAMPLE_NS)
        {
            return Err(fault(Error::Deadline, PARENT, 0));
        }
        self.last = now;
        Ok(now)
    }
    fn read(&mut self, bdf: u16, at: u16, width: u8) -> Result<u32> {
        self.clock()?;
        let v = self.host.read(bdf, at, width);
        self.clock()?;
        if v == match width {
            1 => 255,
            2 => 65535,
            _ => u32::MAX,
        } {
            return Err(fault(Error::Identity, bdf, at));
        }
        Ok(v)
    }
    fn expect(&mut self, bdf: u16, at: u16, width: u8, value: u32, error: Error) -> Result<u32> {
        let v = self.read(bdf, at, width)?;
        if v != value {
            return Err(fault(error, bdf, at));
        }
        Ok(v)
    }
}
fn leaf<H: Host>(r: &mut Reader<'_, H>, c: &Context<'_>, phase: u32) -> Result<()> {
    let info = c.leaf.ok_or(fault(Error::Owner, LEAF, 0))?;
    let bar = info.bars[0];
    if (info.bdf, info.id, info.class) != (LEAF, 0x15e2_1022, 0x048000)
        || bar.phys == 0
        || bar.phys & 0x3ffff != 0
        || bar.size != 0x40000
        || bar.flags != 0
        || bar
            .phys
            .checked_add(bar.size)
            .is_none_or(|n| n > 0x1_0000_0000)
        || info.bars[1..]
            .iter()
            .any(|b| b.phys != 0 || b.size != 0 || b.flags != 0)
    {
        return Err(fault(Error::Identity, LEAF, 0x10));
    }
    for (at, width, value) in [
        (0, 4, 0x15e2_1022),
        (8, 4, 0x0480_0050),
        (14, 1, 0x80),
        (0x2c, 4, 0x1776_1e44),
        (0x10, 4, bar.phys as u32),
        (0x14, 4, 0),
        (0x18, 4, 0),
        (0x1c, 4, 0),
        (0x20, 4, 0),
        (0x24, 4, 0),
        (0x34, 1, 0x48),
        (0x48, 2, 0x5009),
        (0x4a, 1, 8),
        (0x50, 2, 0x6401),
        (0x52, 2, 0xc803),
        (0x64, 2, 0xa010),
        (0x66, 2, 2),
        (0xa0, 2, 5),
        (0xa2, 2, 0x80),
        (0x54, 2, 8),
    ] {
        r.expect(
            LEAF,
            at,
            width,
            value,
            if at < 0x34 {
                Error::Identity
            } else {
                Error::Capability
            },
        )?;
    }
    r.expect(
        LEAF,
        4,
        2,
        match phase {
            1 => 0,
            2 => 0x400,
            _ => 0x402,
        },
        Error::Decode,
    )?;
    if r.read(LEAF, 6, 2)? != 0x10
        || r.read(LEAF, 0x6e, 2)? & 0x2f != 0
        || r.read(LEAF, 0x76, 2)? & 0x800 != 0
    {
        return Err(fault(Error::Power, LEAF, 6));
    }
    Ok(())
}
fn parent_field(at: u16, v: u32) -> Result<()> {
    let expected = match at {
        0 => Some(0x1648_1022),
        8 => Some(0x0604_0000),
        14 => Some(0x81),
        0x34 => Some(0x50),
        0x50 => Some(0x5801),
        0x58 => Some(0xa010),
        0xa0 => Some(0xc005),
        0xc0 => Some(0x000d),
        0xc4 => Some(0x1648_1022),
        0x52 => Some(0xc803),
        0x5a => Some(0x42),
        0x18 => Some(0x0004_0400),
        _ => None,
    };
    if expected.is_some_and(|e| v != e) {
        return Err(fault(
            if at <= 14 {
                Error::Identity
            } else {
                Error::Capability
            },
            PARENT,
            at,
        ));
    }
    if (at == 4 && v & 2 == 0)
        || (at == 0x54 && v & 3 != 0)
        || (at == 0x3e && v & 0x40 != 0)
        || (matches!(at, 6 | 0x1e) && v & 0xf908 != 0)
        || (at == 0x62 && v & 0x2f != 0)
        || (at == 0x68 && v & 0x30 != 0)
        || (at == 0x6a && (v & 0x800 != 0 || v & 0xf == 0 || v & 0x3f0 == 0))
    {
        return Err(fault(Error::Power, PARENT, at));
    }
    Ok(())
}
fn parent<H: Host>(r: &mut Reader<'_, H>) -> Result<[u32; READS.len()]> {
    let mut values = [0; READS.len()];
    for (i, &(at, width)) in READS.iter().enumerate() {
        let v = r.read(PARENT, at, width)?;
        values[i] = v;
        parent_field(at, v)?;
    }
    validate_parent(&values)?;
    Ok(values)
}
fn validate_parent(values: &[u32; READS.len()]) -> Result<()> {
    for (i, &(at, _)) in READS.iter().enumerate() {
        parent_field(at, values[i])?;
    }
    let value = |at| values[READS.iter().position(|&(a, _)| a == at).unwrap()];
    if value(0x64) & 0x10_0000 == 0 || value(0x6a) & 0x2000 == 0 {
        return Err(fault(Error::Power, PARENT, 0x6a));
    }
    // The qualified port reports link-active; accept only known PCIe speeds1..6
    // and widths from the standard encoding, within its advertised maximum.
    let cap = value(0x64);
    let sta = value(0x6a);
    let speed = sta & 15;
    let width = (sta >> 4) & 63;
    if !(1..=6).contains(&speed)
        || speed > (cap & 15)
        || ![1, 2, 4, 8, 12, 16, 32].contains(&width)
        || width > ((cap >> 4) & 63)
    {
        return Err(fault(Error::Power, PARENT, 0x6a));
    }
    Ok(())
}
fn routes<H: Host>(r: &mut Reader<'_, H>, c: &Context<'_>) -> Result<[Route; MAX_BRIDGES]> {
    if c.first_bus != 0 || c.last_bus < 4 || c.bridges.is_empty() || c.bridges.len() > MAX_BRIDGES {
        return Err(fault(Error::Topology, PARENT, 0x18));
    }
    let mut out = [Route::default(); MAX_BRIDGES];
    let mut parents = 0;
    for (i, b) in c.bridges.iter().enumerate() {
        if b.bdf >> 8 < c.first_bus as u16
            || b.bdf >> 8 > c.last_bus as u16
            || c.bridges[..i].iter().any(|p| p.bdf == b.bdf)
        {
            return Err(fault(Error::Topology, b.bdf, 0));
        }
        let id = r.read(b.bdf, 0, 4)?;
        let class_revision = r.read(b.bdf, 8, 4)?;
        let header = r.read(b.bdf, 14, 1)? as u8;
        let buses = r.read(b.bdf, 0x18, 4)?;
        if id != b.id || class_revision >> 8 != b.class || header & 0x7f != 1 || b.class != 0x060400
        {
            return Err(fault(Error::Topology, b.bdf, 0));
        }
        let primary = buses & 255;
        let secondary = (buses >> 8) & 255;
        let subordinate = (buses >> 16) & 255;
        if primary != (b.bdf >> 8) as u32
            || secondary <= primary
            || subordinate < secondary
            || subordinate > c.last_bus as u32
        {
            return Err(fault(Error::Topology, b.bdf, 0x18));
        }
        if secondary <= 4 && 4 <= subordinate {
            if b.bdf != PARENT || buses != 0x0004_0400 {
                return Err(fault(Error::Topology, b.bdf, 0x18));
            }
            parents += 1;
        }
        out[i] = Route {
            bdf: b.bdf,
            id,
            class_revision,
            header,
            buses,
        };
    }
    if parents != 1 {
        return Err(fault(Error::Topology, PARENT, 0x18));
    }
    Ok(out)
}
fn window_covers(values: &[u32; READS.len()], bar_start: u64, bar_size: u64) -> bool {
    let memory = values[READS.iter().position(|&(at, _)| at == 0x20).unwrap()];
    let (base, limit) = (memory & 65535, memory >> 16);
    let (start, end) = (
        ((base & 0xfff0) as u64) << 16,
        (((limit & 0xfff0) as u64) << 16) | 0xfffff,
    );
    (base | limit) & 15 == 0
        && start <= end
        && bar_start >= start
        && bar_size
            .checked_sub(1)
            .and_then(|size| bar_start.checked_add(size))
            .is_some_and(|last| last <= end)
}
fn sample(host: &mut impl Host, c: &Context<'_>, reply: &mut Reply) -> Result<Proof> {
    let mut r = Reader::new(host)?;
    reply.start_ns = r.start;
    leaf(&mut r, c, reply.request.phase)?;
    let first_routes = routes(&mut r, c)?;
    reply.first = parent(&mut r)?;
    if !window_covers(&reply.first, reply.bar_start, reply.bar_size) {
        return Err(fault(Error::Decode, PARENT, 0x20));
    }
    reply.last = parent(&mut r)?;
    if reply.first != reply.last || first_routes != routes(&mut r, c)? {
        return Err(fault(Error::Changed, PARENT, 0x18));
    }
    leaf(&mut r, c, reply.request.phase)?;
    reply.end_ns = r.clock()?;
    Ok(Proof {
        parent: reply.first,
        routes: first_routes,
        bar_start: reply.bar_start,
    })
}
#[cfg(test)]
#[path = "acp_parent/tests.rs"]
mod tests;
