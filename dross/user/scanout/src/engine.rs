// SPDX-License-Identifier: GPL-2.0-or-later
//! ENGINE (`protocol/schema.def`): a display driver's 2D engine, for the window server that holds its scanout. The
//! engine fills rectangles with a colour and copies rectangles, within video memory: on the scanout surface, and in a
//! heap of video memory the driver lends the window server for surfaces of its own (window pixels it keeps there, a
//! tile of the desktop's pattern), which it writes with the CPU through the memory HELLO hands it.
//!
//! A driver that can have the engine read system memory (radeond through the RV100's PCI GART, as a bus master) also
//! lends staging memory: ordinary cacheable memory the window server writes at memory speed, which ops may copy from
//! (`Target::staging`), so that what the CPU drew reaches video memory without the CPU writing across the bus.
//!
//! Requests start with an op u32. HELLO (nothing more) is answered with `Heap`, the heap's memory and, if
//! `Heap::staging` isn't zero, the staging memory. RUN is followed
//! by a count u32 and that many 32-byte `Op`s, which the driver checks first (all or none run), then runs in order and
//! waits for: the reply (`Done`) comes once the engine has finished writing, so what the CPU writes or reads in video
//! memory after it can't race the engine. The scanout keeps its own channel; this one is optional beside it.
//!
//! A driver's run serves RUN only after a HELLO of its own: a RUN before one is refused with ESTALE. A driver that
//! restarted may lend different memory, and what the client kept in the old (its windows' pixels) may be gone, so the
//! client says HELLO again and starts its heap afresh. radeond, for one, lends the kernel's console's memory with the
//! rest from the first HELLO, when the window server has the display, and the console draws there again in the gap
//! while a run restarts.
//!
//! Served by radeond on the RV100 (the VAIO's Mobility M6); windowd uses it when its session is given the channel
//! (desktop/core/src/accel.rs draws through it).
extern crate alloc;
use dross_rt::protocol::schema;

pub const HELLO: u32 = schema::ENGINE_HELLO;
pub const RUN: u32 = schema::ENGINE_RUN;
/// The length of each op.
pub const OP: usize = 32;
/// The most ops one RUN may carry: its message stays within the kernel's 64 KiB.
pub const MAX_OPS: usize = 2000;
/// `Target::offset` for the scanout surface rather than the heap.
pub const SCANOUT: u32 = u32::MAX;
/// Set in `Target::offset` for the staging memory rather than the heap; a copy's source only.
pub const STAGING: u32 = 1 << 31;
/// The largest width, height or coordinate an op may give.
pub const MAX_COORDINATE: u32 = 8191;

pub const EINVAL: i32 = -22;
pub const ENODEV: i32 = -19;
pub const EIO: i32 = -5;
/// RUN before this run of the driver had a HELLO: say HELLO again.
pub const ESTALE: i32 = -116;

/// Where an op draws or reads: the scanout, or a surface in the heap `offset` bytes in, `pitch` bytes a line, or one in
/// the staging memory (`STAGING` set in the offset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub offset: u32,
    pub pitch: u32,
}
impl Target {
    pub const SCANOUT: Target = Target { offset: SCANOUT, pitch: 0 };
    pub fn is_scanout(self) -> bool {
        self.offset == SCANOUT
    }
    pub fn staging(offset: u32, pitch: u32) -> Target {
        Target { offset: STAGING | offset, pitch }
    }
    pub fn is_staging(self) -> bool {
        !self.is_scanout() && self.offset & STAGING != 0
    }
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `area` of `to` set to `color`: a pixel of the scanout's format (`crate::Format`), 0xRRGGBB at 32 bits and RGB565
    /// at 16. The engine fills with it as it is: a window server that dithers to 16 bits gives only colours that need
    /// no dither, or draws the rest itself.
    Fill { to: Target, area: Area, color: u32 },
    /// `area` of `to` copied from the same size at `at` in `from`. The two may overlap: it copies as if through a
    /// buffer.
    Copy { from: Target, at: (u16, u16), to: Target, area: Area },
}

