//! Pointer-free projection of the pinned Mesa 26.1.6 Asahi/DRM calls.
//! Native transport validates actual kernel attachment types/rights separately.
//! A read-only Memory handle may have writable aliases: copy its body once
//! before decoding, and retain this owned snapshot throughout preparation.
use alloc::{string::String, vec::Vec};

pub const VERSION: u16 = 1;
pub const HEADER_BYTES: usize = 32;
pub const NATIVE_MESSAGE_BYTES: usize = 65536;
pub const MAX_BODY_BYTES: usize = 1 << 20;
pub const MAX_ARRAY: usize = 4096;
pub const MAX_COMMANDS: usize = 64;
pub const MAX_ATTACHMENTS: usize = 64;
pub const GRANULE: u64 = 16384;
pub const MESA_UAPI_SHA256: [u8; 32] = [
    0x69, 0xfe, 0x41, 0x6b, 0x72, 0x94, 0xdf, 0xec, 0x47, 0x94, 0x21, 0x7b, 0xd1, 0x13, 0x79, 0xef,
    0xfd, 0x53, 0xca, 0xff, 0x4e, 0x86, 0x01, 0x0b, 0xb8, 0x03, 0xf1, 0xb3, 0x4b, 0xdf, 0x5e, 0x89,
];
pub const FEATURE_SYNCOBJ: u64 = 1;
pub const FEATURE_TIMELINE: u64 = 2;
pub const FEATURE_WAIT_FOR_SUBMIT: u64 = 4;
pub const FEATURE_WAIT_AVAILABLE: u64 = 8;
pub const FEATURE_TRANSFER: u64 = 16;
pub const REQUIRED_MESA_FEATURES: u64 = 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Unsupported,
    TooLarge,
    Attachment,
    NoMemory,
}
type Result<T> = core::result::Result<T, Error>;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Hello = 1,
    GetCap,
    GetParams,
    GetTime,
    VmCreate,
    VmDestroy,
    VmBind,
    BoCreate,
    BoMap,
    BoClose,
    ObjectBind,
    ObjectUnbind,
    QueueCreate,
    QueueDestroy,
    Submit,
    SyncCreate,
    SyncDestroy,
    SyncReset,
    SyncSignal,
    SyncTransfer,
    SyncWait,
    SyncQuery,
    /// A BO backed by the client's own Memory, attached to the request.
    BoImport,
}
impl Op {
    fn parse(value: u16) -> Result<Self> {
        Ok(match value {
            1 => Self::Hello,
            2 => Self::GetCap,
            3 => Self::GetParams,
            4 => Self::GetTime,
            5 => Self::VmCreate,
            6 => Self::VmDestroy,
            7 => Self::VmBind,
            8 => Self::BoCreate,
            9 => Self::BoMap,
            10 => Self::BoClose,
            11 => Self::ObjectBind,
            12 => Self::ObjectUnbind,
            13 => Self::QueueCreate,
            14 => Self::QueueDestroy,
            15 => Self::Submit,
            16 => Self::SyncCreate,
            17 => Self::SyncDestroy,
            18 => Self::SyncReset,
            19 => Self::SyncSignal,
            20 => Self::SyncTransfer,
            21 => Self::SyncWait,
            22 => Self::SyncQuery,
            23 => Self::BoImport,
            _ => return Err(Error::Unsupported),
        })
    }
}

