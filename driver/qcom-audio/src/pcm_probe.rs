// SPDX-License-Identifier: GPL-2.0-only
//! Fixed ULL PCM wire planner. This module neither grants ownership nor runs IO.
//! Numeric epochs, IOVAs and register observations are model inputs, not native
//! receipts. A future adapter must retain actual process/power/guard, reserved
//! ASM session1/stream1, exclusive AFE/ADM services, SID1821 mapping and MAX
//! owners. No registration, physical fallback, calibration, retry or reclaim.
//! Source pins/original-C comparisons: results/oneplus-6/port-20261111/audio/.
pub const PCM_BYTES: usize = 19_200;
pub const MAPPING_BYTES: u32 = 20_480;
pub const AUDIO_SID: u16 = 0x1821;
pub const TOTAL_US: u64 = 2_000_000;
const COMMAND_US: u64 = 100_000;
const DATA_US: u64 = 250_000;
const PORT: u16 = 0x0101; // exclusive fresh ASM session1/stream1, never a caller selector
const QUAT: u16 = 0x1006;
const AFE: u8 = 4;
const ASM: u8 = 7;
const ADM: u8 = 8;
const BASIC: u32 = 0x110e8;
const ACCEPTED: u32 = 0x100be;
const WRITE_DONE: u32 = 0x10d99;
const RENDERED_EOS: u32 = 0x10c1c;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Sequence,
    Malformed,
    Deadline,
    Epoch,
    Dsp(u32),
    Poisoned,
}
pub type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    PrepareMuted,
    ClockOn,
    I2sConfig,
    AfeStart,
    Map,
    StreamOpen,
    MediaFormat,
    CoppOpen,
    MatrixMap,
    Run,
    Unmute,
    Write,
    Eos,
    Mute,
    StreamClose,
    CoppClose,
    AfeStop,
    ClockOff,
    Unmap,
    Complete,
    Uncertain,
}
impl Stage {
    fn after(self) -> Self {
        use Stage::*;
        match self {
            PrepareMuted => ClockOn,
            ClockOn => I2sConfig,
            I2sConfig => AfeStart,
            AfeStart => Map,
            Map => StreamOpen,
            StreamOpen => MediaFormat,
            MediaFormat => CoppOpen,
            CoppOpen => MatrixMap,
            MatrixMap => Run,
            Run => Unmute,
            Unmute => Write,
            Write => Eos,
            Eos => Mute,
            Mute => StreamClose,
            StreamClose => CoppClose,
            CoppClose => AfeStop,
            AfeStop => ClockOff,
            ClockOff => Unmap,
            Unmap => Complete,
            _ => Uncertain,
        }
    }
}
/// Only audio SMMU IOVA geometry. It cannot admit a physical address or prove
/// any mapping; the adapter must obtain it from the actual SID1821 domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioIova(u32);
impl AudioIova {
    pub fn new(iova: u32, mapped_bytes: u32, sid: u16) -> Result<Self> {
        if sid != AUDIO_SID
            || iova == 0
            || iova & 4095 != 0
            || mapped_bytes != MAPPING_BYTES
            || u64::from(iova) + u64::from(mapped_bytes) > 1u64 << 32
        {
            return Err(Error::Invalid);
        }
        Ok(Self(iova))
    }
    pub fn lower(self) -> u32 {
        self.0
    }
    /// Exact R11 AVS encoding: (SID & DT sid-mask0xf) in upper32, not raw PA.
    pub fn upper(self) -> u32 {
        u32::from(AUDIO_SID & 15)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AmpAction {
    PrepareMuted48k16,
    EnableOnce,
    DisableBoth,
}
/// Readbacks from the qualified fixed amp owner. Pure observations do not
/// themselves prove bus, supply, pad, reset, clock or process ownership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AmpReadback {
    pub global: u8,
    pub amplifier: u8,
    pub speaker_gain: u8,
    pub digital_gain: u8,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Packet {
    bytes: [u8; 80],
    len: usize,
}
impl Packet {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Work {
    Apr(Packet),
    Amp(AmpAction),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    pub ticket: u32,
    pub deadline_us: u64,
    pub stage: Stage,
    pub work: Work,
}
#[derive(Clone, Copy)]
struct Pending {
    ticket: u32,
    deadline: u64,
    published: bool,
    service: u8,
    source_port: u16,
    destination_port: u16,
    opcode: u32,
}
pub struct Plan {
    epoch: u64,
    region: AudioIova,
    stage: Stage,
    whole: u64,
    last: u64,
    next_token: u32,
    pending: Option<Pending>,
    map: Option<u32>,
    copp: Option<u16>,
    polls: u32,
}
fn put16(b: &mut [u8], at: usize, n: u16) {
    b[at..at + 2].copy_from_slice(&n.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
impl Plan {
    /// Actual native owner must reserve this entire token window and session
    /// once per epoch. Calling this pure constructor does not reserve hardware.
    pub fn new(epoch: u64, region: AudioIova, first_token: u32, now_us: u64, outer_deadline_us: u64) -> Result<Self> {
        let whole = now_us.checked_add(TOTAL_US).ok_or(Error::Invalid)?.min(outer_deadline_us);
        if epoch == 0 || first_token == 0 || first_token.checked_add(32).is_none() || whole <= now_us {
            return Err(Error::Invalid);
        }
        Ok(Self {
            epoch,
            region,
            stage: Stage::PrepareMuted,
            whole,
            last: now_us,
            next_token: first_token,
            pending: None,
            map: None,
            copp: None,
            polls: 0,
        })
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn complete(&self) -> bool {
        self.stage == Stage::Complete && self.map.is_none()
    }
    pub fn map_handle(&self) -> Option<u32> {
        self.map
    }
    pub fn copp_id(&self) -> Option<u16> {
        self.copp
    }
    fn fail<T>(&mut self, e: Error) -> Result<T> {
        self.stage = Stage::Uncertain;
        Err(e)
    }
    fn check(&mut self, now: u64, epoch: u64) -> Result<()> {
        if self.stage == Stage::Uncertain {
            return Err(Error::Poisoned);
        }
        if epoch != self.epoch {
            return self.fail(Error::Epoch);
        }
        if now < self.last || now >= self.whole {
            return self.fail(Error::Deadline);
        }
        self.last = now;
        if self.pending.is_some_and(|p| now >= p.deadline) {
            return self.fail(Error::Deadline);
        }
        Ok(())
    }
    /// Abort is sticky even if a later reply is successful. It never stops or
    /// releases anything; a native adapter must retain the entire real graph.
    pub fn transport_failed(&mut self) -> Error {
        self.stage = Stage::Uncertain;
        Error::Poisoned
    }
    pub fn next(&mut self, now: u64, epoch: u64) -> Result<Option<Step>> {
        self.check(now, epoch)?;
        if self.stage == Stage::Complete {
            return Ok(None);
        }
        if self.pending.is_some() {
            return Err(Error::Sequence);
        }
        let ticket = self.next_token;
        self.next_token += 1;
        let deadline = now
            .saturating_add(if matches!(self.stage, Stage::Write | Stage::Eos) { DATA_US } else { COMMAND_US })
            .min(self.whole);
        let mut p =
            Pending { ticket, deadline, published: false, service: 0, source_port: 0, destination_port: 0, opcode: 0 };
        let work = match self.stage {
            Stage::PrepareMuted => Work::Amp(AmpAction::PrepareMuted48k16),
            Stage::Unmute => Work::Amp(AmpAction::EnableOnce),
            Stage::Mute => Work::Amp(AmpAction::DisableBoth),
            _ => {
                let packet = self.packet(ticket)?;
                p.service = packet.bytes[4];
                p.source_port = get16(&packet.bytes, 6);
                p.destination_port = get16(&packet.bytes, 10);
                p.opcode = get32(&packet.bytes, 16);
                Work::Apr(packet)
            }
        };
        self.pending = Some(p);
        self.polls = 0;
        Ok(Some(Step { ticket, deadline_us: deadline, stage: self.stage, work }))
    }
    /// Must follow one real whole-packet publication, never merely queueing or
    /// a partial send. A send error calls transport_failed instead of retrying.
    pub fn published(&mut self, ticket: u32, now: u64, epoch: u64) -> Result<()> {
        self.check(now, epoch)?;
        let Some(p) = self.pending.as_mut() else { return self.fail(Error::Sequence) };
        if p.ticket != ticket || p.published || p.service == 0 {
            return self.fail(Error::Sequence);
        }
        p.published = true;
        Ok(())
    }
    pub fn amplifier(&mut self, ticket: u32, value: AmpReadback, now: u64, epoch: u64) -> Result<()> {
        self.check(now, epoch)?;
        let Some(p) = self.pending else { return self.fail(Error::Sequence) };
        if p.ticket != ticket || p.service != 0 {
            return self.fail(Error::Sequence);
        }
        let enabled = self.stage == Stage::Unmute;
        if !matches!(self.stage, Stage::PrepareMuted | Stage::Unmute | Stage::Mute)
            || value.global & 1 != u8::from(enabled)
            || value.amplifier & 1 != u8::from(enabled)
            || value.speaker_gain & 7 != 1
            || value.digital_gain & 0x7f != 0
        {
            return self.fail(Error::Malformed);
        }
        self.advance();
        Ok(())
    }
    fn advance(&mut self) {
        self.stage = self.stage.after();
        self.pending = None;
        self.polls = 0;
    }
    /// Transport demultiplexes only this private AFE/ASM/ADM session here.
    /// Basic success for Map/CoppOpen/Write/Eos is not the required completion.
    pub fn accept(&mut self, b: &[u8], now: u64, epoch: u64) -> Result<bool> {
        self.check(now, epoch)?;
        let Some(p) = self.pending else { return self.fail(Error::Sequence) };
        if !p.published || p.service == 0 {
            return self.fail(Error::Sequence);
        }
        self.polls += 1;
        if self.polls > 4096 {
            return self.fail(Error::Deadline);
        }
        if b.len() < 20 || b.len() > 80 || get16(b, 2) as usize != b.len() || get16(b, 0) & !0x300 != 0x50 {
            return self.fail(Error::Malformed);
        }
        let kind = (get16(b, 0) >> 8) as u8;
        let op = get32(b, 16);
        let token = get32(b, 12);
        if b[4] != p.service
            || b[8] != p.service
            || b[5] != 4
            || b[9] != 5
            || get16(b, 6) != p.destination_port
            || get16(b, 10) != p.source_port
        {
            return self.fail(Error::Malformed);
        }
        if op == 0x130d7 {
            return self.fail(Error::Poisoned);
        }
        if self.stage == Stage::Eos && op == RENDERED_EOS {
            // R11 does not require token echo for this payload-free event. Its
            // private stream ports/epoch and sole outstanding EOS correlate it.
            if kind != 0 || b.len() != 20 {
                return self.fail(Error::Malformed);
            }
            self.advance();
            return Ok(true);
        }
        if kind == 0 && op != WRITE_DONE {
            return Ok(false);
        } // qualified unrelated events never ACK
        if token != p.ticket {
            return self.fail(Error::Malformed);
        }
        if op == ACCEPTED {
            if kind != 1 || b.len() != 24 || get32(b, 20) != p.opcode {
                return self.fail(Error::Malformed);
            }
            return Ok(false);
        }
        if op == BASIC {
            if kind != 1 || b.len() != 28 || get32(b, 20) != p.opcode {
                return self.fail(Error::Malformed);
            }
            let status = get32(b, 24);
            if status != 0 {
                return self.fail(Error::Dsp(status));
            }
            if matches!(self.stage, Stage::Map | Stage::CoppOpen | Stage::Write | Stage::Eos) {
                return Ok(false);
            }
        } else {
            match self.stage {
                Stage::Map => {
                    if kind != 1 || op != 0x10d93 || b.len() != 24 || get32(b, 20) == 0 {
                        return self.fail(Error::Malformed);
                    }
                    self.map = Some(get32(b, 20));
                }
                Stage::CoppOpen => {
                    if kind != 1 || op != 0x10329 || b.len() != 28 || get16(b, 26) != 0 || get16(b, 24) >= 5 {
                        return self.fail(Error::Malformed);
                    }
                    let status = get32(b, 20);
                    if status != 0 {
                        return self.fail(Error::Dsp(status));
                    }
                    self.copp = Some(get16(b, 24));
                }
                Stage::Write => {
                    if kind != 0
                        || op != WRITE_DONE
                        || b.len() != 36
                        || get32(b, 20) != self.region.lower()
                        || get32(b, 24) != self.region.upper()
                        || Some(get32(b, 28)) != self.map
                    {
                        return self.fail(Error::Malformed);
                    }
                    let status = get32(b, 32);
                    if status != 0 {
                        return self.fail(Error::Dsp(status));
                    }
                }
                _ => return self.fail(Error::Malformed),
            }
        }
        if self.stage == Stage::Unmap {
            self.map = None;
        }
        self.advance();
        Ok(true)
    }
    fn packet(&self, token: u32) -> Result<Packet> {
        use Stage::*;
        let (mut svc, mut src, mut dst) = (AFE, 0, 0);
        let (op, len) = match self.stage {
            ClockOn | ClockOff => (0x100f3, 68),
            I2sConfig => (0x100ef, 68),
            AfeStart => (0x100e5, 24),
            AfeStop => (0x100e6, 24),
            Map => {
                svc = ASM;
                (0x10d92, 40)
            }
            Unmap => {
                svc = ASM;
                (0x10d94, 24)
            }
            StreamOpen => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10db3, 36)
            }
            MediaFormat => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10d98, 48)
            }
            Run => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10daa, 32)
            }
            Write => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10dab, 52)
            }
            Eos => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10bdb, 20)
            }
            StreamClose => {
                svc = ASM;
                src = PORT;
                dst = PORT;
                (0x10bcd, 20)
            }
            CoppOpen => {
                svc = ADM;
                src = QUAT;
                dst = QUAT;
                (0x10326, 48)
            }
            MatrixMap => {
                svc = ADM;
                (0x10325, 36)
            }
            CoppClose => {
                svc = ADM;
                src = QUAT;
                dst = self.copp.ok_or(Error::Sequence)?;
                (0x10327, 20)
            }
            _ => return Err(Error::Sequence),
        };
        let mut b = [0; 80];
        put16(&mut b, 0, 0x250);
        put16(&mut b, 2, len as u16);
        b[4] = svc;
        b[5] = 5;
        put16(&mut b, 6, src);
        b[8] = svc;
        b[9] = 4;
        put16(&mut b, 10, dst);
        put32(&mut b, 12, token);
        put32(&mut b, 16, op);
        match self.stage {
            ClockOn | ClockOff => {
                put32(&mut b, 20, 32);
                put32(&mut b, 36, 0x1028f);
                put32(&mut b, 40, 0x10290);
                put16(&mut b, 44, 20);
                put32(&mut b, 48, 1);
                put32(&mut b, 52, 0x106);
                put32(&mut b, 56, 1_536_000);
                put32(&mut b, 64, u32::from(self.stage == ClockOn));
            }
            I2sConfig => {
                put16(&mut b, 20, QUAT);
                put16(&mut b, 22, 32);
                put32(&mut b, 36, 0x1020c);
                put32(&mut b, 40, 0x1020d);
                put16(&mut b, 44, 20);
                put32(&mut b, 48, 1);
                put16(&mut b, 52, 16);
                put16(&mut b, 54, 2);
                put16(&mut b, 56, 1);
                put16(&mut b, 58, 1);
                put32(&mut b, 60, 48000);
            }
            AfeStart | AfeStop => put16(&mut b, 20, QUAT),
            Map => {
                put16(&mut b, 20, 3);
                put16(&mut b, 22, 1);
                put32(&mut b, 28, self.region.lower());
                put32(&mut b, 32, self.region.upper());
                put32(&mut b, 36, MAPPING_BYTES);
            }
            Unmap => put32(&mut b, 20, self.map.ok_or(Error::Sequence)?),
            StreamOpen => {
                put32(&mut b, 20, 0x20000000);
                put16(&mut b, 26, 16);
                put32(&mut b, 28, 0x10c68);
                put32(&mut b, 32, 0x1320c);
            }
            MediaFormat => {
                put32(&mut b, 20, 24);
                put16(&mut b, 24, 2);
                put16(&mut b, 26, 16);
                put32(&mut b, 28, 48000);
                put16(&mut b, 32, 1);
                put16(&mut b, 34, 16);
                b[36] = 1;
                b[37] = 2;
            }
            CoppOpen => {
                put16(&mut b, 20, 0x4000);
                put16(&mut b, 22, 1);
                put16(&mut b, 24, QUAT);
                put16(&mut b, 26, 0xffff);
                put32(&mut b, 28, 0x10312);
                put16(&mut b, 32, 2);
                put16(&mut b, 34, 16);
                put32(&mut b, 36, 48000);
                b[40] = 1;
                b[41] = 2;
            }
            MatrixMap => {
                put32(&mut b, 24, 1);
                put16(&mut b, 28, 1);
                put16(&mut b, 30, 1);
                put16(&mut b, 32, self.copp.ok_or(Error::Sequence)?);
            }
            Write => {
                put32(&mut b, 20, self.region.lower());
                put32(&mut b, 24, self.region.upper());
                put32(&mut b, 28, self.map.ok_or(Error::Sequence)?);
                put32(&mut b, 32, PCM_BYTES as u32);
                put32(&mut b, 36, 1);
                put32(&mut b, 48, 0x40000010);
            }
            _ => {}
        }
        Ok(Packet { bytes: b, len })
    }
}
const WAVE: [i16; 48] = [
    0, 4, 8, 12, 16, 19, 23, 25, 28, 30, 31, 32, 32, 32, 31, 30, 28, 25, 23, 19, 16, 12, 8, 4, 0, -4, -8, -12, -16,
    -19, -23, -25, -28, -30, -31, -32, -32, -32, -31, -30, -28, -25, -23, -19, -16, -12, -8, -4,
];
/// Pure bounded source data; write it before DSP access into actually owned
/// memory and keep page-padding zero. A PCM byte slice is not a DMA receipt.
pub fn fill_pcm(out: &mut [u8]) -> Result<()> {
    if out.len() != PCM_BYTES {
        return Err(Error::Invalid);
    }
    for frame in 0..4800 {
        let envelope = frame.min(4799 - frame).min(480) as i32;
        let sample = (i32::from(WAVE[frame % 48]) * envelope / 480) as i16;
        let pair = sample.to_le_bytes();
        out[frame * 4..frame * 4 + 2].copy_from_slice(&pair);
        out[frame * 4 + 2..frame * 4 + 4].copy_from_slice(&pair);
    }
    Ok(())
}
