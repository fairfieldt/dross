// SPDX-License-Identifier: GPL-2.0-or-later
//! The DCP's IOMFB endpoint (0x37) for 13.5 firmware: the remote procedure
//! calls macOS's IOMobileFramebuffer makes, over 1 MiB of shared memory. The
//! host calls methods ("A401"); while one runs, the DCP may call back ("D120"),
//! and a callback may itself call methods before it is answered. Swaps, panel
//! power, modes and brightness all go through here.
//!
//! Reference: Asahi Linux 6ba0637d drivers/gpu/drm/apple (iomfb.c, iomfb.h,
//! iomfb_template.[ch], iomfb_v13_3.c, iomfb_plane.h), copyright Alyssa
//! Rosenzweig and the Asahi Linux contributors. Layouts were checked against
//! those headers compiled for 13.3 (see the tests).
use crate::Error;
use crate::afk::Shared;

pub const ENDPOINT: u8 = 0x37;
pub const SHMEM: usize = 0x10_0000;
const HEADER: usize = 12;
const ALIGN: usize = 0x40;
/// Asahi's DCP_MAX_CALL_DEPTH.
const DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Context {
    Callback = 0,
    Command = 2,
    Async = 3,
    OobCallback = 4,
    OobCommand = 6,
    OobAsync = 7,
}
impl Context {
    fn from(id: u64) -> Option<Self> {
        Some(match id {
            0 => Self::Callback,
            2 => Self::Command,
            3 => Self::Async,
            4 => Self::OobCallback,
            6 => Self::OobCommand,
            7 => Self::OobAsync,
            _ => return None,
        })
    }
    /// Where the host writes packets in this context.
    fn transmit(self) -> Option<usize> {
        match self {
            Self::Callback | Self::Command => Some(0),
            Self::OobCallback | Self::OobCommand => Some(0x8000),
            _ => None,
        }
    }
    /// Where the DCP's packets in this context are.
    fn receive(self) -> usize {
        match self {
            Self::Async => 0x40000,
            Self::OobAsync => 0x48000,
            Self::Callback => 0x60000,
            Self::OobCallback => 0x68000,
            Self::Command => 0,
            Self::OobCommand => 0x8000,
        }
    }
    fn index(self) -> usize {
        self as usize
    }
}

/// Hand the DCP the shared memory at device address `dva`.
pub fn set_shmem(dva: u64) -> u64 {
    (dva << 16) | (4 << 4)
}
fn message(context: Context, length: u32, offset: u16) -> u64 {
    2 | (context as u64) << 8 | (offset as u64) << 16 | (length as u64) << 32
}
fn ack(context: Context) -> u64 {
    message(context, 0, 0) | 1 << 6
}

/// The methods this driver calls, with their 13.3 tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    LateInitSignal,
    SetupVideoLimits,
    PmuServiceMatched,
    BacklightServiceMatched,
    SetCreateDfb,
    SetTemperatureHint,
    StartSignal,
    SwapStart,
    SwapSubmit,
    SetDisplayDevice,
    IsMainDisplay,
    SetDigitalOutMode,
    GetDigitalOutState,
    SetMatrix,
    GetColorRemapMode,
    SetParameter,
    CreateDefaultFb,
    VideoPowerSavings,
    FirstClientOpen,
    LastClientClose,
    SetDisplayRefreshProperties,
    FlushSupportsPower,
    AbortSwaps,
    SetPowerState,
}
impl Method {
    pub fn tag(self) -> &'static [u8; 4] {
        match self {
            Self::LateInitSignal => b"A000",
            Self::SetupVideoLimits => b"A029",
            Self::PmuServiceMatched => b"A131",
            Self::BacklightServiceMatched => b"A132",
            Self::SetCreateDfb => b"A373",
            Self::SetTemperatureHint => b"A374",
            Self::StartSignal => b"A401",
            Self::SwapStart => b"A407",
            Self::SwapSubmit => b"A408",
            Self::SetDisplayDevice => b"A410",
            Self::IsMainDisplay => b"A411",
            Self::SetDigitalOutMode => b"A412",
            Self::GetDigitalOutState => b"A413",
            Self::SetMatrix => b"A422",
            Self::GetColorRemapMode => b"A426",
            Self::SetParameter => b"A441",
            Self::CreateDefaultFb => b"A445",
            Self::VideoPowerSavings => b"A449",
            Self::FirstClientOpen => b"A456",
            Self::LastClientClose => b"A457",
            Self::SetDisplayRefreshProperties => b"A463",
            Self::FlushSupportsPower => b"A466",
            Self::AbortSwaps => b"A467",
            Self::SetPowerState => b"A472",
        }
    }
}

