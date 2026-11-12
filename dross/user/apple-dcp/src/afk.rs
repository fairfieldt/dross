// SPDX-License-Identifier: GPL-2.0-or-later
//! AFK ring buffers and EPIC framing on one RTKit endpoint (0x20..=0x2f).
//! Reference: Asahi Linux contributors, m1n1 cf37927d src/afk.c and src/afk.h.
//! The caller moves mailbox words and owns the DMA buffer; this module only
//! encodes, decodes and checks bounds.
use crate::{Error, timing::Reader};

/// Ring offsets, sizes and entries are in 64-byte blocks.
pub const BLOCK: usize = 64;
/// Queue entry magic `' POI'`, little endian in memory.
const MAGIC: u32 = u32::from_le_bytes(*b"IOP ");
/// bufsz at 0x00, rptr at 0x40, wptr at 0x80; data follows.
const RING_HEADER: usize = 3 * BLOCK;
/// magic, size, channel, type.
const ENTRY: usize = 16;

/// Memory the coprocessor also reads and writes. Offsets are bytes from the
/// start of the endpoint's shared buffer. `fence` must order all earlier
/// accesses before later ones, as seen by the device.
pub trait Shared {
    fn len(&self) -> usize;
    fn read(&self, offset: usize, out: &mut [u8]);
    fn write(&mut self, offset: usize, data: &[u8]);
    fn fence(&mut self) {}
}
impl Shared for [u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }
    fn read(&self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self[offset..offset + out.len()]);
    }
    fn write(&mut self, offset: usize, data: &[u8]) {
        self[offset..offset + data.len()].copy_from_slice(data);
    }
}
fn r32<S: Shared + ?Sized>(m: &S, offset: usize) -> u32 {
    let mut b = [0; 4];
    m.read(offset, &mut b);
    u32::from_le_bytes(b)
}
fn w32<S: Shared + ?Sized>(m: &mut S, offset: usize, value: u32) {
    m.write(offset, &value.to_le_bytes());
}
const fn align(n: usize) -> usize {
    (n + BLOCK - 1) & !(BLOCK - 1)
}

