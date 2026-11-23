// SPDX-License-Identifier: GPL-2.0-only
//! One 5 s speaker test tone over APR: the packets and the reply
//! checks, in the order Linux v6.12 plays PCM on QUATERNARY_MI2S_RX.
//!
//! Order (sound/soc/qcom/sdm845.c startup, q6afe-dai prepare, q6asm-dai
//! prepare/trigger, q6routing_stream_open, then the reverse on close):
//! LPASS clock set (QUAD_MI2S_IBIT 1.536 MHz), AFE I2S config, AFE device
//! start, ASM shared-memory map, ASM open write (legacy session, NULL POPP,
//! multichannel PCM v2), ADM device open (legacy, NULL COPP), ADM matrix map
//! session->COPP, ASM media format, ASM run, amplifier on, the PCM periods one
//! WRITE at a time (each after the previous WRITE_DONE, as q6asm-dai does),
//! ASM EOS until RENDERED_EOS, amplifier off, then ASM close, unmap, ADM
//! close, AFE device stop and clock off. R11 sdm845.c msm_mi2s_snd_shutdown
//! turns the bit clock off on close; Linux leaves it on; this turns it off.
//!
//! Struct layouts are R11 include/dsp/apr_audio-v2.h (the same structs Linux
//! defines in q6afe.c/q6asm.c/q6adm.c); tools/check-tone.py compiles them and
//! compares every packet. The AFE I2S param is sent with the I2S struct's own
//! size (R11 q6afe.c), not Linux's union size.
//!
//! On any failure the sequence turns the amplifier off first, then closes only
//! what was opened, in the same reverse order, each step bounded. Pure: the
//! kernel publishes packets, feeds replies and runs the amplifier actions.
use crate::{
    Error, Result,
    apr::{BASIC_RESULT, Header},
};

pub const QUAT_MI2S_RX: u16 = 0x1006;
/// ASM session 1, stream 1 (q6asm_add_hdr: session << 8 | stream).
pub const SESSION: u16 = 1;
pub const STREAM: u16 = 1;
const PORT: u16 = SESSION << 8 | STREAM;
/// Apps SMMU stream the ADSP uses for ASM shared memory (sdm845.dtsi q6asmdai
/// iommus <&apps_smmu 0x1821 0x0>). q6asm-dai.c sends `addr | (sid & 0xf) << 32`.
pub const SID: u16 = 0x1821;
pub const ADDRESS_UPPER: u32 = (SID & 0xf) as u32;
/// Device address of the PCM buffer (R11 msm_audio_ion MSM_AUDIO_ION_VA_START).
pub const IOVA: u32 = 0x1000_0000;
pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
pub const BITS: u16 = 16;
/// 1.536 MHz = 48 kHz x 2 x 16 (sdm845.c MI2S_BCLK_RATE).
pub const BIT_CLOCK: u32 = 1_536_000;
pub const LPASS_CLK_QUAD_MI2S_IBIT: u32 = 0x106;
/// 100 ms periods; fifty of them is 5.0 s of sound.
pub const PERIOD_FRAMES: usize = 4_800;
pub const PERIOD_BYTES: usize = PERIOD_FRAMES * 4;
pub const PERIODS: usize = 50;
pub const PCM_BYTES: usize = PERIOD_BYTES * PERIODS;
/// q6asm_map_memory_regions: one contiguous region, ALIGN(size, 4096).
pub const MAPPING_BYTES: usize = PCM_BYTES.next_multiple_of(4096);
/// -12 dBFS: 32768 x 10^(-12/20) = 8231.
pub const PEAK: i16 = 8231;
/// Use -18 dBFS on the OnePlus 6T after the TFA9894 was loud at -12 dBFS.
/// Listening test: results/oneplus-6t/port-20261112/tone-listen-boot-1/reading.md.
pub const PEAK_TFA9894: i16 = 4125;
/// OUTPUT CAP, until speaker protection (the board's DSM profile) exists: no
/// sample may exceed this, whatever the table or the caller says; `pcm_at_peak`
/// clamps to it and the check below ties it to PEAK. Together with digital
/// gain 0x38 and speaker gain +3 dB (max98927::DIGITAL_GAIN_CODE, SPEAKER_GAIN_CODE)
/// this is the loudest output allowed. Evidence: the user heard exactly this
/// tone (results/oneplus-6/port-20261111/audio/tone-diag-1/reading.md); the
/// setting comes from audio2-source-comparison-1.json in the same directory.
pub const MAX_PEAK: i16 = 8231;
const _: () = assert!(PEAK_TFA9894 <= PEAK && PEAK <= MAX_PEAK);
/// 20 ms linear fade in and out.
pub const FADE_FRAMES: usize = 960;