/// "D123", stored reversed as the DCP's fourcc is, is callback 123.
fn callback_id(tag: [u8; 4]) -> Option<u16> {
    if tag[3] != b'D' {
        return None;
    }
    let digit = |b: u8| b.checked_sub(b'0').filter(|d| *d <= 9).map(u16::from);
    Some(digit(tag[0])? + digit(tag[1])? * 10 + digit(tag[2])? * 100)
}

#[derive(Debug, Clone, Copy, Default)]
struct Frame {
    end: usize,
    output: usize,
    out_len: usize,
    method: Option<Method>,
}
#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    depth: usize,
    frames: [Frame; DEPTH],
}

/// What the DCP sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The endpoint has its shared memory; calls may start.
    Initialized,
    /// A method returned. Its output is `output` bytes at `at` in shared memory.
    Returned {
        method: Method,
        at: usize,
        output: usize,
    },
    /// The DCP calls back. Read `input` bytes at `at`; answer with `output` bytes.
    Callback {
        context: Context,
        id: u16,
        at: usize,
        input: usize,
        output: usize,
    },
}

/// The host's half of the call stacks, as Asahi's dcp_push/dcp_ack keep them.
#[derive(Debug, Default)]
pub struct Rpc {
    channels: [Channel; 8],
}
impl Rpc {
    /// Commands go out in the command context unless a command is running,
    /// in which case they are part of the DCP's callback and use its context.
    fn call_context(&self) -> Context {
        if self.channels[Context::Command.index()].depth != 0 {
            Context::Callback
        } else {
            Context::Command
        }
    }
    /// True while a command of ours has not returned.
    pub fn busy(&self) -> bool {
        self.channels[Context::Command.index()].depth != 0
    }
    /// Write a call to `method` and return the mailbox word that starts it.
    pub fn call(
        &mut self,
        shm: &mut (impl Shared + ?Sized),
        method: Method,
        input: &[u8],
        out_len: usize,
    ) -> Result<u64, Error> {
        let context = self.call_context();
        let base = context.transmit().unwrap();
        let ch = &mut self.channels[context.index()];
        if ch.depth >= DEPTH {
            return Err(Error::Bounds);
        }
        let offset = if ch.depth > 0 {
            ch.frames[ch.depth - 1].end
        } else {
            0
        };
        let length = HEADER + input.len() + out_len;
        let end = offset + length.next_multiple_of(ALIGN);
        if end > 0x8000 || offset > u16::MAX as usize {
            return Err(Error::Bounds);
        }
        let tag = method.tag();
        let mut header = [0u8; HEADER];
        header[..4].copy_from_slice(&[tag[3], tag[2], tag[1], tag[0]]);
        header[4..8].copy_from_slice(&(input.len() as u32).to_le_bytes());
        header[8..].copy_from_slice(&(out_len as u32).to_le_bytes());
        shm.write(base + offset, &header);
        shm.write(base + offset + HEADER, input);
        shm.fence();
        ch.frames[ch.depth] = Frame {
            end,
            output: base + offset + HEADER + input.len(),
            out_len,
            method: Some(method),
        };
        ch.depth += 1;
        Ok(message(context, length as u32, offset as u16))
    }
    /// Take one mailbox word from the endpoint.
    pub fn receive(&mut self, shm: &mut (impl Shared + ?Sized), word: u64) -> Result<Event, Error> {
        match word & 15 {
            1 => return Ok(Event::Initialized),
            2 => {}
            _ => return Err(Error::Format),
        }
        let context = Context::from(word >> 8 & 15).ok_or(Error::Format)?;
        let offset = (word >> 16 & 0xffff) as usize;
        let length = (word >> 32) as usize;
        let ch = &mut self.channels[context.index()];
        if word & 1 << 6 != 0 {
            if ch.depth == 0 {
                return Err(Error::Format);
            }
            ch.depth -= 1;
            let frame = ch.frames[ch.depth];
            return Ok(Event::Returned {
                method: frame.method.ok_or(Error::Format)?,
                at: frame.output,
                output: frame.out_len,
            });
        }
        let at = context.receive() + offset;
        if length < HEADER || at + length > shm.len() || ch.depth >= DEPTH {
            return Err(Error::Bounds);
        }
        let mut header = [0u8; HEADER];
        shm.read(at, &mut header);
        let id = callback_id(header[..4].try_into().unwrap()).ok_or(Error::Unsupported)?;
        let input = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let output = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
        if HEADER + input + output > length {
            return Err(Error::Bounds);
        }
        // Answers start from zero, as Asahi clears them, for consistent results.
        let out_at = at + HEADER + input;
        for i in 0..output {
            shm.write(out_at + i, &[0]);
        }
        ch.frames[ch.depth] = Frame {
            end: offset + length.next_multiple_of(ALIGN),
            output: out_at,
            out_len: output,
            method: None,
        };
        ch.depth += 1;
        Ok(Event::Callback {
            context,
            id,
            at: at + HEADER,
            input,
            output,
        })
    }
    /// Answer the innermost callback in `context` with `output` (truncated or
    /// zero-padded to what it asked for) and return the acknowledgement word.
    pub fn answer(
        &mut self,
        shm: &mut (impl Shared + ?Sized),
        context: Context,
        output: &[u8],
    ) -> Result<u64, Error> {
        let ch = &mut self.channels[context.index()];
        if ch.depth == 0 || ch.frames[ch.depth - 1].method.is_some() {
            return Err(Error::Format);
        }
        ch.depth -= 1;
        let frame = ch.frames[ch.depth];
        let n = output.len().min(frame.out_len);
        shm.write(frame.output, &output[..n]);
        shm.fence();
        Ok(ack(context))
    }
}