/// Mailbox message types, bits 63:48 of the endpoint word.
pub mod kind {
    pub const INIT: u16 = 0x80;
    pub const INIT_ACK: u16 = 0xa0;
    pub const GETBUF: u16 = 0x89;
    pub const GETBUF_ACK: u16 = 0xa1;
    pub const INIT_TX: u16 = 0x8a;
    pub const INIT_RX: u16 = 0x8b;
    pub const START: u16 = 0xa3;
    pub const START_ACK: u16 = 0x86;
    pub const SEND: u16 = 0xa2;
    pub const RECV: u16 = 0x85;
    pub const SHUTDOWN: u16 = 0xc0;
    pub const SHUTDOWN_ACK: u16 = 0xc1;
}
const fn word(kind: u16) -> u64 {
    (kind as u64) << 48
}
pub const fn init() -> u64 {
    word(kind::INIT)
}
pub const fn start() -> u64 {
    word(kind::START)
}
pub const fn shutdown() -> u64 {
    word(kind::SHUTDOWN)
}
/// Tell the coprocessor where the transmit ring now ends.
pub const fn send(wptr: u32) -> u64 {
    word(kind::SEND) | wptr as u64
}
/// Answer GETBUF with the buffer's device address.
pub fn buffer(dva: u64) -> Result<u64, Error> {
    if dva >> 48 != 0 || dva == 0 {
        return Err(Error::Bounds);
    }
    Ok(word(kind::GETBUF_ACK) | dva)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming {
    InitAck,
    /// The coprocessor asks for one shared buffer holding both rings.
    GetBuffer {
        bytes: usize,
        tag: u16,
    },
    /// A ring inside that buffer: `rx` is the ring this side reads.
    InitRing {
        rx: bool,
        offset: usize,
        bytes: usize,
        tag: u16,
    },
    Recv,
    StartAck,
    ShutdownAck,
    Unknown(u16),
}
pub fn decode(message: u64) -> Incoming {
    let kind = (message >> 48) as u16;
    let tag = message as u16;
    match kind {
        kind::INIT_ACK => Incoming::InitAck,
        kind::GETBUF => Incoming::GetBuffer {
            bytes: ((message >> 16) & 0xffff) as usize * BLOCK,
            tag,
        },
        kind::INIT_TX | kind::INIT_RX => Incoming::InitRing {
            rx: kind == kind::INIT_RX,
            offset: ((message >> 32) & 0xffff) as usize * BLOCK,
            bytes: ((message >> 16) & 0xffff) as usize * BLOCK,
            tag,
        },
        kind::RECV => Incoming::Recv,
        kind::START_ACK => Incoming::StartAck,
        kind::SHUTDOWN_ACK => Incoming::ShutdownAck,
        other => Incoming::Unknown(other),
    }
}

/// One queue within the shared buffer, checked against the coprocessor's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    base: usize,
    size: usize,
}
/// A received entry: its payload is `len` bytes at `offset` in the shared buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub channel: u32,
    pub kind: u32,
    pub offset: usize,
    pub len: usize,
    rptr: usize,
}
impl Ring {
    pub fn new<S: Shared + ?Sized>(mem: &S, offset: usize, bytes: usize) -> Result<Self, Error> {
        let end = offset.checked_add(bytes).ok_or(Error::Bounds)?;
        if end > mem.len() || bytes <= RING_HEADER || offset % BLOCK != 0 {
            return Err(Error::Bounds);
        }
        let size = r32(mem, offset) as usize;
        if size + RING_HEADER != bytes || size % BLOCK != 0 {
            return Err(Error::Format);
        }
        Ok(Self { base: offset, size })
    }
    fn data(&self) -> usize {
        self.base + RING_HEADER
    }
    fn pointer<S: Shared + ?Sized>(&self, mem: &S, at: usize) -> Result<usize, Error> {
        let value = r32(mem, self.base + at) as usize;
        if value >= self.size || value % BLOCK != 0 {
            return Err(Error::Bounds);
        }
        Ok(value)
    }
    fn rptr<S: Shared + ?Sized>(&self, mem: &S) -> Result<usize, Error> {
        self.pointer(mem, 0x40)
    }
    fn wptr<S: Shared + ?Sized>(&self, mem: &S) -> Result<usize, Error> {
        self.pointer(mem, 0x80)
    }
    pub fn pending<S: Shared + ?Sized>(&self, mem: &S) -> Result<bool, Error> {
        Ok(self.rptr(mem)? != self.wptr(mem)?)
    }
    /// (channel, payload length, entry type) of a valid entry at `at`.
    fn header<S: Shared + ?Sized>(&self, mem: &S, at: usize) -> Option<(u32, usize, u32)> {
        let h = self.data() + at;
        if r32(mem, h) != MAGIC {
            return None;
        }
        Some((r32(mem, h + 8), r32(mem, h + 4) as usize, r32(mem, h + 12)))
    }
    /// The oldest unread entry. An entry that would not fit before the end was
    /// written from the start of the ring, where a copy of its header precedes it.
    pub fn peek<S: Shared + ?Sized>(&self, mem: &mut S) -> Result<Option<Entry>, Error> {
        mem.fence();
        let mut rptr = self.rptr(mem)?;
        if rptr == self.wptr(mem)? {
            return Ok(None);
        }
        let (mut channel, mut len, mut kind) = self.header(mem, rptr).ok_or(Error::Format)?;
        if rptr + ENTRY + len > self.size {
            rptr = 0;
            (channel, len, kind) = self.header(mem, 0).ok_or(Error::Format)?;
            w32(mem, self.base + 0x40, 0);
        }
        if rptr + ENTRY + len > self.size {
            return Err(Error::Bounds);
        }
        Ok(Some(Entry {
            channel,
            kind,
            offset: self.data() + rptr + ENTRY,
            len,
            rptr,
        }))
    }
    /// Release `entry` back to the coprocessor.
    pub fn ack<S: Shared + ?Sized>(&self, mem: &mut S, entry: &Entry) -> Result<(), Error> {
        let next = align(entry.rptr + ENTRY + entry.len);
        if next > self.size {
            return Err(Error::Bounds);
        }
        mem.fence();
        w32(
            mem,
            self.base + 0x40,
            if next == self.size { 0 } else { next as u32 },
        );
        mem.fence();
        Ok(())
    }
    /// Queue one entry; returns the new write pointer for `send`.
    pub fn push<S: Shared + ?Sized>(
        &self,
        mem: &mut S,
        channel: u32,
        kind: u32,
        data: &[u8],
    ) -> Result<u32, Error> {
        mem.fence();
        let rptr = self.rptr(mem)?;
        let mut wptr = self.wptr(mem)?;
        let advance = align(ENTRY + data.len());
        if advance >= self.size {
            return Err(Error::Bounds);
        }
        let full = if wptr < rptr {
            advance >= rptr - wptr
        } else {
            let above = advance < self.size - wptr || (advance == self.size - wptr && rptr != 0);
            !above && advance >= rptr
        };
        if full {
            return Err(Error::Unsupported);
        }
        let mut header = [0u8; ENTRY];
        header[..4].copy_from_slice(&MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        header[8..12].copy_from_slice(&channel.to_le_bytes());
        header[12..].copy_from_slice(&kind.to_le_bytes());
        mem.write(self.data() + wptr, &header);
        wptr += ENTRY;
        if data.len() > self.size - wptr {
            mem.write(self.data(), &header);
            wptr = ENTRY;
        }
        mem.write(self.data() + wptr, data);
        wptr = align(wptr + data.len());
        if wptr >= self.size {
            wptr = 0;
        }
        mem.fence();
        w32(mem, self.base + 0x80, wptr as u32);
        mem.fence();
        Ok(wptr as u32)
    }
}
/// Queue entry types.
pub const NOTIFY: u32 = 0;
pub const COMMAND: u32 = 3;
pub const REPLY: u32 = 4;
pub const NOTIFY_ACK: u32 = 8;
/// EPIC sub-header categories.
pub const CAT_REPORT: u8 = 0x00;
pub const CAT_NOTIFY: u8 = 0x10;
pub const CAT_REPLY: u8 = 0x20;
pub const CAT_COMMAND: u8 = 0x30;
pub const SUB_ANNOUNCE: u16 = 0x30;
pub const SUB_STD_SERVICE: u16 = 0xc0;
const HDR: usize = 16;
const SUB: usize = 24;
const CMD: usize = 30;
pub const COMMAND_BYTES: usize = HDR + SUB + CMD;

/// One EPIC message: header, sub-header and its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Epic<'a> {
    pub seq: u16,
    pub category: u8,
    pub kind: u16,
    pub sub_seq: u16,
    pub body: &'a [u8],
}
pub fn parse(entry: &[u8]) -> Result<Epic<'_>, Error> {
    if entry.len() < HDR + SUB {
        return Err(Error::Bounds);
    }
    let sub = &entry[HDR..HDR + SUB];
    let length = u32::from_le_bytes(sub[..4].try_into().unwrap()) as usize;
    let body = &entry[HDR + SUB..];
    if length > body.len() {
        return Err(Error::Bounds);
    }
    Ok(Epic {
        seq: u16::from_le_bytes(entry[1..3].try_into().unwrap()),
        category: sub[5],
        kind: u16::from_le_bytes(sub[6..8].try_into().unwrap()),
        sub_seq: u16::from_le_bytes(sub[16..18].try_into().unwrap()),
        body: &body[..length],
    })
}
/// A command naming the transmit and receive buffers by device address.
pub fn command(seq: u16, kind: u16, tx: (u64, u32), rx: (u64, u32)) -> [u8; COMMAND_BYTES] {
    let mut m = [0u8; COMMAND_BYTES];
    m[0] = 2;
    m[1..3].copy_from_slice(&seq.to_le_bytes());
    let s = HDR;
    m[s..s + 4].copy_from_slice(&(CMD as u32).to_le_bytes());
    m[s + 4] = 4;
    m[s + 5] = CAT_COMMAND;
    m[s + 6..s + 8].copy_from_slice(&kind.to_le_bytes());
    let c = HDR + SUB;
    m[c + 4..c + 12].copy_from_slice(&rx.0.to_le_bytes());
    m[c + 12..c + 20].copy_from_slice(&tx.0.to_le_bytes());
    m[c + 20..c + 24].copy_from_slice(&rx.1.to_le_bytes());
    m[c + 24..c + 28].copy_from_slice(&tx.1.to_le_bytes());
    m
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub retcode: u32,
    pub rx_dva: u64,
    pub rx_len: u32,
}
pub fn reply(epic: &Epic<'_>) -> Result<Reply, Error> {
    let b = epic.body;
    if epic.category != CAT_REPLY || b.len() < CMD {
        return Err(Error::Format);
    }
    Ok(Reply {
        retcode: u32::from_le_bytes(b[..4].try_into().unwrap()),
        rx_dva: u64::from_le_bytes(b[4..12].try_into().unwrap()),
        rx_len: u32::from_le_bytes(b[20..24].try_into().unwrap()),
    })
}
/// The service a channel announces: its provider class when the announcement
/// carries properties, otherwise its fixed name.
pub fn announced_service<'a>(epic: &Epic<'a>) -> Result<&'a [u8], Error> {
    if epic.category != CAT_REPORT || epic.kind != SUB_ANNOUNCE || epic.body.len() < 32 {
        return Err(Error::Format);
    }
    let (name, props) = epic.body.split_at(32);
    if props.len() <= 36 {
        let end = name.iter().position(|&b| b == 0).unwrap_or(32);
        return Ok(&name[..end]);
    }
    provider_class(props)
}
fn provider_class(props: &[u8]) -> Result<&[u8], Error> {
    let mut r = Reader {
        bytes: props,
        pos: 0,
        budget: 4096,
    };
    if r.word()? != 0xd3 {
        return Err(Error::Format);
    }
    let (kind, pairs) = r.tag()?;
    if kind != 1 || pairs > r.budget / 2 {
        return Err(Error::Format);
    }
    for _ in 0..pairs {
        let (kind, len) = r.tag()?;
        if kind != 9 {
            return Err(Error::Format);
        }
        if r.take(len)? == b"EPICProviderClass" {
            let (kind, len) = r.tag()?;
            if kind != 9 {
                return Err(Error::Format);
            }
            let value = r.take(len)?;
            return Ok(value.split(|&b| b == 0).next().unwrap_or(value));
        }
        r.skip(0)?;
    }
    Err(Error::Missing)
}