const FILL: u8 = 1;
const COPY: u8 = 2;

impl Op {
    pub fn encode(&self) -> [u8; OP] {
        let mut out = [0; OP];
        let (kind, to, area) = match *self {
            Op::Fill { to, area, .. } => (FILL, to, area),
            Op::Copy { to, area, .. } => (COPY, to, area),
        };
        out[0] = kind;
        out[4..8].copy_from_slice(&to.offset.to_le_bytes());
        out[8..12].copy_from_slice(&to.pitch.to_le_bytes());
        for (i, value) in [area.x, area.y, area.w, area.h].into_iter().enumerate() {
            out[12 + i * 2..14 + i * 2].copy_from_slice(&value.to_le_bytes());
        }
        match *self {
            Op::Fill { color, .. } => out[20..24].copy_from_slice(&color.to_le_bytes()),
            Op::Copy { from, at, .. } => {
                out[20..24].copy_from_slice(&from.offset.to_le_bytes());
                out[24..28].copy_from_slice(&from.pitch.to_le_bytes());
                out[28..30].copy_from_slice(&at.0.to_le_bytes());
                out[30..32].copy_from_slice(&at.1.to_le_bytes());
            }
        }
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Op> {
        let bytes: &[u8; OP] = bytes.try_into().ok()?;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let half = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
        let to = Target { offset: word(4), pitch: word(8) };
        let area = Area { x: half(12), y: half(14), w: half(16), h: half(18) };
        if bytes[1..4] != [0; 3] {
            return None;
        }
        match bytes[0] {
            FILL if bytes[24..] == [0; 8] => Some(Op::Fill { to, area, color: word(20) }),
            COPY => Some(Op::Copy { from: Target { offset: word(20), pitch: word(24) }, at: (half(28), half(30)), to, area }),
            _ => None,
        }
    }
}

/// What HELLO answers: the heap's size and what its surfaces must keep to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heap {
    /// Bytes of video memory in the heap; its memory handle maps exactly these.
    pub bytes: u32,
    /// The scanout's size, which ops on it keep within.
    pub width: u32,
    pub height: u32,
    /// Bytes a pixel, the scanout's (its `crate::Format`), which surfaces in the heap and the staging memory share:
    /// the engine copies without converting.
    pub pixel_bytes: u32,
    /// What a surface's offset and pitch must be multiples of, in the heap and in the staging memory.
    pub offset_align: u32,
    pub pitch_align: u32,
    /// Bytes of staging memory, whose handle follows the heap's; 0 for none.
    pub staging: u32,
}
impl Heap {
    pub const REPLY: usize = 4 + 7 * 4;
    pub fn encode(&self) -> [u8; Self::REPLY] {
        let mut out = [0; Self::REPLY];
        let words =
            [0, self.bytes, self.width, self.height, self.pixel_bytes, self.offset_align, self.pitch_align, self.staging];
        for (i, word) in words.into_iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
    /// A HELLO reply's heap, or the driver's refusal (a negative errno).
    pub fn decode(bytes: &[u8]) -> Result<Heap, i32> {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        if bytes.len() < 4 {
            return Err(EIO);
        }
        match word(0) as i32 {
            0 if bytes.len() == Self::REPLY => {}
            0 => return Err(EIO),
            status => return Err(status),
        }
        let heap = Heap {
            bytes: word(4),
            width: word(8),
            height: word(12),
            pixel_bytes: word(16),
            offset_align: word(20),
            pitch_align: word(24),
            staging: word(28),
        };
        let power = |n: u32| n != 0 && n.is_power_of_two();
        let sane = power(heap.offset_align) && power(heap.pitch_align) && matches!(heap.pixel_bytes, 2 | 4);
        if sane { Ok(heap) } else { Err(EIO) }
    }
    /// Whether every pixel `op` touches lies in the scanout, the heap or (read) the staging memory, at the alignment
    /// the engine needs.
    pub fn allows(&self, op: &Op) -> bool {
        let (targets, area): (&[(Target, u16, u16)], Area) = match op {
            Op::Fill { to, area, .. } => (&[(*to, area.x, area.y)], *area),
            Op::Copy { from, at, to, area } => (&[(*from, at.0, at.1), (*to, area.x, area.y)], *area),
        };
        let written = match op {
            Op::Fill { to, .. } | Op::Copy { to, .. } => *to,
        };
        if written.is_staging() {
            return false;
        }
        if area.w == 0 || area.h == 0 || area.w as u32 > MAX_COORDINATE || area.h as u32 > MAX_COORDINATE {
            return false;
        }
        targets.iter().all(|&(target, x, y)| {
            let (right, bottom) = (x as u32 + area.w as u32, y as u32 + area.h as u32);
            if right > MAX_COORDINATE || bottom > MAX_COORDINATE {
                return false;
            }
            if target.is_scanout() {
                return target.pitch == 0 && right <= self.width && bottom <= self.height;
            }
            let (offset, bytes) =
                if target.is_staging() { (target.offset & !STAGING, self.staging) } else { (target.offset, self.bytes) };
            let line = right as u64 * self.pixel_bytes as u64;
            let end = offset as u64 + (bottom as u64 - 1) * target.pitch as u64 + line;
            offset.is_multiple_of(self.offset_align)
                && target.pitch != 0
                && target.pitch.is_multiple_of(self.pitch_align)
                && line <= target.pitch as u64
                && end <= bytes as u64
        })
    }
}

/// A RUN request: the op and count, then the ops.
pub fn run_request(ops: &[Op]) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec::Vec::with_capacity(8 + ops.len() * OP);
    out.extend_from_slice(&RUN.to_le_bytes());
    out.extend_from_slice(&(ops.len() as u32).to_le_bytes());
    for op in ops {
        out.extend_from_slice(&op.encode());
    }
    out
}