fn put(out: &mut [u8], at: usize, bytes: &[u8]) {
    out[at..at + bytes.len()].copy_from_slice(bytes);
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4)
        .map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8)
        .map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// Inputs and answers for the callbacks the 13.3 firmware makes (Asahi's
/// cb_handlers table). Everything a callback needs from the host is a field of
/// `Answers`; nothing here touches hardware.
pub mod callback {
    use super::*;

    /// How to answer one callback.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        /// Answer immediately with this many bytes of these values.
        Bool(bool),
        Zero,
        Nothing,
        /// D120: answered after the boot calls finish.
        Boot,
        /// D100, D206, D207: answered after a nested call.
        PmuMatched,
        PmuMatched2,
        BacklightMatched,
        /// A callback that needs the host (maps, buffers, properties, clocks).
        Host(u16),
        /// Not in the table: Asahi warns and never acknowledges.
        Unknown,
    }
    pub fn kind(id: u16) -> Kind {
        match id {
            0 | 1 | 108..=111 | 113 | 413 | 415 | 552 | 561 | 563 | 565 | 567 | 582 => {
                Kind::Bool(true)
            }
            115 | 121 | 122 | 596 | 597 => Kind::Bool(false),
            101 | 574 => Kind::Zero,
            2 | 102 | 103 | 104 | 107 | 208 | 404 | 577 | 584 | 588 | 594 | 598 => Kind::Nothing,
            120 => Kind::Boot,
            100 => Kind::PmuMatched,
            206 => Kind::PmuMatched2,
            207 => Kind::BacklightMatched,
            3
            | 6
            | 112
            | 114
            | 124
            | 126..=129
            | 201
            | 202
            | 209
            | 300
            | 401
            | 406
            | 408
            | 411
            | 414
            | 451
            | 452
            | 454
            | 576
            | 589
            | 591
            | 592
            | 593 => Kind::Host(id),
            _ => Kind::Unknown,
        }
    }

    /// map_reg (D411): which display register.
    pub fn map_reg_index(input: &[u8]) -> u32 {
        u32_at(input, 4)
    }
    /// The 13.x answer: the register, its length and a device address for it.
    pub fn map_reg_answer(addr: u64, length: u64, dva: u64, ok: bool) -> [u8; 28] {
        let mut out = [0u8; 28];
        put(&mut out, 0, &dva.to_le_bytes());
        put(&mut out, 8, &addr.to_le_bytes());
        put(&mut out, 16, &length.to_le_bytes());
        put(&mut out, 24, &(!ok as u32).to_le_bytes());
        out
    }
    /// map_piodma (D201): which allocated buffer.
    pub fn piodma_buffer(input: &[u8]) -> u64 {
        u64_at(input, 0)
    }
    /// map_piodma's answer: (vaddr, dva, status).
    pub fn map_buf_answer(dva: u64, status: u32) -> [u8; 20] {
        let mut out = [0u8; 20];
        put(&mut out, 8, &dva.to_le_bytes());
        put(&mut out, 16, &status.to_le_bytes());
        out
    }
    /// allocate_buffer (D451): the size asked for.
    pub fn allocate_size(input: &[u8]) -> u64 {
        u64_at(input, 4)
    }
    pub fn allocate_answer(paddr: u64, dva: u64, dva_size: u64, id: u32) -> [u8; 28] {
        let mut out = [0u8; 28];
        put(&mut out, 0, &paddr.to_le_bytes());
        put(&mut out, 8, &dva.to_le_bytes());
        put(&mut out, 16, &dva_size.to_le_bytes());
        put(&mut out, 24, &id.to_le_bytes());
        out
    }
    /// map_physical (D452): (physical address, size).
    pub fn map_physical_request(input: &[u8]) -> (u64, u64) {
        (u64_at(input, 0), u64_at(input, 8))
    }
    pub fn map_physical_answer(dva: u64, dva_size: u64, id: u32) -> [u8; 20] {
        let mut out = [0u8; 20];
        put(&mut out, 0, &dva.to_le_bytes());
        put(&mut out, 8, &dva_size.to_le_bytes());
        put(&mut out, 16, &id.to_le_bytes());
        out
    }
    /// rt_bandwidth (D3): the bandwidth scratch register, and no doorbell on T8112.
    pub fn rt_bandwidth_answer(scratch: u64) -> [u8; 60] {
        let mut out = [0u8; 60];
        put(&mut out, 8, &scratch.to_le_bytes());
        out
    }
    /// allocate_bandwidth (D129): echo the request and accept it.
    pub fn allocate_bandwidth_answer(input: &[u8]) -> [u8; 20] {
        let mut out = [0u8; 20];
        put(&mut out, 0, &u64_at(input, 0).to_le_bytes());
        put(&mut out, 8, &u64_at(input, 8).to_le_bytes());
        put(&mut out, 16, &1u32.to_le_bytes());
        out
    }
    /// read_edt_data (D124): echo the first value.
    pub fn read_edt_answer(input: &[u8]) -> [u8; 33] {
        let mut out = [0u8; 33];
        put(&mut out, 0, &u32_at(input, 0x44).to_le_bytes());
        out
    }
    /// get_tiling_state (D114): value 0, success.
    pub fn tiling_state_answer() -> [u8; 8] {
        let mut out = [0u8; 8];
        put(&mut out, 4, &1u32.to_le_bytes());
        out
    }
    /// sr_set_property_int (D414): ("Brightness_Scale" on "IOMF", value) when
    /// that is what it sets.
    pub fn brightness_scale(input: &[u8]) -> Option<u64> {
        let key = input.get(4..0x44)?;
        let key = &key[..key.iter().position(|&b| b == 0).unwrap_or(key.len())];
        (input.get(..4)? == b"FMOI" && key == b"Brightness_Scale" && input.get(76) == Some(&0))
            .then(|| u64_at(input, 68))
    }
    /// pr_publish (D300): (property, value). Property 15 is the panel's nits
    /// times Brightness_Scale on 13.x.
    pub fn property(input: &[u8]) -> (u32, u32) {
        (u32_at(input, 0), u32_at(input, 4))
    }
    pub const NITS: u32 = 15;
    /// swap_complete (D589): the swap ID.
    pub fn swap_complete_id(input: &[u8]) -> u32 {
        u32_at(input, 0)
    }
    /// hotplug (D576): connected.
    pub fn hotplug(input: &[u8]) -> bool {
        u64_at(input, 0) != 0
    }
    /// prop_start (D126): total length of the dictionary to follow.
    pub fn prop_length(input: &[u8]) -> u32 {
        u32_at(input, 0)
    }
    /// prop_chunk (D127): (offset, data).
    pub fn prop_chunk(input: &[u8]) -> Option<(usize, &[u8])> {
        let offset = u32_at(input, 0x1000) as usize;
        let length = u32_at(input, 0x1004) as usize;
        Some((offset, input.get(..length.min(0x1000))?))
    }
    /// prop_end (D128): the dictionary's name.
    pub fn prop_key(input: &[u8]) -> &[u8] {
        let key = &input[..input.len().min(0x40)];
        &key[..key.iter().position(|&b| b == 0).unwrap_or(key.len())]
    }
}