/// Flags encode transport shape only. No client-selected hardware operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub op: Op,
    pub request_id: u64,
    pub body_bytes: u32,
    pub status: i32,
    pub reply: bool,
    pub body_memory: bool,
    pub bo_memory: bool,
    /// Request only: the Memory a BoImport maps, after any body Memory.
    pub import_memory: bool,
}
impl Header {
    pub fn encode(self) -> Result<[u8; HEADER_BYTES]> {
        self.validate()?;
        let mut b = [0; HEADER_BYTES];
        b[..4].copy_from_slice(b"AGXC");
        b[4..6].copy_from_slice(&VERSION.to_le_bytes());
        b[6..8].copy_from_slice(&(self.op as u16).to_le_bytes());
        b[8..16].copy_from_slice(&self.request_id.to_le_bytes());
        b[16..20].copy_from_slice(&self.body_bytes.to_le_bytes());
        b[20..24].copy_from_slice(&self.status.to_le_bytes());
        let flags = u32::from(self.reply)
            | (u32::from(self.body_memory) << 1)
            | (u32::from(self.bo_memory) << 2)
            | (u32::from(self.import_memory) << 3);
        b[24..28].copy_from_slice(&flags.to_le_bytes());
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        if b.len() < HEADER_BYTES
            || &b[..4] != b"AGXC"
            || u16::from_le_bytes(b[4..6].try_into().unwrap()) != VERSION
            || b[28..32] != [0; 4]
        {
            return Err(Error::Malformed);
        }
        let flags = u32::from_le_bytes(b[24..28].try_into().unwrap());
        if flags & !15 != 0 {
            return Err(Error::Malformed);
        }
        let h = Self {
            op: Op::parse(u16::from_le_bytes(b[6..8].try_into().unwrap()))?,
            request_id: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            body_bytes: u32::from_le_bytes(b[16..20].try_into().unwrap()),
            status: i32::from_le_bytes(b[20..24].try_into().unwrap()),
            reply: flags & 1 != 0,
            body_memory: flags & 2 != 0,
            bo_memory: flags & 4 != 0,
            import_memory: flags & 8 != 0,
        };
        h.validate()?;
        Ok(h)
    }
    fn validate(self) -> Result<()> {
        if self.request_id == 0 || self.body_bytes as usize > MAX_BODY_BYTES {
            return Err(Error::TooLarge);
        }
        if !self.reply && (self.status != 0 || self.bo_memory) {
            return Err(Error::Malformed);
        }
        if self.import_memory != (!self.reply && self.op == Op::BoImport) {
            return Err(Error::Malformed);
        }
        if self.reply
            && (self.body_memory
                || self.status > 0
                || self.status < -4095
                || self.status != 0 && (self.body_bytes != 0 || self.bo_memory)
                || self.bo_memory != (self.status == 0 && self.op == Op::BoMap))
        {
            return Err(Error::Malformed);
        }
        if !self.body_memory && self.body_bytes as usize + HEADER_BYTES > NATIVE_MESSAGE_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
    /// Request attachments: fresh reply Channel, then optional request-data
    /// Memory, then a BoImport's Memory. Reply attachments: BO Memory only for
    /// a successful BoMap.
    pub fn attachment_count(self) -> usize {
        if self.reply {
            usize::from(self.bo_memory)
        } else {
            1 + usize::from(self.body_memory) + usize::from(self.import_memory)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    pub flags: u32,
    pub bo: u32,
    pub offset: u64,
    pub bytes: u64,
    pub address: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub handle: u32,
    pub value: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmitSync {
    pub timeline: bool,
    pub point: Point,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Hello,
    GetCap {
        capability: u64,
    },
    GetParams {
        size: u32,
    },
    GetTime,
    VmCreate {
        kernel_start: u64,
        kernel_end: u64,
    },
    VmDestroy {
        vm: u32,
    },
    VmBind {
        vm: u32,
        binds: Vec<Bind>,
    },
    BoCreate {
        size: u64,
        flags: u32,
        vm: u32,
    },
    /// Map `size` bytes of the attached Memory from `offset`. Both are whole
    /// granules; flags and `vm` mean what they do for BoCreate.
    BoImport {
        offset: u64,
        size: u64,
        flags: u32,
        vm: u32,
    },
    BoMap {
        bo: u32,
    },
    BoClose {
        bo: u32,
    },
    ObjectBind {
        bo: u32,
        offset: u64,
        bytes: u64,
    },
    ObjectUnbind {
        object: u32,
    },
    QueueCreate {
        vm: u32,
        priority: u32,
        usc_base: u64,
    },
    QueueDestroy {
        queue: u32,
    },
    Submit {
        queue: u32,
        in_sync_count: u32,
        syncs: Vec<SubmitSync>,
        commands: Vec<u8>,
    },
    SyncCreate {
        signaled: bool,
    },
    SyncDestroy {
        sync: u32,
    },
    SyncReset {
        handles: Vec<u32>,
    },
    SyncSignal {
        timeline: bool,
        points: Vec<Point>,
    },
    SyncTransfer {
        source: Point,
        destination: Point,
    },
    SyncWait {
        timeline: bool,
        points: Vec<Point>,
        flags: u32,
        absolute_timeout_ns: i64,
    },
    SyncQuery {
        handles: Vec<u32>,
        last_submitted: bool,
    },
}
impl Request {
    pub fn op(&self) -> Op {
        match self {
            Self::Hello => Op::Hello,
            Self::GetCap { .. } => Op::GetCap,
            Self::GetParams { .. } => Op::GetParams,
            Self::GetTime => Op::GetTime,
            Self::VmCreate { .. } => Op::VmCreate,
            Self::VmDestroy { .. } => Op::VmDestroy,
            Self::VmBind { .. } => Op::VmBind,
            Self::BoCreate { .. } => Op::BoCreate,
            Self::BoImport { .. } => Op::BoImport,
            Self::BoMap { .. } => Op::BoMap,
            Self::BoClose { .. } => Op::BoClose,
            Self::ObjectBind { .. } => Op::ObjectBind,
            Self::ObjectUnbind { .. } => Op::ObjectUnbind,
            Self::QueueCreate { .. } => Op::QueueCreate,
            Self::QueueDestroy { .. } => Op::QueueDestroy,
            Self::Submit { .. } => Op::Submit,
            Self::SyncCreate { .. } => Op::SyncCreate,
            Self::SyncDestroy { .. } => Op::SyncDestroy,
            Self::SyncReset { .. } => Op::SyncReset,
            Self::SyncSignal { .. } => Op::SyncSignal,
            Self::SyncTransfer { .. } => Op::SyncTransfer,
            Self::SyncWait { .. } => Op::SyncWait,
            Self::SyncQuery { .. } => Op::SyncQuery,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub uapi_sha256: [u8; 32],
    pub features: u64,
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub name: String,
    pub date: String,
    pub description: String,
    pub compatible: String,
}
impl Hello {
    /// Admission also needs an operational owner; codecs/lifetime tests cannot supply that proof.
    pub fn require_mesa_contract(&self) -> Result<()> {
        if self.uapi_sha256 != MESA_UAPI_SHA256
            || self.name != "asahi"
            || self.features & REQUIRED_MESA_FEATURES != REQUIRED_MESA_FEATURES
        {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Hello(Hello),
    Cap(u64),
    Params { reported_size: u32, bytes: Vec<u8> },
    Time(u64),
    VmCreated(u32),
    BoCreated { bo: u32, size: u64 },
    BoMap { size: u64 },
    ObjectBound(u32),
    QueueCreated(u32),
    SyncCreated(u32),
    Wait { first_signaled: u32 },
    Query(Vec<u64>),
    Empty,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestPacket {
    pub request_id: u64,
    pub request: Request,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPacket {
    pub request_id: u64,
    pub op: Op,
    pub result: core::result::Result<Reply, i32>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encoded {
    pub header: Header,
    pub body: Vec<u8>,
}
impl Encoded {
    /// Memory-bodied requests send only this header; caller transfers body Memory separately.
    pub fn channel_bytes(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        out.try_reserve_exact(
            HEADER_BYTES
                + if self.header.body_memory {
                    0
                } else {
                    self.body.len()
                },
        )
        .map_err(|_| Error::NoMemory)?;
        out.extend_from_slice(&self.header.encode()?);
        if !self.header.body_memory {
            out.extend_from_slice(&self.body);
        }
        Ok(out)
    }
}

struct Writer(Vec<u8>);
impl Writer {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn bytes(&mut self, b: &[u8]) -> Result<()> {
        if self
            .0
            .len()
            .checked_add(b.len())
            .is_none_or(|n| n > MAX_BODY_BYTES)
        {
            return Err(Error::TooLarge);
        }
        self.0.try_reserve(b.len()).map_err(|_| Error::NoMemory)?;
        self.0.extend_from_slice(b);
        Ok(())
    }
    fn u32(&mut self, x: u32) -> Result<()> {
        self.bytes(&x.to_le_bytes())
    }
    fn u64(&mut self, x: u64) -> Result<()> {
        self.bytes(&x.to_le_bytes())
    }
    fn count(&mut self, n: usize) -> Result<()> {
        if n > MAX_ARRAY {
            return Err(Error::TooLarge);
        }
        self.u32(n as u32)
    }
    fn boolean(&mut self, x: bool) -> Result<()> {
        self.u32(u32::from(x))
    }
    fn point(&mut self, p: Point) -> Result<()> {
        self.u32(p.handle)?;
        self.u64(p.value)
    }
    fn points(&mut self, p: &[Point]) -> Result<()> {
        self.count(p.len())?;
        for x in p {
            self.point(*x)?;
        }
        Ok(())
    }
    fn handles(&mut self, p: &[u32]) -> Result<()> {
        self.count(p.len())?;
        for x in p {
            self.u32(*x)?;
        }
        Ok(())
    }
    fn text(&mut self, s: &str) -> Result<()> {
        if s.len() > 256 {
            return Err(Error::TooLarge);
        }
        self.u32(s.len() as u32)?;
        self.bytes(s.as_bytes())
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&n| n <= self.bytes.len())
            .ok_or(Error::Malformed)?;
        let b = &self.bytes[self.at..end];
        self.at = end;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > MAX_ARRAY {
            return Err(Error::TooLarge);
        }
        Ok(n)
    }
    fn boolean(&mut self) -> Result<bool> {
        match self.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Malformed),
        }
    }
    fn point(&mut self) -> Result<Point> {
        Ok(Point {
            handle: self.u32()?,
            value: self.u64()?,
        })
    }
    fn vec<T>(&mut self, n: usize, mut read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut v = Vec::new();
        v.try_reserve_exact(n).map_err(|_| Error::NoMemory)?;
        for _ in 0..n {
            v.push(read(self)?)
        }
        Ok(v)
    }
    fn points(&mut self) -> Result<Vec<Point>> {
        let n = self.count()?;
        self.vec(n, |r| r.point())
    }
    fn handles(&mut self) -> Result<Vec<u32>> {
        let n = self.count()?;
        self.vec(n, |r| r.u32())
    }
    fn text(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        if n > 256 {
            return Err(Error::TooLarge);
        }
        String::from_utf8(owned(self.take(n)?)?).map_err(|_| Error::Malformed)
    }
    fn done(&self) -> Result<()> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
}
fn owned(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| Error::NoMemory)?;
    out.extend_from_slice(bytes);
    Ok(out)
}

fn finish(request_id: u64, op: Op, reply: bool, status: i32, body: Vec<u8>) -> Result<Encoded> {
    let header = Header {
        op,
        request_id,
        body_bytes: body.len() as u32,
        status,
        reply,
        body_memory: !reply && body.len() + HEADER_BYTES > NATIVE_MESSAGE_BYTES,
        bo_memory: reply && status == 0 && op == Op::BoMap,
        import_memory: !reply && op == Op::BoImport,
    };
    header.validate()?;
    Ok(Encoded { header, body })
}
pub fn encode_request(p: &RequestPacket) -> Result<Encoded> {
    let mut w = Writer::new();
    match &p.request {
        Request::Hello | Request::GetTime => {}
        Request::GetCap { capability } => w.u64(*capability)?,
        Request::GetParams { size } => w.u32(*size)?,
        Request::VmCreate {
            kernel_start,
            kernel_end,
        } => {
            w.u64(*kernel_start)?;
            w.u64(*kernel_end)?;
        }
        Request::VmDestroy { vm } => w.u32(*vm)?,
        Request::VmBind { vm, binds } => {
            w.u32(*vm)?;
            w.count(binds.len())?;
            for b in binds {
                w.u32(b.flags)?;
                w.u32(b.bo)?;
                w.u64(b.offset)?;
                w.u64(b.bytes)?;
                w.u64(b.address)?;
            }
        }
        Request::BoCreate { size, flags, vm } => {
            w.u64(*size)?;
            w.u32(*flags)?;
            w.u32(*vm)?;
        }
        Request::BoImport {
            offset,
            size,
            flags,
            vm,
        } => {
            w.u64(*offset)?;
            w.u64(*size)?;
            w.u32(*flags)?;
            w.u32(*vm)?;
        }
        Request::BoMap { bo } | Request::BoClose { bo } => w.u32(*bo)?,
        Request::ObjectBind { bo, offset, bytes } => {
            w.u32(*bo)?;
            w.u64(*offset)?;
            w.u64(*bytes)?;
        }
        Request::ObjectUnbind { object } => w.u32(*object)?,
        Request::QueueCreate {
            vm,
            priority,
            usc_base,
        } => {
            w.u32(*vm)?;
            w.u32(*priority)?;
            w.u64(*usc_base)?;
        }
        Request::QueueDestroy { queue } => w.u32(*queue)?,
        Request::Submit {
            queue,
            in_sync_count,
            syncs,
            commands,
        } => {
            w.u32(*queue)?;
            w.u32(*in_sync_count)?;
            w.count(syncs.len())?;
            for s in syncs {
                w.boolean(s.timeline)?;
                w.point(s.point)?;
            }
            w.u32(commands.len().try_into().map_err(|_| Error::TooLarge)?)?;
            w.bytes(commands)?;
        }
        Request::SyncCreate { signaled } => w.boolean(*signaled)?,
        Request::SyncDestroy { sync } => w.u32(*sync)?,
        Request::SyncReset { handles } => w.handles(handles)?,
        Request::SyncSignal { timeline, points } => {
            w.boolean(*timeline)?;
            w.points(points)?;
        }
        Request::SyncTransfer {
            source,
            destination,
        } => {
            w.point(*source)?;
            w.point(*destination)?;
        }
        Request::SyncWait {
            timeline,
            points,
            flags,
            absolute_timeout_ns,
        } => {
            w.boolean(*timeline)?;
            w.u32(*flags)?;
            w.u64(*absolute_timeout_ns as u64)?;
            w.points(points)?;
        }
        Request::SyncQuery {
            handles,
            last_submitted,
        } => {
            w.boolean(*last_submitted)?;
            w.handles(handles)?;
        }
    }
    let encoded = finish(p.request_id, p.request.op(), false, 0, w.0)?;
    // Encoder obeys exactly the decoder's bounded, pinned contract.
    let channel = encoded.channel_bytes()?;
    decode_request(
        &channel,
        encoded
            .header
            .body_memory
            .then_some(encoded.body.as_slice()),
    )?;
    Ok(encoded)
}
fn reader<'a>(channel: &'a [u8], memory: Option<&'a [u8]>) -> Result<(Header, Reader<'a>)> {
    let h = Header::decode(channel)?;
    let body = if h.body_memory {
        if channel.len() != HEADER_BYTES {
            return Err(Error::Malformed);
        }
        memory.ok_or(Error::Attachment)?
    } else {
        if memory.is_some() {
            return Err(Error::Attachment);
        }
        channel.get(HEADER_BYTES..).ok_or(Error::Malformed)?
    };
    if body.len() != h.body_bytes as usize {
        return Err(Error::Malformed);
    }
    Ok((h, Reader { bytes: body, at: 0 }))
}
pub fn decode_request(channel: &[u8], copied_memory: Option<&[u8]>) -> Result<RequestPacket> {
    let (h, mut r) = reader(channel, copied_memory)?;
    if h.reply {
        return Err(Error::Malformed);
    }
    let request = match h.op {
        Op::Hello => Request::Hello,
        Op::GetCap => Request::GetCap {
            capability: r.u64()?,
        },
        Op::GetParams => {
            let size = r.u32()?;
            if size as usize > MAX_BODY_BYTES {
                return Err(Error::TooLarge);
            }
            Request::GetParams { size }
        }
        Op::GetTime => Request::GetTime,
        Op::VmCreate => Request::VmCreate {
            kernel_start: r.u64()?,
            kernel_end: r.u64()?,
        },
        Op::VmDestroy => Request::VmDestroy { vm: r.u32()? },
        Op::VmBind => {
            let vm = r.u32()?;
            let n = r.count()?;
            let binds = r.vec(n, |r| {
                Ok(Bind {
                    flags: r.u32()?,
                    bo: r.u32()?,
                    offset: r.u64()?,
                    bytes: r.u64()?,
                    address: r.u64()?,
                })
            })?;
            for b in &binds {
                if b.flags & !15 != 0 {
                    return Err(Error::Unsupported);
                }
            }
            Request::VmBind { vm, binds }
        }
        Op::BoCreate => {
            let size = r.u64()?;
            let flags = r.u32()?;
            let vm = r.u32()?;
            if size == 0 || size.checked_add(GRANULE - 1).is_none() {
                return Err(Error::TooLarge);
            }
            if flags & !3 != 0 {
                return Err(Error::Unsupported);
            }
            Request::BoCreate { size, flags, vm }
        }
        Op::BoImport => {
            let offset = r.u64()?;
            let size = r.u64()?;
            let flags = r.u32()?;
            let vm = r.u32()?;
            if size == 0 || size % GRANULE != 0 || offset % GRANULE != 0 {
                return Err(Error::Malformed);
            }
            if offset.checked_add(size).is_none() {
                return Err(Error::TooLarge);
            }
            if flags & !3 != 0 {
                return Err(Error::Unsupported);
            }
            Request::BoImport {
                offset,
                size,
                flags,
                vm,
            }
        }
        Op::BoMap => Request::BoMap { bo: r.u32()? },
        Op::BoClose => Request::BoClose { bo: r.u32()? },
        Op::ObjectBind => Request::ObjectBind {
            bo: r.u32()?,
            offset: r.u64()?,
            bytes: r.u64()?,
        },
        Op::ObjectUnbind => Request::ObjectUnbind { object: r.u32()? },
        Op::QueueCreate => {
            let vm = r.u32()?;
            let priority = r.u32()?;
            let usc_base = r.u64()?;
            if priority > 1 {
                return Err(Error::Unsupported);
            }
            Request::QueueCreate {
                vm,
                priority,
                usc_base,
            }
        }
        Op::QueueDestroy => Request::QueueDestroy { queue: r.u32()? },
        Op::Submit => {
            let queue = r.u32()?;
            let in_sync_count = r.u32()?;
            let n = r.count()?;
            if in_sync_count as usize > n {
                return Err(Error::Malformed);
            }
            let syncs = r.vec(n, |r| {
                let timeline = r.boolean()?;
                let point = r.point()?;
                if !timeline && point.value != 0 {
                    return Err(Error::Malformed);
                }
                Ok(SubmitSync { timeline, point })
            })?;
            let n = r.u32()? as usize;
            let commands = owned(r.take(n)?)?;
            inspect_commands(&commands)?;
            Request::Submit {
                queue,
                in_sync_count,
                syncs,
                commands,
            }
        }
        Op::SyncCreate => Request::SyncCreate {
            signaled: r.boolean()?,
        },
        Op::SyncDestroy => Request::SyncDestroy { sync: r.u32()? },
        Op::SyncReset => Request::SyncReset {
            handles: r.handles()?,
        },
        Op::SyncSignal => {
            let timeline = r.boolean()?;
            let points = r.points()?;
            check_points(timeline, &points)?;
            Request::SyncSignal { timeline, points }
        }
        Op::SyncTransfer => Request::SyncTransfer {
            source: r.point()?,
            destination: r.point()?,
        },
        Op::SyncWait => {
            let timeline = r.boolean()?;
            let flags = r.u32()?;
            let absolute_timeout_ns = r.u64()? as i64;
            if flags & !7 != 0 || !timeline && flags & 4 != 0 {
                return Err(Error::Unsupported);
            }
            let points = r.points()?;
            check_points(timeline, &points)?;
            Request::SyncWait {
                timeline,
                points,
                flags,
                absolute_timeout_ns,
            }
        }
        Op::SyncQuery => Request::SyncQuery {
            last_submitted: r.boolean()?,
            handles: r.handles()?,
        },
    };
    r.done()?;
    Ok(RequestPacket {
        request_id: h.request_id,
        request,
    })
}
fn check_points(timeline: bool, p: &[Point]) -> Result<()> {
    if !timeline && p.iter().any(|p| p.value != 0) {
        Err(Error::Malformed)
    } else {
        Ok(())
    }
}

/// Structural inspection only. The trusted owner still validates every hardware
/// command field/address against its VM and translates it into firmware structures.
pub fn inspect_commands(bytes: &[u8]) -> Result<CommandCounts> {
    if bytes.len() > MAX_BODY_BYTES {
        return Err(Error::TooLarge);
    }
    let mut at = 0usize;
    let mut render = 0usize;
    let mut compute = 0usize;
    let mut attachments = 0usize;
    let mut max_attachment_list = 0usize;
    while at < bytes.len() {
        let h = bytes
            .get(at..at.checked_add(8).ok_or(Error::Malformed)?)
            .ok_or(Error::Malformed)?;
        let kind = u16::from_le_bytes(h[..2].try_into().unwrap());
        let size = u16::from_le_bytes(h[2..4].try_into().unwrap()) as usize;
        let vdm = u16::from_le_bytes(h[4..6].try_into().unwrap());
        let cdm = u16::from_le_bytes(h[6..8].try_into().unwrap());
        at += 8;
        let end = at
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or(Error::Malformed)?;
        match kind {
            0 | 1 => {
                if vdm != u16::MAX && vdm as usize > render
                    || cdm != u16::MAX && cdm as usize > compute
                {
                    return Err(Error::Malformed);
                }
                if kind == 0 { render += 1 } else { compute += 1 }
            }
            2..=4 => {
                if vdm != u16::MAX
                    || cdm != u16::MAX
                    || size % 24 != 0
                    || size / 24 > MAX_ATTACHMENTS
                {
                    return Err(Error::Malformed);
                }
                attachments += size / 24;
                max_attachment_list = max_attachment_list.max(size / 24);
                for a in bytes[at..end].chunks_exact(24) {
                    let pointer = u64::from_le_bytes(a[..8].try_into().unwrap());
                    let n = u64::from_le_bytes(a[8..16].try_into().unwrap());
                    if a[16..] != [0; 8] || pointer.checked_add(n).is_none() {
                        return Err(Error::Malformed);
                    }
                }
            }
            _ => return Err(Error::Unsupported),
        }
        if render + compute > MAX_COMMANDS {
            return Err(Error::TooLarge);
        }
        at = end;
    }
    if render + compute == 0 {
        return Err(Error::Malformed);
    }
    Ok(CommandCounts {
        render,
        compute,
        attachments,
        max_attachment_list,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandCounts {
    pub render: usize,
    pub compute: usize,
    pub attachments: usize,
    pub max_attachment_list: usize,
}

pub fn encode_reply(p: &ReplyPacket) -> Result<Encoded> {
    let mut w = Writer::new();
    let status = match &p.result {
        Err(code) => {
            if *code >= 0 {
                return Err(Error::Malformed);
            }
            *code
        }
        Ok(reply) => {
            match (p.op, reply) {
                (Op::Hello, Reply::Hello(h)) => {
                    w.bytes(&h.uapi_sha256)?;
                    w.u64(h.features)?;
                    w.u32(h.major)?;
                    w.u32(h.minor)?;
                    w.u32(h.patch)?;
                    w.text(&h.name)?;
                    w.text(&h.date)?;
                    w.text(&h.description)?;
                    w.text(&h.compatible)?;
                }
                (Op::GetCap, Reply::Cap(x)) | (Op::GetTime, Reply::Time(x)) => w.u64(*x)?,
                (
                    Op::GetParams,
                    Reply::Params {
                        reported_size,
                        bytes,
                    },
                ) => {
                    if bytes.len() > *reported_size as usize {
                        return Err(Error::Malformed);
                    }
                    w.u32(*reported_size)?;
                    w.u32(bytes.len().try_into().map_err(|_| Error::TooLarge)?)?;
                    w.bytes(bytes)?;
                }
                (Op::VmCreate, Reply::VmCreated(x))
                | (Op::ObjectBind, Reply::ObjectBound(x))
                | (Op::QueueCreate, Reply::QueueCreated(x))
                | (Op::SyncCreate, Reply::SyncCreated(x)) => w.u32(*x)?,
                (Op::BoCreate | Op::BoImport, Reply::BoCreated { bo, size }) => {
                    w.u32(*bo)?;
                    w.u64(*size)?;
                }
                (Op::BoMap, Reply::BoMap { size }) => w.u64(*size)?,
                (Op::SyncWait, Reply::Wait { first_signaled }) => w.u32(*first_signaled)?,
                (Op::SyncQuery, Reply::Query(v)) => {
                    w.count(v.len())?;
                    for x in v {
                        w.u64(*x)?;
                    }
                }
                (
                    Op::VmDestroy
                    | Op::VmBind
                    | Op::BoClose
                    | Op::ObjectUnbind
                    | Op::QueueDestroy
                    | Op::Submit
                    | Op::SyncDestroy
                    | Op::SyncReset
                    | Op::SyncSignal
                    | Op::SyncTransfer,
                    Reply::Empty,
                ) => {}
                _ => return Err(Error::Malformed),
            }
            0
        }
    };
    finish(p.request_id, p.op, true, status, w.0)
}
pub fn decode_reply(channel: &[u8]) -> Result<ReplyPacket> {
    let (h, mut r) = reader(channel, None)?;
    if !h.reply {
        return Err(Error::Malformed);
    }
    if h.status < 0 {
        return Ok(ReplyPacket {
            request_id: h.request_id,
            op: h.op,
            result: Err(h.status),
        });
    }
    let reply = match h.op {
        Op::Hello => {
            let uapi_sha256 = r.take(32)?.try_into().unwrap();
            Reply::Hello(Hello {
                uapi_sha256,
                features: r.u64()?,
                major: r.u32()?,
                minor: r.u32()?,
                patch: r.u32()?,
                name: r.text()?,
                date: r.text()?,
                description: r.text()?,
                compatible: r.text()?,
            })
        }
        Op::GetCap => Reply::Cap(r.u64()?),
        Op::GetTime => Reply::Time(r.u64()?),
        Op::GetParams => {
            let reported_size = r.u32()?;
            let n = r.u32()? as usize;
            if n > reported_size as usize {
                return Err(Error::Malformed);
            }
            Reply::Params {
                reported_size,
                bytes: owned(r.take(n)?)?,
            }
        }
        Op::VmCreate => Reply::VmCreated(r.u32()?),
        Op::ObjectBind => Reply::ObjectBound(r.u32()?),
        Op::QueueCreate => Reply::QueueCreated(r.u32()?),
        Op::SyncCreate => Reply::SyncCreated(r.u32()?),
        Op::BoCreate | Op::BoImport => Reply::BoCreated {
            bo: r.u32()?,
            size: r.u64()?,
        },
        Op::BoMap => Reply::BoMap { size: r.u64()? },
        Op::SyncWait => Reply::Wait {
            first_signaled: r.u32()?,
        },
        Op::SyncQuery => {
            let n = r.count()?;
            Reply::Query(r.vec(n, |r| r.u64())?)
        }
        _ => Reply::Empty,
    };
    r.done()?;
    Ok(ReplyPacket {
        request_id: h.request_id,
        op: h.op,
        result: Ok(reply),
    })
}