// Opcodes and IDs: Linux q6afe.c, q6asm.c, q6adm.c, q6adm.h, apr.h.
const AFE: u8 = 4;
const ASM: u8 = 7;
const ADM: u8 = 8;
const APPS: u8 = 5;
const ADSP: u8 = 4;
const ACCEPTED: u32 = 0x0001_00be;
const RESET_EVENTS: u32 = 0x0001_30d7;
const AFE_SVC_CMD_SET_PARAM: u32 = 0x0001_00f3;
const AFE_PORT_CMD_SET_PARAM_V2: u32 = 0x0001_00ef;
const AFE_PORT_CMD_DEVICE_START: u32 = 0x0001_00e5;
const AFE_PORT_CMD_DEVICE_STOP: u32 = 0x0001_00e6;
const AFE_MODULE_CLOCK_SET: u32 = 0x0001_028f;
const AFE_PARAM_ID_CLOCK_SET: u32 = 0x0001_0290;
const AFE_MODULE_AUDIO_DEV_INTERFACE: u32 = 0x0001_020c;
const AFE_PARAM_ID_I2S_CONFIG: u32 = 0x0001_020d;
const ASM_CMD_SHARED_MEM_MAP_REGIONS: u32 = 0x0001_0d92;
const ASM_CMDRSP_SHARED_MEM_MAP_REGIONS: u32 = 0x0001_0d93;
const ASM_CMD_SHARED_MEM_UNMAP_REGIONS: u32 = 0x0001_0d94;
const ASM_STREAM_CMD_OPEN_WRITE_V3: u32 = 0x0001_0db3;
const ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2: u32 = 0x0001_0d98;
const ASM_SESSION_CMD_RUN_V2: u32 = 0x0001_0daa;
const ASM_DATA_CMD_WRITE_V2: u32 = 0x0001_0dab;
const ASM_DATA_EVENT_WRITE_DONE_V2: u32 = 0x0001_0d99;
const ASM_DATA_CMD_EOS: u32 = 0x0001_0bdb;
const ASM_DATA_EVENT_RENDERED_EOS: u32 = 0x0001_0c1c;
const ASM_STREAM_CMD_CLOSE: u32 = 0x0001_0bcd;
const ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2: u32 = 0x0001_0da5;
const ASM_NULL_POPP_TOPOLOGY: u32 = 0x0001_0c68;
const ADSP_MEMORY_MAP_SHMEM8_4K_POOL: u16 = 3;
const ADM_CMD_DEVICE_OPEN_V5: u32 = 0x0001_0326;
const ADM_CMDRSP_DEVICE_OPEN_V5: u32 = 0x0001_0329;
const ADM_CMD_DEVICE_CLOSE_V5: u32 = 0x0001_0327;
const ADM_CMD_MATRIX_MAP_ROUTINGS_V5: u32 = 0x0001_0325;
const NULL_COPP_TOPOLOGY: u32 = 0x0001_0312;
const ADM_PATH_PLAYBACK: u16 = 1;
const PCM_CHANNEL_FL: u8 = 1;
const PCM_CHANNEL_FR: u8 = 2;

/// Reply bounds. Linux q6afe/q6adm wait 1 s per command; a WRITE_DONE comes
/// once the DSP has taken a 100 ms period. Teardown steps get less so that a
/// silent DSP cannot hold the amplifier-off report back.
pub const COMMAND_US: u64 = 1_000_000;
pub const WRITE_US: u64 = 1_000_000;
pub const EOS_US: u64 = 1_500_000;
pub const TEARDOWN_US: u64 = 300_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    ClockOn,
    PortConfig,
    PortStart,
    Map,
    Open,
    CoppOpen,
    Route,
    Format,
    Run,
    AmpOn,
    Write,
    Eos,
    AmpOff,
    Close,
    Unmap,
    CoppClose,
    PortStop,
    ClockOff,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    bytes: [u8; 72],
    len: usize,
}
impl Packet {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Send(Packet),
    AmpOn,
    AmpOff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: Stage,
    pub error: Error,
    /// The write in flight, for Stage::Write.
    pub write: u8,
}

#[derive(Clone, Copy)]
struct Pending {
    token: u32,
    service: u8,
    opcode: u32,
    deadline: u64,
    sent: bool,
}