/// Requests, as 13.3 lays them out.
pub mod request {
    use super::*;

    /// set_power_state (A472): 1 on, 0 off.
    pub fn set_power_state(on: bool) -> [u8; 12] {
        let mut out = [0u8; 12];
        put(&mut out, 0, &(on as u64).to_le_bytes());
        out
    }
    pub const SET_POWER_STATE_OUT: usize = 8;
    pub fn u32(value: u32) -> [u8; 4] {
        value.to_le_bytes()
    }
    /// get_color_remap_mode (A426) with mode 6, as Asahi asks.
    pub fn color_remap_mode() -> [u8; 8] {
        let mut out = [0u8; 8];
        put(&mut out, 0, &6u32.to_le_bytes());
        out
    }
    pub const COLOR_REMAP_MODE_OUT: usize = 8;
    /// set_digital_out_mode (A412).
    pub fn digital_out_mode(color: u32, timing: u32) -> [u8; 8] {
        let mut out = [0u8; 8];
        put(&mut out, 0, &color.to_le_bytes());
        put(&mut out, 4, &timing.to_le_bytes());
        out
    }
    /// get_digital_out_state (A413): an in/out word with its null flag, laid out as
    /// get_color_remap_mode's (m1n1 proxyclient fw/dcp/ipc.py names its prototype).
    pub const DIGITAL_OUT_STATE: [u8; 8] = [0; 8];
    pub const DIGITAL_OUT_STATE_OUT: usize = 8;
    /// (state, status).
    pub fn digital_out_state(output: &[u8]) -> (u32, u32) {
        (u32_at(output, 0), u32_at(output, 4))
    }
    /// swap_start (A407): all zero. Returns the swap ID at 0 and status at 20.
    pub const SWAP_START: [u8; 24] = [0; 24];
    pub const SWAP_START_OUT: usize = 24;
    pub fn swap_id(output: &[u8]) -> (u32, u32) {
        (u32_at(output, 0), u32_at(output, 20))
    }
    pub const SWAP_SUBMIT_OUT: usize = 12;
    /// swap_submit's status.
    pub fn swap_status(output: &[u8]) -> u32 {
        u32_at(output, 5)
    }
}