/// A request as the driver reads it.
#[derive(Debug, PartialEq, Eq)]
pub enum Request<'a> {
    Hello,
    /// The ops' bytes, a whole number of them, at most `MAX_OPS`.
    Run(&'a [u8]),
}
pub fn decode(bytes: &[u8]) -> Option<Request<'_>> {
    let op = u32::from_le_bytes(bytes.get(..4)?.try_into().unwrap());
    match op {
        HELLO if bytes.len() == 4 => Some(Request::Hello),
        RUN if bytes.len() >= 8 => {
            let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
            let ops = &bytes[8..];
            (count <= MAX_OPS && ops.len() == count * OP).then_some(Request::Run(ops))
        }
        _ => None,
    }
}

/// RUN's answer: zero and every op done, or a negative errno and how many were done before it (EINVAL: none, and
/// `done` is the first op refused). `ns` is how long the engine took, from the first op to idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    pub status: i32,
    pub done: u32,
    pub ns: u32,
}
impl Done {
    pub const REPLY: usize = 12;
    pub fn encode(&self) -> [u8; Self::REPLY] {
        let mut out = [0; Self::REPLY];
        out[..4].copy_from_slice(&self.status.to_le_bytes());
        out[4..8].copy_from_slice(&self.done.to_le_bytes());
        out[8..].copy_from_slice(&self.ns.to_le_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Done> {
        let bytes: &[u8; Self::REPLY] = bytes.try_into().ok()?;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        Some(Done { status: word(0) as i32, done: word(4), ns: word(8) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAP: Heap =
        Heap { bytes: 0x10000, width: 1280, height: 600, pixel_bytes: 4, offset_align: 1024, pitch_align: 64, staging: 0x8000 };

    #[test]
    fn ops_round_trip_and_odd_bytes_are_refused() {
        let area = Area { x: 1, y: 2, w: 3, h: 4 };
        let fill = Op::Fill { to: Target { offset: 1024, pitch: 64 }, area, color: 0x123456 };
        let copy = Op::Copy { from: Target::SCANOUT, at: (7, 8), to: Target { offset: 2048, pitch: 128 }, area };
        for op in [fill, copy] {
            assert_eq!(Op::decode(&op.encode()), Some(op));
        }
        let mut bad = fill.encode();
        bad[0] = 3;
        assert_eq!(Op::decode(&bad), None);
        let mut padded = fill.encode();
        padded[30] = 1;
        assert_eq!(Op::decode(&padded), None);
        let request = run_request(&[fill, copy]);
        assert_eq!(decode(&request), Some(Request::Run(&request[8..])));
        assert_eq!(decode(&request[..request.len() - 1]), None);
        assert_eq!(decode(&HELLO.to_le_bytes()), Some(Request::Hello));
    }

    #[test]
    fn the_heap_and_scanout_bound_every_op() {
        let area = |x, y, w, h| Area { x, y, w, h };
        let surface = Target { offset: 1024, pitch: 256 };
        let fill = |to, a| Op::Fill { to, area: a, color: 0 };
        assert!(HEAP.allows(&fill(Target::SCANOUT, area(1270, 590, 10, 10))));
        assert!(!HEAP.allows(&fill(Target::SCANOUT, area(1271, 590, 10, 10))));
        assert!(!HEAP.allows(&fill(Target { offset: SCANOUT, pitch: 64 }, area(0, 0, 1, 1))));
        assert!(!HEAP.allows(&fill(Target::SCANOUT, area(0, 0, 0, 1))));
        // 64 pixels of 4 bytes fill the 256-byte line exactly; the last line ends within the heap.
        assert!(HEAP.allows(&fill(surface, area(0, 0, 64, 1))));
        assert!(!HEAP.allows(&fill(surface, area(1, 0, 64, 1))));
        let rows = ((HEAP.bytes - 1024) / 256) as u16;
        assert!(HEAP.allows(&fill(surface, area(0, 0, 64, rows))));
        assert!(!HEAP.allows(&fill(surface, area(0, 1, 64, rows))));
        assert!(!HEAP.allows(&fill(Target { offset: 1000, pitch: 256 }, area(0, 0, 1, 1))));
        assert!(!HEAP.allows(&fill(Target { offset: 1024, pitch: 100 }, area(0, 0, 1, 1))));
        let copy = Op::Copy { from: surface, at: (0, rows - 1), to: Target::SCANOUT, area: area(0, 0, 64, 2) };
        assert!(!HEAP.allows(&copy));
        let copy = Op::Copy { from: surface, at: (0, rows - 2), to: Target::SCANOUT, area: area(0, 0, 64, 2) };
        assert!(HEAP.allows(&copy));
    }

    #[test]
    fn staging_memory_is_only_read_and_within_its_size() {
        let area = |x, y, w, h| Area { x, y, w, h };
        let staged = Target::staging(1024, 256);
        assert!(staged.is_staging() && !Target::SCANOUT.is_staging() && !Target { offset: 1024, pitch: 256 }.is_staging());
        let rows = ((HEAP.staging - 1024) / 256) as u16;
        let copy = |from, at, to| Op::Copy { from, at, to, area: area(0, 0, 64, rows) };
        assert!(HEAP.allows(&copy(staged, (0, 0), Target::SCANOUT)));
        assert!(HEAP.allows(&copy(staged, (0, 0), Target { offset: 1024, pitch: 256 })));
        assert!(!HEAP.allows(&copy(staged, (0, 1), Target::SCANOUT)));
        assert!(!HEAP.allows(&copy(Target::staging(1000, 256), (0, 0), Target::SCANOUT)));
        assert!(!HEAP.allows(&copy(Target { offset: 1024, pitch: 256 }, (0, 0), staged)));
        assert!(!HEAP.allows(&Op::Fill { to: staged, area: area(0, 0, 1, 1), color: 0 }));
        let none = Heap { staging: 0, ..HEAP };
        assert!(!none.allows(&copy(Target::staging(0, 256), (0, 0), Target::SCANOUT)));
    }

    #[test]
    fn replies_round_trip() {
        assert_eq!(Heap::decode(&HEAP.encode()), Ok(HEAP));
        assert_eq!(Heap::decode(&ENODEV.to_le_bytes()), Err(ENODEV));
        let done = Done { status: EINVAL, done: 3, ns: 1234 };
        assert_eq!(Done::decode(&done.encode()), Some(done));
    }
}