pub struct Tone {
    stage: Stage,
    next_token: u32,
    pending: Option<Pending>,
    /// Amplifier action handed out and not yet reported.
    amp_pending: bool,
    muted: bool,
    clock_on: bool,
    port_started: bool,
    map: Option<u32>,
    stream_open: bool,
    copp: Option<u16>,
    amp_on: bool,
    writes: u8,
    rendered: bool,
    teardown: bool,
    failure: Option<Failure>,
    /// Steps of the teardown that failed or timed out, in order.
    cleanup_failures: u8,
    first_cleanup_failure: Option<Failure>,
    /// Packets that matched nothing pending (events, late replies).
    pub ignored: u32,
    last_now: u64,
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Device address of period `n` (lower word; the upper word is ADDRESS_UPPER).
pub fn period_address(n: usize) -> u32 {
    IOVA + (n * PERIOD_BYTES) as u32
}

impl Tone {
    pub fn new(first_token: u32) -> Result<Self> {
        if first_token == 0 || first_token.checked_add(64).is_none() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            stage: Stage::ClockOn,
            next_token: first_token,
            pending: None,
            amp_pending: false,
            muted: false,
            clock_on: false,
            port_started: false,
            map: None,
            stream_open: false,
            copp: None,
            amp_on: false,
            writes: 0,
            rendered: false,
            teardown: false,
            failure: None,
            cleanup_failures: 0,
            first_cleanup_failure: None,
            ignored: 0,
            last_now: 0,
        })
    }
    /// Use the same playback and teardown order with no actuator actions.
    pub fn muted(first_token: u32) -> Result<Self> {
        let mut playback = Self::new(first_token)?;
        playback.muted = true;
        Ok(playback)
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn done(&self) -> bool {
        self.stage == Stage::Done
    }
    /// The first failure of the playback part, if any.
    pub fn failure(&self) -> Option<Failure> {
        self.failure
    }
    pub fn cleanup_failures(&self) -> (u8, Option<Failure>) {
        (self.cleanup_failures, self.first_cleanup_failure)
    }
    pub fn writes_done(&self) -> u8 {
        self.writes
    }
    pub fn rendered(&self) -> bool {
        self.rendered
    }
    pub fn map_handle(&self) -> Option<u32> {
        self.map
    }
    pub fn copp(&self) -> Option<u16> {
        self.copp
    }
    /// Amplifier enabled as far as this sequence knows (an AmpOn was reported
    /// done and no AmpOff yet). The kernel turns it off on any exit path.
    pub fn amp_on(&self) -> bool {
        self.amp_on
    }
    pub fn waiting(&self) -> bool {
        self.pending.is_some() || self.amp_pending
    }

    /// The stage after `s` on the success path.
    fn after(&self, s: Stage) -> Stage {
        use Stage::*;
        match s {
            ClockOn => PortConfig,
            PortConfig => PortStart,
            PortStart => Map,
            Map => Open,
            Open => CoppOpen,
            CoppOpen => Route,
            Route => Format,
            Format => Run,
            Run if self.muted => Write,
            Run => AmpOn,
            AmpOn => Write,
            Write if (self.writes as usize) < PERIODS => Write,
            Write => Eos,
            Eos => AmpOff,
            _ => self.cleanup_from(s),
        }
    }
    /// The next teardown step after `s` that has something to undo.
    fn cleanup_from(&self, s: Stage) -> Stage {
        use Stage::*;
        let order = [AmpOff, Close, Unmap, CoppClose, PortStop, ClockOff, Done];
        let start = order.iter().position(|&o| o > s).unwrap_or(order.len() - 1);
        for &o in &order[start..] {
            let needed = match o {
                AmpOff => self.amp_on,
                Close => self.stream_open,
                Unmap => self.map.is_some(),
                CoppClose => self.copp.is_some(),
                PortStop => self.port_started,
                ClockOff => self.clock_on,
                _ => true,
            };
            if needed {
                return o;
            }
        }
        Done
    }
    /// Enter teardown after a failure in the playback part (recorded once).
    fn fail(&mut self, error: Error) {
        let at = Failure { stage: self.stage, error, write: self.writes };
        self.pending = None;
        if self.teardown {
            self.cleanup_failures = self.cleanup_failures.saturating_add(1);
            self.first_cleanup_failure.get_or_insert(at);
            // A failed teardown step is not retried; the stage's own effect
            // stays as the DSP left it and the next step runs.
            if self.stage == Stage::AmpOff {
                self.amp_on = false;
            }
            self.stage = self.cleanup_from(self.stage);
            return;
        }
        self.failure = Some(at);
        self.teardown = true;
        self.stage = self.cleanup_from(Stage::Eos);
    }
    /// The transport can no longer carry packets: only the amplifier action
    /// is left. Every APR step is recorded as not done.
    pub fn transport_lost(&mut self, error: Error) {
        if !self.teardown {
            self.failure = Some(Failure { stage: self.stage, error, write: self.writes });
            self.teardown = true;
        }
        self.pending = None;
        self.clock_on = false;
        self.port_started = false;
        self.map = None;
        self.stream_open = false;
        self.copp = None;
        self.stage = if self.amp_on && !self.amp_pending { Stage::AmpOff } else { Stage::Done };
    }
    /// A failure outside APR (amplifier, SMMU, guard) during playback.
    pub fn abort(&mut self, error: Error) {
        if !self.teardown {
            self.amp_pending = false;
            self.fail(error);
        }
    }
    fn token(&mut self) -> u32 {
        let t = self.next_token;
        self.next_token = self.next_token.wrapping_add(1).max(1);
        t
    }
    /// The next action, or None while a reply or an amplifier report is due
    /// or the sequence is done. `now_us` starts a sent packet's reply bound.
    pub fn next(&mut self, now_us: u64) -> Result<Option<Action>> {
        self.time(now_us)?;
        if self.waiting() || self.done() {
            return Ok(None);
        }
        match self.stage {
            Stage::AmpOn => {
                self.amp_pending = true;
                return Ok(Some(Action::AmpOn));
            }
            Stage::AmpOff => {
                self.amp_pending = true;
                return Ok(Some(Action::AmpOff));
            }
            _ => {}
        }
        let token = self.token();
        let packet = self.packet(token)?;
        let b = packet.bytes();
        let bound = if self.teardown {
            TEARDOWN_US
        } else {
            match self.stage {
                Stage::Write => WRITE_US,
                Stage::Eos => EOS_US,
                _ => COMMAND_US,
            }
        };
        self.pending = Some(Pending {
            token,
            service: b[4],
            opcode: get32(b, 16),
            deadline: now_us.saturating_add(bound),
            sent: false,
        });
        Ok(Some(Action::Send(packet)))
    }
    /// The packet from `next` was handed to the transport. Its reply bound
    /// starts now (publication may still wait for a remote intent).
    pub fn sent(&mut self, now_us: u64) -> Result<()> {
        self.time(now_us)?;
        match self.pending.as_mut() {
            Some(p) if !p.sent => {
                p.sent = true;
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
    /// Result of the amplifier action from `next`.
    pub fn amplifier(&mut self, result: Result<()>) {
        if !self.amp_pending {
            return;
        }
        self.amp_pending = false;
        match (self.stage, result) {
            (Stage::AmpOn, Ok(())) => {
                self.amp_on = true;
                self.stage = self.after(Stage::AmpOn);
            }
            (Stage::AmpOff, Ok(())) => {
                self.amp_on = false;
                self.stage = self.cleanup_from(Stage::AmpOff);
            }
            (Stage::AmpOn, Err(e)) => {
                // The kernel has already tried to turn it back off.
                self.fail(e);
            }
            (Stage::AmpOff, Err(e)) => {
                if !self.teardown {
                    self.failure = Some(Failure { stage: Stage::AmpOff, error: e, write: self.writes });
                    self.teardown = true;
                } else {
                    self.cleanup_failures = self.cleanup_failures.saturating_add(1);
                    self.first_cleanup_failure.get_or_insert(Failure { stage: Stage::AmpOff, error: e, write: 0 });
                }
                self.amp_on = false;
                self.stage = self.cleanup_from(Stage::AmpOff);
            }
            _ => {}
        }
    }
    /// Check the pending reply bound; a timeout moves on as a failure.
    pub fn tick(&mut self, now_us: u64) -> Result<()> {
        self.time(now_us)?;
        if let Some(p) = self.pending {
            if p.sent && now_us >= p.deadline {
                self.fail(Error::Timeout);
            }
        }
        Ok(())
    }
    fn time(&mut self, now: u64) -> Result<()> {
        if now < self.last_now {
            return Err(Error::Timeout);
        }
        self.last_now = now;
        Ok(())
    }
    fn complete(&mut self) {
        self.pending = None;
        let s = self.stage;
        match s {
            Stage::ClockOn => self.clock_on = true,
            Stage::PortStart => self.port_started = true,
            Stage::Open => self.stream_open = true,
            Stage::Write => self.writes += 1,
            Stage::Eos => {
                // Playback is complete; what follows is the teardown.
                self.rendered = true;
                self.teardown = true;
            }
            Stage::Close => self.stream_open = false,
            Stage::Unmap => self.map = None,
            Stage::CoppClose => self.copp = None,
            Stage::PortStop => self.port_started = false,
            Stage::ClockOff => self.clock_on = false,
            _ => {}
        }
        self.stage = if self.teardown { self.cleanup_from(s) } else { self.after(s) };
    }
    /// One received APR packet. Replies to other tokens, unrelated events and
    /// ACCEPTED are counted and ignored; a matching reply with an error status
    /// or the wrong shape fails the step.
    pub fn reply(&mut self, packet: &[u8], now_us: u64) -> Result<()> {
        self.time(now_us)?;
        let h = Header::parse(packet)?;
        if h.opcode == RESET_EVENTS {
            self.transport_lost(Error::Poisoned);
            return Err(Error::Poisoned);
        }
        let payload = h.payload(packet);
        let Some(p) = self.pending.filter(|p| p.sent) else {
            self.ignored = self.ignored.saturating_add(1);
            return Ok(());
        };
        if h.source_service != p.service
            || h.destination_service != p.service
            || h.source_domain != ADSP
            || h.destination_domain != APPS
        {
            self.ignored = self.ignored.saturating_add(1);
            return Ok(());
        }
        // R11 q6asm_callback: RENDERED_EOS carries no payload and need not echo the token.
        if h.opcode == ASM_DATA_EVENT_RENDERED_EOS {
            if self.stage == Stage::Eos && h.source_port == PORT {
                self.complete();
            } else {
                self.ignored = self.ignored.saturating_add(1);
            }
            return Ok(());
        }
        if h.token != p.token || h.opcode == ACCEPTED {
            self.ignored = self.ignored.saturating_add(1);
            return Ok(());
        }
        match h.opcode {
            BASIC_RESULT => {
                if payload.len() < 8 || get32(payload, 0) != p.opcode {
                    self.fail(Error::Malformed);
                    return Ok(());
                }
                let status = get32(payload, 4);
                if status != 0 {
                    self.fail(Error::Dsp(status));
                } else if matches!(self.stage, Stage::Map | Stage::CoppOpen | Stage::Write | Stage::Eos) {
                    // Their completion is the specific reply below.
                    self.ignored = self.ignored.saturating_add(1);
                } else {
                    self.complete();
                }
            }
            ASM_CMDRSP_SHARED_MEM_MAP_REGIONS if self.stage == Stage::Map => {
                if payload.len() < 4 || get32(payload, 0) == 0 {
                    self.fail(Error::Malformed);
                } else {
                    self.map = Some(get32(payload, 0));
                    self.complete();
                }
            }
            ADM_CMDRSP_DEVICE_OPEN_V5 if self.stage == Stage::CoppOpen => {
                if payload.len() < 8 {
                    self.fail(Error::Malformed);
                } else if get32(payload, 0) != 0 {
                    self.fail(Error::Dsp(get32(payload, 0)));
                } else {
                    self.copp = Some(get16(payload, 4));
                    self.complete();
                }
            }
            ASM_DATA_EVENT_WRITE_DONE_V2 if self.stage == Stage::Write => {
                let n = self.writes as usize;
                if payload.len() < 16
                    || get32(payload, 0) != period_address(n)
                    || get32(payload, 4) != ADDRESS_UPPER
                    || Some(get32(payload, 8)) != self.map
                {
                    self.fail(Error::Malformed);
                } else if get32(payload, 12) != 0 {
                    self.fail(Error::Dsp(get32(payload, 12)));
                } else {
                    self.complete();
                }
            }
            _ => self.fail(Error::Malformed),
        }
        Ok(())
    }

    fn packet(&self, token: u32) -> Result<Packet> {
        use Stage::*;
        let (svc, src, dst, op, len) = match self.stage {
            ClockOn | ClockOff => (AFE, 0, 0, AFE_SVC_CMD_SET_PARAM, 68),
            PortConfig => (AFE, 0, 0, AFE_PORT_CMD_SET_PARAM_V2, 68),
            PortStart => (AFE, 0, 0, AFE_PORT_CMD_DEVICE_START, 24),
            PortStop => (AFE, 0, 0, AFE_PORT_CMD_DEVICE_STOP, 24),
            Map => (ASM, 0, 0, ASM_CMD_SHARED_MEM_MAP_REGIONS, 40),
            Unmap => (ASM, 0, 0, ASM_CMD_SHARED_MEM_UNMAP_REGIONS, 24),
            Open => (ASM, PORT, PORT, ASM_STREAM_CMD_OPEN_WRITE_V3, 36),
            Format => (ASM, PORT, PORT, ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2, 44),
            Run => (ASM, PORT, PORT, ASM_SESSION_CMD_RUN_V2, 32),
            Write => (ASM, PORT, PORT, ASM_DATA_CMD_WRITE_V2, 52),
            Eos => (ASM, PORT, PORT, ASM_DATA_CMD_EOS, 20),
            Close => (ASM, PORT, PORT, ASM_STREAM_CMD_CLOSE, 20),
            CoppOpen => (ADM, QUAT_MI2S_RX, QUAT_MI2S_RX, ADM_CMD_DEVICE_OPEN_V5, 48),
            Route => (ADM, 0, 0, ADM_CMD_MATRIX_MAP_ROUTINGS_V5, 36),
            CoppClose => (ADM, QUAT_MI2S_RX, self.copp.ok_or(Error::Invalid)?, ADM_CMD_DEVICE_CLOSE_V5, 20),
            AmpOn | AmpOff | Done => return Err(Error::Invalid),
        };
        let mut b = [0u8; 72];
        // APR_HDR_FIELD(APR_MSG_TYPE_SEQ_CMD, APR_HDR_LEN(20), APR_PKT_VER)
        put16(&mut b, 0, 0x0250);
        put16(&mut b, 2, len as u16);
        b[4] = svc;
        b[5] = APPS;
        put16(&mut b, 6, src);
        b[8] = svc;
        b[9] = ADSP;
        put16(&mut b, 10, dst);
        put32(&mut b, 12, token);
        put32(&mut b, 16, op);
        match self.stage {
            ClockOn | ClockOff => {
                // afe_svc_cmd_set_param, afe_port_param_data_v2, afe_clk_set
                put32(&mut b, 20, 12 + 20);
                put32(&mut b, 36, AFE_MODULE_CLOCK_SET);
                put32(&mut b, 40, AFE_PARAM_ID_CLOCK_SET);
                put16(&mut b, 44, 20);
                put32(&mut b, 48, 1); // AFE_API_VERSION_CLOCK_SET
                put32(&mut b, 52, LPASS_CLK_QUAD_MI2S_IBIT);
                put32(&mut b, 56, BIT_CLOCK);
                put16(&mut b, 60, 1); // Q6AFE_LPASS_CLK_ATTRIBUTE_COUPLE_NO
                put16(&mut b, 62, 0); // Q6AFE_LPASS_CLK_ROOT_DEFAULT
                put32(&mut b, 64, u32::from(self.stage == ClockOn));
            }
            PortConfig => {
                // afe_port_cmd_set_param_v2, afe_port_param_data_v2, afe_param_id_i2s_cfg
                put16(&mut b, 20, QUAT_MI2S_RX);
                put16(&mut b, 22, 12 + 20);
                put32(&mut b, 36, AFE_MODULE_AUDIO_DEV_INTERFACE);
                put32(&mut b, 40, AFE_PARAM_ID_I2S_CONFIG);
                put16(&mut b, 44, 20);
                put32(&mut b, 48, 1); // AFE_API_VERSION_I2S_CONFIG
                put16(&mut b, 52, BITS);
                put16(&mut b, 54, 2); // AFE_PORT_I2S_SD1 (qcom,sd-lines = <1>)
                put16(&mut b, 56, 1); // AFE_PORT_I2S_STEREO
                put16(&mut b, 58, 1); // AFE_PORT_CONFIG_I2S_WS_SRC_INTERNAL
                put32(&mut b, 60, RATE);
                put16(&mut b, 64, 0); // AFE_LINEAR_PCM_DATA
            }
            PortStart | PortStop => put16(&mut b, 20, QUAT_MI2S_RX),
            Map => {
                put16(&mut b, 20, ADSP_MEMORY_MAP_SHMEM8_4K_POOL);
                put16(&mut b, 22, 1);
                put32(&mut b, 24, 0); // property_flag
                put32(&mut b, 28, IOVA);
                put32(&mut b, 32, ADDRESS_UPPER);
                put32(&mut b, 36, MAPPING_BYTES as u32);
            }
            Unmap => put32(&mut b, 20, self.map.ok_or(Error::Invalid)?),
            Open => {
                put32(&mut b, 20, 0); // ASM_LEGACY_STREAM_SESSION
                put16(&mut b, 24, 0); // ASM_END_POINT_DEVICE_MATRIX
                put16(&mut b, 26, BITS);
                put32(&mut b, 28, ASM_NULL_POPP_TOPOLOGY);
                put32(&mut b, 32, ASM_MEDIA_FMT_MULTI_CHANNEL_PCM_V2);
            }
            Format => {
                // fmt_blk_size = sizeof(asm_multi_channel_pcm_fmt_blk_v2) - sizeof(fmt_blk)
                put32(&mut b, 20, 20);
                put16(&mut b, 24, CHANNELS);
                put16(&mut b, 26, BITS);
                put32(&mut b, 28, RATE);
                put16(&mut b, 32, 1); // is_signed
                b[36] = PCM_CHANNEL_FL;
                b[37] = PCM_CHANNEL_FR;
            }
            Run => {} // flags 0 (run immediately), time 0
            Write => {
                let n = self.writes as usize;
                put32(&mut b, 20, period_address(n));
                put32(&mut b, 24, ADDRESS_UPPER);
                put32(&mut b, 28, self.map.ok_or(Error::Invalid)?);
                put32(&mut b, 32, PERIOD_BYTES as u32);
                put32(&mut b, 36, n as u32); // seq_id
                // timestamps and flags 0, as q6asm-dai.c q6asm_write_async(.., 0, 0, 0)
            }
            CoppOpen => {
                put16(&mut b, 20, 0); // ADM_LEGACY_DEVICE_SESSION
                put16(&mut b, 22, ADM_PATH_PLAYBACK);
                put16(&mut b, 24, QUAT_MI2S_RX);
                put16(&mut b, 26, 0); // endpoint_id_2 left zero, as Linux q6adm_device_open
                put32(&mut b, 28, NULL_COPP_TOPOLOGY);
                put16(&mut b, 32, CHANNELS);
                put16(&mut b, 34, BITS);
                put32(&mut b, 36, RATE);
                b[40] = PCM_CHANNEL_FL;
                b[41] = PCM_CHANNEL_FR;
            }
            Route => {
                put32(&mut b, 20, 0); // ADM_MATRIX_ID_AUDIO_RX
                put32(&mut b, 24, 1); // num_sessions
                put16(&mut b, 28, SESSION);
                put16(&mut b, 30, 1); // num_copps
                put16(&mut b, 32, self.copp.ok_or(Error::Invalid)?);
            }
            _ => {}
        }
        Ok(Packet { bytes: b, len })
    }
}

/// Check the exact playback command shape, including the only allowed port,
/// stream, DMA aperture and PCM period. Tokens, DSP map handles and COPP IDs
/// are correlated by the owner.
pub(crate) fn allows_playback(bytes: &[u8]) -> bool {
    let Ok(h) = Header::parse(bytes) else { return false };
    if h.token < 2 || bytes.len() < 20 {
        return false;
    }
    use Stage::*;
    let stage = match (h.opcode, bytes.len()) {
        (AFE_SVC_CMD_SET_PARAM, 68) => if get32(bytes, 64) == 0 { ClockOff } else { ClockOn },
        (AFE_PORT_CMD_SET_PARAM_V2, 68) => PortConfig,
        (AFE_PORT_CMD_DEVICE_START, 24) => PortStart,
        (AFE_PORT_CMD_DEVICE_STOP, 24) => PortStop,
        (ASM_CMD_SHARED_MEM_MAP_REGIONS, 40) => Map,
        (ASM_CMD_SHARED_MEM_UNMAP_REGIONS, 24) => Unmap,
        (ASM_STREAM_CMD_OPEN_WRITE_V3, 36) => Open,
        (ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2, 44) => Format,
        (ASM_SESSION_CMD_RUN_V2, 32) => Run,
        (ASM_DATA_CMD_WRITE_V2, 52) => Write,
        (ASM_DATA_CMD_EOS, 20) => Eos,
        (ASM_STREAM_CMD_CLOSE, 20) => Close,
        (ADM_CMD_DEVICE_OPEN_V5, 48) => CoppOpen,
        (ADM_CMD_MATRIX_MAP_ROUTINGS_V5, 36) => Route,
        (ADM_CMD_DEVICE_CLOSE_V5, 20) => CoppClose,
        _ => return false,
    };
    let mut playback = Tone::new(2).unwrap();
    playback.stage = stage;
    match stage {
        Write => {
            let period = get32(bytes, 36);
            if period as usize >= PERIODS {
                return false;
            }
            playback.writes = period as u8;
            playback.map = Some(get32(bytes, 28));
        }
        Unmap => playback.map = Some(get32(bytes, 20)),
        Route => playback.copp = Some(get16(bytes, 32)),
        CoppClose => playback.copp = Some(h.destination_port),
        _ => {}
    }
    playback.packet(h.token).is_ok_and(|canonical| canonical.bytes() == bytes)
}

/// One period of the sine, 1 kHz at 48 kHz, peak PEAK (-12 dBFS):
/// lround(8231 sin(2 pi k / 48)).
const WAVE: [i16; 48] = [
    0, 1074, 2130, 3150, 4115, 5011, 5820, 6530, 7128, 7604, 7951, 8161, 8231, 8161, 7951, 7604, 7128, 6530, 5820, 5011,
    4115, 3150, 2130, 1074, 0, -1074, -2130, -3150, -4115, -5011, -5820, -6530, -7128, -7604, -7951, -8161, -8231, -8161,
    -7951, -7604, -7128, -6530, -5820, -5011, -4116, -3150, -2130, -1074,
];
/// Bytes `offset..offset + out.len()` of the mapping (`fill_pcm` in pieces, so
/// the kernel needs no buffer as large as the tone). Both must be whole frames.
pub fn pcm_at(offset: usize, out: &mut [u8]) -> Result<()> {
    pcm_at_peak(offset, out, PEAK)
}

/// Fill a piece of the mapping at a peak no higher than the default tone.
pub fn pcm_at_peak(offset: usize, out: &mut [u8], peak: i16) -> Result<()> {
    if offset % 4 != 0
        || out.len() % 4 != 0
        || offset.checked_add(out.len()).is_none_or(|end| end > MAPPING_BYTES)
        || !(0..=PEAK).contains(&peak)
    {
        return Err(Error::Invalid);
    }
    let frames = PCM_BYTES / 4;
    for (i, slot) in out.chunks_exact_mut(4).enumerate() {
        let frame = offset / 4 + i;
        let sample = if frame < frames {
            let envelope = frame.min(frames - 1 - frame).min(FADE_FRAMES) as i32;
            let wave = i32::from(WAVE[frame % 48]) * i32::from(peak) / i32::from(PEAK);
            (wave * envelope / FADE_FRAMES as i32) as i16
        } else {
            0
        };
        let pair = sample.clamp(-MAX_PEAK, MAX_PEAK).to_le_bytes();
        slot[..2].copy_from_slice(&pair);
        slot[2..].copy_from_slice(&pair);
    }
    Ok(())
}
/// The whole tone: identical left/right 16-bit little-endian samples with a
/// linear fade in and out. `out` is the mapping; bytes past PCM_BYTES are zero.
pub fn fill_pcm(out: &mut [u8]) -> Result<()> {
    if out.len() != MAPPING_BYTES {
        return Err(Error::Invalid);
    }
    pcm_at(0, out)
}

/// Name of an opcode this sequence sends or receives.
pub fn opcode_name(opcode: u32) -> &'static str {
    match opcode {
        AFE_SVC_CMD_SET_PARAM => "AFE_SVC_CMD_SET_PARAM",
        AFE_PORT_CMD_SET_PARAM_V2 => "AFE_PORT_CMD_SET_PARAM_V2",
        AFE_PORT_CMD_DEVICE_START => "AFE_PORT_CMD_DEVICE_START",
        AFE_PORT_CMD_DEVICE_STOP => "AFE_PORT_CMD_DEVICE_STOP",
        ASM_CMD_SHARED_MEM_MAP_REGIONS => "ASM_CMD_SHARED_MEM_MAP_REGIONS",
        ASM_CMDRSP_SHARED_MEM_MAP_REGIONS => "ASM_CMDRSP_SHARED_MEM_MAP_REGIONS",
        ASM_CMD_SHARED_MEM_UNMAP_REGIONS => "ASM_CMD_SHARED_MEM_UNMAP_REGIONS",
        ASM_STREAM_CMD_OPEN_WRITE_V3 => "ASM_STREAM_CMD_OPEN_WRITE_V3",
        ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2 => "ASM_DATA_CMD_MEDIA_FMT_UPDATE_V2",
        ASM_SESSION_CMD_RUN_V2 => "ASM_SESSION_CMD_RUN_V2",
        ASM_DATA_CMD_WRITE_V2 => "ASM_DATA_CMD_WRITE_V2",
        ASM_DATA_EVENT_WRITE_DONE_V2 => "ASM_DATA_EVENT_WRITE_DONE_V2",
        ASM_DATA_CMD_EOS => "ASM_DATA_CMD_EOS",
        ASM_DATA_EVENT_RENDERED_EOS => "ASM_DATA_EVENT_RENDERED_EOS",
        ASM_STREAM_CMD_CLOSE => "ASM_STREAM_CMD_CLOSE",
        ADM_CMD_DEVICE_OPEN_V5 => "ADM_CMD_DEVICE_OPEN_V5",
        ADM_CMDRSP_DEVICE_OPEN_V5 => "ADM_CMDRSP_DEVICE_OPEN_V5",
        ADM_CMD_DEVICE_CLOSE_V5 => "ADM_CMD_DEVICE_CLOSE_V5",
        ADM_CMD_MATRIX_MAP_ROUTINGS_V5 => "ADM_CMD_MATRIX_MAP_ROUTINGS_V5",
        BASIC_RESULT => "APR_BASIC_RSP_RESULT",
        ACCEPTED => "APR_RSP_ACCEPTED",
        RESET_EVENTS => "APR_RESET_EVENTS",
        _ => "?",
    }
}
/// One received APR packet, for the console: service, opcode name, token
/// and, for a basic result, the command it answers and its status (0 is
/// success; others are ADSP_E* codes).
pub struct Described<'a>(pub &'a [u8]);
impl core::fmt::Display for Described<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Ok(h) = Header::parse(self.0) else { return write!(f, "unparsable {} bytes", self.0.len()) };
        let service = match h.source_service {
            AFE => "AFE",
            ASM => "ASM",
            ADM => "ADM",
            _ => "svc?",
        };
        let p = h.payload(self.0);
        write!(f, "{service} {} token {:#x}", opcode_name(h.opcode), h.token)?;
        match h.opcode {
            BASIC_RESULT | ACCEPTED if p.len() >= 4 => {
                write!(f, " for {} ({:#x})", opcode_name(get32(p, 0)), get32(p, 0))?;
                if p.len() >= 8 {
                    write!(f, " status {:#x}", get32(p, 4))?;
                }
                Ok(())
            }
            ADM_CMDRSP_DEVICE_OPEN_V5 if p.len() >= 8 => write!(f, " status {:#x} COPP {}", get32(p, 0), get16(p, 4)),
            ASM_CMDRSP_SHARED_MEM_MAP_REGIONS if p.len() >= 4 => write!(f, " handle {:#x}", get32(p, 0)),
            ASM_DATA_EVENT_WRITE_DONE_V2 if p.len() >= 16 => write!(f, " buffer {:#x} status {:#x}", get32(p, 0), get32(p, 12)),
            _ => Ok(()),
        }
    }
}