/// Linear pixel formats: 8-bit BGRA bytes (DRM XRGB8888) or the firmware
/// framebuffer's packed 10-bit RGB (DRM XRGB2101010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bgra,
    W30r,
}
/// A linear surface at a device address both DARTs translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    pub format: Format,
    pub iova: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// Where it goes on the panel.
    pub x: u32,
    pub y: u32,
}

pub const SWAP: usize = 1128;
const SURFACE: usize = 556;
pub const SWAP_SUBMIT: usize = 6276;
/// The background colour bit in swap_enabled.
const BACKGROUND: u32 = 1 << 31;
/// The DCP's fourccs for XRGB8888 and XRGB2101010.
const FORMAT_BGRA: u32 = u32::from_le_bytes(*b"ARGB");
const FORMAT_W30R: u32 = u32::from_le_bytes(*b"r03w");
const XFER_SDR: u8 = 13;
const COLORSPACE_NATIVE: u8 = 12;

/// One swap of surface 0 (the primary plane), optionally clearing every other
/// surface to black first and optionally changing the backlight. `swap_id` is
/// what swap_start returned.
pub fn swap_submit(
    swap_id: u32,
    surface: Option<&Surface>,
    clear: bool,
    backlight: Option<u32>,
    out: &mut [u8; SWAP_SUBMIT],
) {
    out.fill(0);
    let mut enabled = 0;
    if clear {
        enabled |= BACKGROUND | 7;
        put(out, 268, &0xff00_0000u32.to_le_bytes());
    }
    put(out, 80, &swap_id.to_le_bytes());
    // Null every surface but the one shown; the 13.2+ second set and pointers too.
    for l in 0..4 {
        out[6263 + l] = 1;
    }
    for l in 0..5 {
        out[6267 + l] = 1;
    }
    out[6273] = 1;
    out[6274] = 1;
    if let Some(s) = surface {
        enabled |= 1;
        out[6263] = 0;
        put(out, 84, &1u32.to_le_bytes());
        for (at, r) in [
            (100, [0, 0, s.width, s.height]),
            (196, [s.x, s.y, s.width, s.height]),
        ] {
            for (i, v) in r.into_iter().enumerate() {
                put(out, at + i * 4, &v.to_le_bytes());
            }
        }
        let size = s.stride * s.height;
        let b = SWAP;
        // XRGB8888 is blended as premultiplied, so it is opaque over black (Asahi plane.c).
        let (format, premultiplied) = match s.format {
            Format::Bgra => (FORMAT_BGRA, 1),
            Format::W30r => (FORMAT_W30R, 0),
        };
        out[b + 2] = premultiplied;
        put(out, b + 3, &1u32.to_le_bytes());
        put(out, b + 7, &1u32.to_le_bytes());
        put(out, b + 11, &format.to_le_bytes());
        out[b + 19] = XFER_SDR;
        out[b + 20] = COLORSPACE_NATIVE;
        put(out, b + 21, &s.stride.to_le_bytes());
        put(out, b + 25, &1u16.to_le_bytes());
        out[b + 27] = 1;
        out[b + 28] = 1;
        put(out, b + 33, &s.width.to_le_bytes());
        put(out, b + 37, &s.height.to_le_bytes());
        put(out, b + 41, &size.to_le_bytes());
        put(out, b + 53, &1u32.to_le_bytes());
        put(out, b + 81, &1u64.to_le_bytes());
        let p = b + 89;
        put(out, p, &s.width.to_le_bytes());
        put(out, p + 4, &s.height.to_le_bytes());
        put(out, p + 16, &s.stride.to_le_bytes());
        put(out, p + 20, &size.to_le_bytes());
        put(out, p + 24, &1u16.to_le_bytes());
        out[p + 26] = 1;
        out[p + 27] = 1;
        put(out, b + 329, &1u64.to_le_bytes());
        put(out, b + 493, &1u64.to_le_bytes());
        put(out, SWAP + 4 * SURFACE, &s.iova.to_le_bytes());
    }
    put(out, 260, &enabled.to_le_bytes());
    put(out, 264, &enabled.to_le_bytes());
    if let Some(dac) = backlight {
        put(out, 743, &1u64.to_le_bytes());
        put(out, 751, &dac.to_le_bytes());
        out[755] = if dac == 0 { 0 } else { 0x40 };
    }
}