/// What the caller must do after `Endpoint::handle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    /// Allocate `bytes` of shared memory, then call `buffer_ready`.
    Allocate {
        bytes: usize,
    },
    /// Send this word on the endpoint.
    Send(u64),
    /// The receive ring has entries.
    DataReady,
    Started,
    Stopped,
}
/// The bring-up state of one EPIC endpoint.
#[derive(Debug, Default)]
pub struct Endpoint {
    tag: Option<u16>,
    buffer: bool,
    tx: Option<Ring>,
    rx: Option<Ring>,
    started: bool,
    seq: u16,
}
impl Endpoint {
    pub const fn new() -> Self {
        Self {
            tag: None,
            buffer: false,
            tx: None,
            rx: None,
            started: false,
            seq: 0,
        }
    }
    pub fn started(&self) -> bool {
        self.started
    }
    pub fn rings(&self) -> Option<(Ring, Ring)> {
        Some((self.tx?, self.rx?))
    }
    pub fn next_seq(&mut self) -> u16 {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        seq
    }
    /// The answer to GETBUF once the buffer is mapped at `dva`.
    pub fn buffer_ready(&mut self, dva: u64) -> Result<u64, Error> {
        if self.tag.is_none() || self.buffer {
            return Err(Error::Format);
        }
        let message = buffer(dva)?;
        self.buffer = true;
        Ok(message)
    }
    /// `mem` is the shared buffer once `buffer_ready` has run.
    pub fn handle<S: Shared + ?Sized>(
        &mut self,
        message: u64,
        mem: Option<&S>,
    ) -> Result<Action, Error> {
        Ok(match decode(message) {
            Incoming::InitAck | Incoming::Unknown(_) => Action::None,
            Incoming::GetBuffer { bytes, tag } => {
                if self.tag.is_some() || bytes == 0 {
                    return Err(Error::Duplicate);
                }
                self.tag = Some(tag);
                Action::Allocate { bytes }
            }
            Incoming::InitRing {
                rx,
                offset,
                bytes,
                tag,
            } => {
                let mem = mem.filter(|_| self.buffer).ok_or(Error::Missing)?;
                if Some(tag) != self.tag {
                    return Err(Error::Format);
                }
                let slot = if rx { &mut self.rx } else { &mut self.tx };
                if slot.is_some() {
                    return Err(Error::Duplicate);
                }
                *slot = Some(Ring::new(mem, offset, bytes)?);
                if self.tx.is_some() && self.rx.is_some() {
                    Action::Send(start())
                } else {
                    Action::None
                }
            }
            Incoming::Recv => match (self.rx, mem) {
                (Some(rx), Some(mem)) if rx.pending(mem)? => Action::DataReady,
                _ => Action::None,
            },
            Incoming::StartAck => {
                self.started = true;
                Action::Started
            }
            Incoming::ShutdownAck => {
                self.started = false;
                Action::Stopped
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    fn ring(mem: &mut [u8], offset: usize, data: usize) -> Ring {
        mem[offset..offset + 4].copy_from_slice(&(data as u32).to_le_bytes());
        Ring::new(mem, offset, data + RING_HEADER).unwrap()
    }

    #[test]
    fn mailbox_fields_match_the_source_layout() {
        assert_eq!(init(), 0x0080 << 48);
        assert_eq!(send(0x1c0), (0xa2 << 48) | 0x1c0);
        assert_eq!(buffer(0xfa00_0000).unwrap(), (0xa1 << 48) | 0xfa00_0000);
        assert!(buffer(1 << 48).is_err());
        assert_eq!(
            decode((0x89 << 48) | (0x200 << 16) | 0x7),
            Incoming::GetBuffer {
                bytes: 0x200 * 64,
                tag: 7
            }
        );
        assert_eq!(
            decode((0x8b << 48) | (0x40 << 32) | (0x100 << 16) | 7),
            Incoming::InitRing {
                rx: true,
                offset: 0x1000,
                bytes: 0x4000,
                tag: 7
            }
        );
    }

    #[test]
    fn push_then_peek_round_trips_and_wraps_with_a_copied_header() {
        let mut mem = vec![0u8; 4096];
        let r = ring(&mut mem, 0, 512);
        let mut sent = 0;
        for round in 0..20u32 {
            let data = vec![round as u8; 100 + round as usize];
            let wptr = r.push(&mut mem[..], 1, COMMAND, &data).unwrap();
            assert_eq!(wptr as usize % BLOCK, 0);
            let e = r.peek(&mut mem[..]).unwrap().unwrap();
            assert_eq!((e.channel, e.kind, e.len), (1, COMMAND, data.len()));
            assert_eq!(&mem[e.offset..e.offset + e.len], &data[..]);
            r.ack(&mut mem[..], &e).unwrap();
            assert!(!r.pending(&mem[..]).unwrap());
            sent += 1;
        }
        assert_eq!(sent, 20);
    }

    #[test]
    fn a_full_ring_refuses_instead_of_overwriting_unread_entries() {
        let mut mem = vec![0u8; 1024];
        let r = ring(&mut mem, 0, 256);
        r.push(&mut mem[..], 0, NOTIFY, &[1; 40]).unwrap();
        r.push(&mut mem[..], 0, NOTIFY, &[2; 40]).unwrap();
        r.push(&mut mem[..], 0, NOTIFY, &[3; 40]).unwrap();
        assert_eq!(
            r.push(&mut mem[..], 0, NOTIFY, &[4; 40]),
            Err(Error::Unsupported)
        );
        let first = r.peek(&mut mem[..]).unwrap().unwrap();
        assert_eq!(mem[first.offset], 1);
    }

    #[test]
    fn rings_reject_bad_headers_pointers_and_magic() {
        let mut mem = vec![0u8; 1024];
        mem[..4].copy_from_slice(&100u32.to_le_bytes());
        assert_eq!(
            Ring::new(&mem[..], 0, 100 + RING_HEADER),
            Err(Error::Format)
        );
        assert_eq!(Ring::new(&mem[..], 0, 4096), Err(Error::Bounds));
        let r = ring(&mut mem, 0, 256);
        mem[0x80..0x84].copy_from_slice(&64u32.to_le_bytes());
        assert_eq!(r.peek(&mut mem[..]), Err(Error::Format));
        mem[0x80..0x84].copy_from_slice(&65u32.to_le_bytes());
        assert_eq!(r.peek(&mut mem[..]), Err(Error::Bounds));
    }

    #[test]
    fn command_and_reply_use_the_packed_offsets() {
        let m = command(5, 0xc0, (0x1000, 0x20), (0x2000, 0x4000));
        assert_eq!(&m[..4], &[2, 5, 0, 0]);
        let e = parse(&m).unwrap();
        assert_eq!((e.category, e.kind, e.body.len()), (CAT_COMMAND, 0xc0, CMD));
        assert_eq!(&e.body[4..12], &0x2000u64.to_le_bytes());
        assert_eq!(&e.body[12..20], &0x1000u64.to_le_bytes());
        let mut answer = m;
        answer[HDR + 5] = CAT_REPLY;
        answer[HDR + SUB + 20..HDR + SUB + 24].copy_from_slice(&12u32.to_le_bytes());
        let r = reply(&parse(&answer).unwrap()).unwrap();
        assert_eq!(
            r,
            Reply {
                retcode: 0,
                rx_dva: 0x2000,
                rx_len: 12
            }
        );
        assert!(parse(&m[..HDR + SUB + 4]).is_err());
    }

    fn string(out: &mut std::vec::Vec<u8>, s: &[u8]) {
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(&((9u32 << 24) | s.len() as u32).to_le_bytes());
        out.extend_from_slice(s);
    }

    #[test]
    fn announcements_name_their_provider_class() {
        let mut props = vec![];
        props.extend_from_slice(&0xd3u32.to_le_bytes());
        props.extend_from_slice(&((1u32 << 24) | 2).to_le_bytes());
        string(&mut props, b"EPICName");
        string(&mut props, b"dispext0");
        string(&mut props, b"EPICProviderClass");
        string(&mut props, b"disp0-service\0");
        let mut body = vec![0u8; 32];
        body[..5].copy_from_slice(b"other");
        body.extend_from_slice(&props);
        let epic = Epic {
            seq: 0,
            category: CAT_REPORT,
            kind: SUB_ANNOUNCE,
            sub_seq: 0,
            body: &body,
        };
        assert_eq!(announced_service(&epic).unwrap(), b"disp0-service");
        let short = Epic {
            body: &body[..40],
            ..epic
        };
        assert_eq!(announced_service(&short).unwrap(), b"other");
    }

    #[test]
    fn endpoint_bring_up_follows_getbuf_rings_then_start() {
        let mut mem = vec![0u8; 0x2000];
        let mut ep = Endpoint::new();
        let none: Option<&[u8]> = None;
        assert_eq!(
            ep.handle((0x89u64 << 48) | (0x80 << 16) | 3, none).unwrap(),
            Action::Allocate { bytes: 0x2000 }
        );
        assert_eq!(ep.buffer_ready(0x1_0000).unwrap(), (0xa1 << 48) | 0x1_0000);
        mem[..4].copy_from_slice(&(0x1000 - RING_HEADER as u32).to_le_bytes());
        mem[0x1000..0x1004].copy_from_slice(&(0x1000 - RING_HEADER as u32).to_le_bytes());
        let tx = (0x8au64 << 48) | (0x40 << 16) | 3;
        let rx = (0x8bu64 << 48) | (0x40 << 32) | (0x40 << 16) | 3;
        assert_eq!(ep.handle(tx, Some(&mem[..])).unwrap(), Action::None);
        assert_eq!(ep.handle(tx, Some(&mem[..])), Err(Error::Duplicate));
        assert_eq!(
            ep.handle(rx, Some(&mem[..])).unwrap(),
            Action::Send(start())
        );
        assert_eq!(
            ep.handle(0x86u64 << 48, Some(&mem[..])).unwrap(),
            Action::Started
        );
        assert!(ep.started());
        let wrong_tag = (0x8bu64 << 48) | (0x40 << 32) | (0x40 << 16) | 4;
        assert_eq!(
            Endpoint::new().handle(wrong_tag, Some(&mem[..])),
            Err(Error::Missing)
        );
    }
}