/// Asahi's brightness curve (dcp_backlight.c): a level from 0 to 510 to the
/// panel's DAC value for a 13.x swap.
pub mod backlight {
    const PART1: [u32; 127] = [
        0x0000000, 0x0810038, 0x0f000bd, 0x143011c, 0x1850165, 0x1bc01a1, 0x1eb01d4, 0x2140200,
        0x2380227, 0x2590249, 0x2770269, 0x2930285, 0x2ac02a0, 0x2c402b8, 0x2d902cf, 0x2ee02e4,
        0x30102f8, 0x314030b, 0x325031c, 0x335032d, 0x345033d, 0x354034d, 0x362035b, 0x3700369,
        0x37d0377, 0x38a0384, 0x3960390, 0x3a2039c, 0x3ad03a7, 0x3b803b3, 0x3c303bd, 0x3cd03c8,
        0x3d703d2, 0x3e103dc, 0x3ea03e5, 0x3f303ef, 0x3fc03f8, 0x4050400, 0x40d0409, 0x4150411,
        0x41d0419, 0x4250421, 0x42d0429, 0x4340431, 0x43c0438, 0x443043f, 0x44a0446, 0x451044d,
        0x4570454, 0x45e045b, 0x4640461, 0x46b0468, 0x471046e, 0x4770474, 0x47d047a, 0x4830480,
        0x4890486, 0x48e048b, 0x4940491, 0x4990497, 0x49f049c, 0x4a404a1, 0x4a904a7, 0x4ae04ac,
        0x4b304b1, 0x4b804b6, 0x4bd04bb, 0x4c204c0, 0x4c704c5, 0x4cc04c9, 0x4d004ce, 0x4d504d3,
        0x4d904d7, 0x4de04dc, 0x4e204e0, 0x4e704e4, 0x4eb04e9, 0x4ef04ed, 0x4f304f1, 0x4f704f5,
        0x4fb04f9, 0x4ff04fd, 0x5030501, 0x5070505, 0x50b0509, 0x50f050d, 0x5130511, 0x5160515,
        0x51a0518, 0x51e051c, 0x5210520, 0x5250523, 0x5290527, 0x52c052a, 0x52f052e, 0x5330531,
        0x5360535, 0x53a0538, 0x53d053b, 0x540053f, 0x5440542, 0x5470545, 0x54a0548, 0x54d054c,
        0x550054f, 0x5530552, 0x5560555, 0x5590558, 0x55c055b, 0x55f055e, 0x5620561, 0x5650564,
        0x5680567, 0x56b056a, 0x56e056d, 0x571056f, 0x5740572, 0x5760575, 0x5790578, 0x57c057b,
        0x57f057d, 0x5810580, 0x5840583, 0x5870585, 0x5890588, 0x58c058b, 0x58f058d,
    ];
    const PART12: [u32; 2] = [0x58f058d, 0x59d058f];
    const PART2: [u32; 64] = [
        0x59d058f, 0x5b805ab, 0x5d105c5, 0x5e805dd, 0x5fe05f3, 0x6120608, 0x625061c, 0x637062e,
        0x6480640, 0x6580650, 0x6680660, 0x677066f, 0x685067e, 0x693068c, 0x6a00699, 0x6ac06a6,
        0x6b806b2, 0x6c406be, 0x6cf06ca, 0x6da06d5, 0x6e506df, 0x6ef06ea, 0x6f906f4, 0x70206fe,
        0x70c0707, 0x7150710, 0x71e0719, 0x7260722, 0x72f072a, 0x7370733, 0x73f073b, 0x7470743,
        0x74e074a, 0x7560752, 0x75d0759, 0x7640760, 0x76b0768, 0x772076e, 0x7780775, 0x77f077c,
        0x7850782, 0x78c0789, 0x792078f, 0x7980795, 0x79e079b, 0x7a407a1, 0x7aa07a7, 0x7af07ac,
        0x7b507b2, 0x7ba07b8, 0x7c007bd, 0x7c507c2, 0x7ca07c8, 0x7cf07cd, 0x7d407d2, 0x7d907d7,
        0x7de07dc, 0x7e307e1, 0x7e807e5, 0x7ec07ea, 0x7f107ef, 0x7f607f3, 0x7fa07f8, 0x7fe07fc,
    ];
    pub const MAX: u32 = 510;
    const SCALE: u64 = 1 << 10;
    fn interpolate(val: u32, min: u32, max: u32, table: impl Fn(usize) -> u32, len: usize) -> u32 {
        let interpolated = (len as u64 - 1) * ((val - min) as u64 * SCALE) / (max - min) as u64;
        let index = (interpolated / SCALE) as usize;
        if index + 1 >= len {
            return table(len / 2);
        }
        let frac = interpolated & (SCALE - 1);
        let (low, high) = (table(index) as u64, table(index + 1) as u64);
        ((frac * high + (SCALE - frac) * low) / SCALE) as u32
    }
    pub fn dac(level: u32) -> u32 {
        let dac = match level {
            0..=2 => return 16 * PART1[0],
            99 => return 16 * PART1[PART1.len() - 1],
            103 => return 16 * PART2[0],
            510.. => return PART2[PART2.len() - 1],
            3..=98 => interpolate(level, 2, 99, |i| PART1[i], PART1.len()),
            104..=509 => interpolate(level, 103, 510, |i| PART2[i], PART2.len()),
            _ => interpolate(level, 99, 103, |i| PART12[i], PART12.len()),
        };
        16 * dac
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn mailbox_words_match_the_source() {
        assert_eq!(set_shmem(0x8_1000_0000), (0x8_1000_0000 << 16) | 0x40);
        assert_eq!(
            message(Context::Command, 0x40, 0x80),
            2 | 2 << 8 | 0x80 << 16 | 0x40 << 32
        );
        assert_eq!(ack(Context::Callback), 2 | 1 << 6);
        assert_eq!(callback_id(*b"021D"), Some(120));
        assert_eq!(callback_id(*b"985D"), Some(589));
        assert_eq!(callback_id(*b"104A"), None);
    }

    /// A command, a callback it causes, a nested command from inside that
    /// callback, then the answers, as the boot sequence runs.
    #[test]
    fn nested_calls_follow_asahis_stacks() {
        let mut shm = vec![0u8; SHMEM];
        let mut rpc = Rpc::default();
        let word = rpc.call(&mut shm[..], Method::StartSignal, &[], 4).unwrap();
        assert_eq!(word, message(Context::Command, 16, 0));
        assert_eq!(&shm[..12], b"104A\0\0\0\0\x04\0\0\0");
        assert!(rpc.busy());
        // The DCP calls back D120 in the callback area.
        let at = 0x60000;
        shm[at..at + 12].copy_from_slice(b"021D\0\0\0\0\x01\0\0\0");
        shm[at + 12] = 0xaa;
        let event = rpc
            .receive(&mut shm[..], message(Context::Callback, 13, 0))
            .unwrap();
        assert_eq!(
            event,
            Event::Callback {
                context: Context::Callback,
                id: 120,
                at: at + 12,
                input: 0,
                output: 1
            }
        );
        assert_eq!(shm[at + 12], 0, "answers start zeroed");
        // Inside it, a command goes out in the callback context after the callback's packet.
        let word = rpc
            .call(&mut shm[..], Method::SetCreateDfb, &[], 0)
            .unwrap();
        assert_eq!(word, message(Context::Callback, 12, 0x40));
        assert_eq!(&shm[0x40..0x44], b"373A");
        // It returns; then the callback is answered.
        let event = rpc.receive(&mut shm[..], ack(Context::Callback)).unwrap();
        assert_eq!(
            event,
            Event::Returned {
                method: Method::SetCreateDfb,
                at: 0x40 + 12,
                output: 0
            }
        );
        assert_eq!(
            rpc.answer(&mut shm[..], Context::Callback, &[1]).unwrap(),
            ack(Context::Callback)
        );
        assert_eq!(shm[at + 12], 1);
        // Finally the first command returns.
        let event = rpc.receive(&mut shm[..], ack(Context::Command)).unwrap();
        assert_eq!(
            event,
            Event::Returned {
                method: Method::StartSignal,
                at: 12,
                output: 4
            }
        );
        assert!(!rpc.busy());
    }

    #[test]
    fn malformed_traffic_is_refused() {
        let mut shm = vec![0u8; SHMEM];
        let mut rpc = Rpc::default();
        assert_eq!(
            rpc.receive(&mut shm[..], ack(Context::Command)),
            Err(Error::Format)
        );
        assert_eq!(rpc.receive(&mut shm[..], 2 | 5 << 8), Err(Error::Format));
        assert_eq!(
            rpc.answer(&mut shm[..], Context::Callback, &[]),
            Err(Error::Format)
        );
        shm[0x60000..0x6000c].copy_from_slice(b"021D\xff\0\0\0\0\0\0\0");
        assert_eq!(
            rpc.receive(&mut shm[..], message(Context::Callback, 12, 0)),
            Err(Error::Bounds)
        );
        assert_eq!(
            rpc.receive(&mut shm[..], message(Context::Callback, 4, 0)),
            Err(Error::Bounds)
        );
    }

    /// Offsets from Asahi's 13.3 headers compiled on the host.
    #[test]
    fn swap_layout_matches_the_13_3_headers() {
        let surface = Surface {
            format: Format::Bgra,
            iova: 0x8_1234_0000,
            width: 2560,
            height: 1600,
            stride: 10240,
            x: 0,
            y: 64,
        };
        let mut out = [0u8; SWAP_SUBMIT];
        swap_submit(7, Some(&surface), true, Some(backlight::dac(255)), &mut out);
        let word = |at| u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        assert_eq!(word(80), 7);
        assert_eq!(word(260), BACKGROUND | 7);
        assert_eq!(word(264), BACKGROUND | 7);
        assert_eq!(word(268), 0xff00_0000);
        assert_eq!(
            (word(196), word(200), word(204), word(208)),
            (0, 64, 2560, 1600)
        );
        assert_eq!(u64::from_le_bytes(out[743..751].try_into().unwrap()), 1);
        assert_eq!(word(751), backlight::dac(255));
        assert_eq!(out[755], 0x40);
        assert_eq!(word(SWAP + 11), u32::from_le_bytes(*b"ARGB"));
        assert_eq!(word(SWAP + 21), 10240);
        assert_eq!((word(SWAP + 33), word(SWAP + 37)), (2560, 1600));
        assert_eq!(word(SWAP + 89 + 16), 10240);
        assert_eq!(
            u64::from_le_bytes(out[3352..3360].try_into().unwrap()),
            surface.iova
        );
        assert_eq!(&out[6263..6267], &[0, 1, 1, 1]);
        assert_eq!(&out[6267..6272], &[1; 5]);
        assert_eq!((out[6273], out[6274]), (1, 1));
        assert_eq!(SWAP + 4 * SURFACE, 3352);
        let boot = Surface {
            format: Format::W30r,
            ..surface
        };
        swap_submit(8, Some(&boot), false, None, &mut out);
        assert_eq!(&out[SWAP + 11..SWAP + 15], b"r03w");
        assert_eq!(out[SWAP + 2], 0);
        assert_eq!(
            &out[260..264],
            &1u32.to_le_bytes(),
            "no background clear, surface 0 only"
        );
        assert_eq!(&out[743..756], &[0; 13], "backlight untouched");
    }

    #[test]
    fn brightness_curve_matches_the_source() {
        assert_eq!(backlight::dac(0), 0);
        assert_eq!(backlight::dac(99), 16 * 0x58f058d);
        assert_eq!(backlight::dac(103), 16 * 0x59d058f);
        assert_eq!(backlight::dac(510), 0x7fe07fc);
        // Increasing between the fixed points.
        let mut last = 0;
        for level in 3..510 {
            let v = backlight::dac(level);
            assert!(v >= last, "level {level}");
            last = v;
        }
    }

    #[test]
    fn callback_answers_match_the_13_3_headers() {
        assert_eq!(callback::kind(120), callback::Kind::Boot);
        assert_eq!(callback::kind(589), callback::Kind::Host(589));
        assert_eq!(callback::kind(999), callback::Kind::Unknown);
        let r = callback::map_reg_answer(0x2_3000_0000, 0x61c000, 0x8_0000_4000, true);
        assert_eq!(
            u64::from_le_bytes(r[8..16].try_into().unwrap()),
            0x2_3000_0000
        );
        assert_eq!(u32::from_le_bytes(r[24..].try_into().unwrap()), 0);
        let mut input = [0u8; 80];
        input[..4].copy_from_slice(b"FMOI");
        input[4..20].copy_from_slice(b"Brightness_Scale");
        input[68..76].copy_from_slice(&65536u64.to_le_bytes());
        assert_eq!(callback::brightness_scale(&input), Some(65536));
        input[76] = 1;
        assert_eq!(callback::brightness_scale(&input), None);
    }
}
