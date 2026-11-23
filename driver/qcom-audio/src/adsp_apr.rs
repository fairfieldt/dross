// SPDX-License-Identifier: GPL-2.0-only
//! One read-only AVCS GET_STATE over the ADSP's `apr_audio_svc` GLINK channel.
//!
//! Order as Linux v6.12 qcom_glink_native.c / apr.c / q6core.c and R11
//! apr_tal_glink.c / q6core.c: GLINK VERSION negotiation on the LPASS edge,
//! open `apr_audio_svc` (both sides OPEN and OPEN_ACK), queue 20 x 512-byte
//! receive intents, wait for a remote intent (R11 waits up to 5 s; this waits
//! 1 s and then lets the transport request one, as Linux does), send one
//! AVCS_CMD_ADSP_EVENT_GET_STATE and reduce the reply with the q6core 100 ms
//! bound. After that bound it keeps reading for `LATE_US` only to report a late
//! reply. No AFE, ASM or ADM command exists here. Pure: the platform polls
//! `step` with a monotonic clock and supplies SMEM access and the doorbell.
use crate::{
    Error, Result,
    adsp_glink::{Edge, Shared},
    apr_transport::Link,
    q6core::{self, Query},
};
use wcn3990::glink::{self, Header, State};

pub const TOKEN: u32 = 1;
/// After the open, wait this long for a remote intent before sending anyway.
pub const INTENT_WAIT_US: u64 = 1_000_000;
/// After q6core's 100 ms bound, keep reading this long to report a late reply.
pub const LATE_US: u64 = 400_000;
const EPOCH: u64 = 1;
const FRAMES_PER_STEP: usize = 32;
const APR_NAME: &[u8] = b"apr_audio_svc\0";
pub const RAW_BYTES: usize = 64;
pub const NAME_BYTES: usize = 24;
pub const CHANNELS: usize = 6;

/// Where the exchange is, or stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum Stage {
    /// The ADSP has not allocated its FIFO (item 480) yet.
    RxFifo,
    /// No matching VERSION_ACK yet.
    Version,
    /// Version agreed; `apr_audio_svc` not open on both sides yet.
    Channel,
    /// Channel open; GET_STATE not sent yet (waiting for a remote intent).
    Intent,
    /// GET_STATE sent; no state reply yet.
    Reply,
    Done,
}

/// The first `RAW_BYTES` bytes of a packet and its full length.
#[derive(Clone, Copy, Debug)]
pub struct Raw {
    bytes: [u8; RAW_BYTES],
    pub len: usize,
    pub at_us: u64,
}
impl Raw {
    pub fn new(b: &[u8], at_us: u64) -> Self {
        let mut bytes = [0; RAW_BYTES];
        let n = b.len().min(RAW_BYTES);
        bytes[..n].copy_from_slice(&b[..n]);
        Self { bytes, len: b.len(), at_us }
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len.min(RAW_BYTES)]
    }
}

/// Counters and the last raw data, kept for the console. Times are
/// microseconds since `Probe::new`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Observed {
    pub rx_frames: u32,
    pub tx_frames: u32,
    /// Bit n set: a GLINK command n arrived.
    pub commands: u16,
    pub last_header: Option<(u16, u16, u32)>,
    pub remote_version: Option<(u16, u32)>,
    pub apr_remote_open: bool,
    /// Other channels the ADSP opened (names, NUL-padded), and how many.
    pub channels: [[u8; NAME_BYTES]; CHANNELS],
    pub channel_count: usize,
    pub version_at: Option<u64>,
    pub open_at: Option<u64>,
    pub sent_at: Option<u64>,
    pub timeout_at: Option<u64>,
    /// Payload of the last TX_DATA frame on apr_audio_svc, before any APR check.
    pub data: Option<Raw>,
    /// APR packets handed to the q6core reducer, and the last of them.
    pub packets: u32,
    pub reply: Option<Raw>,
    pub state: Option<u32>,
}

/// A GLINK FIFO, without channel or APR state. On the phone the kernel
/// fences whole-frame access while the owner runs this protocol in EL0.
pub trait Fifo<I> {
    fn rx_capacity(&self) -> Option<usize>;
    fn available(&mut self, io: &mut I) -> Result<usize>;
    fn peek(&mut self, io: &mut I, count: usize) -> Result<alloc::vec::Vec<u8>>;
    fn consume(&mut self, io: &mut I, count: usize) -> Result<()>;
    fn send(&mut self, io: &mut I, frame: &[u8]) -> Result<()>;
    fn notify(&mut self, io: &mut I) -> Result<()>;
    fn kick(&mut self, io: &mut I) -> Result<()>;
}

impl<I: Shared> Fifo<I> for Edge {
    fn rx_capacity(&self) -> Option<usize> { self.rx().map(|(_, size)| size) }
    fn available(&mut self, io: &mut I) -> Result<usize> { self.rx_available(io) }
    fn peek(&mut self, io: &mut I, count: usize) -> Result<alloc::vec::Vec<u8>> { self.peek(io, 0, count) }
    fn consume(&mut self, io: &mut I, count: usize) -> Result<()> { self.consume(io, count) }
    fn send(&mut self, io: &mut I, frame: &[u8]) -> Result<()> { self.write(io, frame) }
    fn notify(&mut self, io: &mut I) -> Result<()> { self.read_notification(io) }
    fn kick(&mut self, io: &mut I) -> Result<()> { io.kick() }
}

pub struct Probe<F = Edge> {
    fifo: F,
    #[cfg(feature="lpass-ns")] ns: Option<crate::lpass_ns::Channel>,
    link: Link,
    query: Option<Query>,
    started: u64,
    late_until: Option<u64>,
    notified: bool,
    observed: Observed,
}
impl Probe {
    /// `edge` is activated; `deadline_us` bounds the whole exchange.
    pub fn new(edge: Edge, now_us: u64, deadline_us: u64) -> Result<Self> {
        if edge.poisoned() {
            return Err(Error::Poisoned);
        }
        Self::over_fifo(edge, now_us, deadline_us)
    }
    pub fn stage(&self) -> Stage { self.stage_with_capacity(self.fifo.rx().is_some()) }
    pub fn edge(&self) -> &Edge { &self.fifo }
    pub fn needs_rx(&self) -> bool { self.fifo.rx().is_none() }
    pub fn attach_rx(&mut self, offset: usize, bytes: usize) -> Result<()> {
        self.fifo.attach_rx(offset, bytes)
    }
}

impl<F> Probe<F> {
    pub fn over_fifo(fifo: F, now_us: u64, deadline_us: u64) -> Result<Self> {
        Ok(Self {
            fifo,
            #[cfg(feature="lpass-ns")] ns:None,
            link: Link::new(EPOCH, now_us, deadline_us)?,
            query: None,
            started: now_us,
            late_until: None,
            notified: false,
            observed: Observed::default(),
        })
    }

    pub fn observed(&self) -> &Observed { &self.observed }
    pub fn fifo_mut(&mut self) -> &mut F { &mut self.fifo }
    #[cfg(feature="lpass-ns")]
    pub fn discover_slimbus(&mut self) -> Result<()> {
        if self.observed.rx_frames != 0 || self.ns.is_some() {return Err(Error::Busy)}
        self.ns=Some(crate::lpass_ns::Channel::new()?);Ok(())
    }
    #[cfg(feature="lpass-ns")]
    pub fn nameservice(&self)->(Option<u16>,u32,Option<(u32,u32)>){self.ns.as_ref().map(|s|(s.remote(),s.packets,s.server.map(|a|(a.node,a.port)))).unwrap_or_default()}
    #[cfg(feature="lpass-ns")]
    pub fn slim_vote(&self,now:u64)->Result<crate::lpass_ns::Vote>{let ns=self.ns.as_ref().ok_or(Error::Invalid)?;ns.time(now)?;ns.vote(0)}
    #[cfg(feature="lpass-ns")]
    pub fn advance_slim_vote(&mut self,now:u64)->Result<()>{self.ns.as_mut().ok_or(Error::Invalid)?.advance(0,now)}
    #[cfg(feature="lpass-ns")]
    pub fn wcn_vote(&self,now:u64)->Result<crate::lpass_ns::Vote>{let ns=self.ns.as_ref().ok_or(Error::Invalid)?;ns.time(now)?;ns.vote(1)}
    #[cfg(feature="lpass-ns")]
    pub fn advance_wcn_vote(&mut self,now:u64)->Result<()>{self.ns.as_mut().ok_or(Error::Invalid)?.advance(1,now)}
    /// Agreed GLINK features once VERSION negotiation finished.
    pub fn features(&self) -> Option<u32> {
        matches!(self.link.endpoint().state(), State::Opening | State::Open).then(|| self.link.endpoint().features())
    }
    pub fn free_remote_intents(&self) -> usize {
        self.link.endpoint().free_remote_intents()
    }
    pub fn open_acked(&self) -> bool {
        self.link.endpoint().open_acked()
    }
    /// Remote intents beyond what the endpoint stores, ignored as Linux does.
    pub fn ignored_intents(&self) -> u32 {
        self.link.endpoint().ignored_intents()
    }
    /// Commands for channels we never opened, dropped as Linux does.
    pub fn foreign_commands(&self) -> u32 {
        self.link.endpoint().foreign_commands()
    }
    fn stage_with_capacity(&self, has_rx: bool) -> Stage {
        if self.observed.state.is_some() {
            return Stage::Done;
        }
        if !has_rx {
            return Stage::RxFifo;
        }
        match self.link.endpoint().state() {
            State::New | State::Negotiating => Stage::Version,
            State::Opening | State::Closed => Stage::Channel,
            State::Open if self.query.is_none() => Stage::Intent,
            State::Open => Stage::Reply,
        }
    }
    fn since(&self, now: u64) -> u64 {
        now.saturating_sub(self.started)
    }
    fn io<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.is_err() {
            self.link.transport_failed();
        }
        result
    }
    /// One bounded poll: publish queued frames, read at most 32 commands,
    /// send GET_STATE once the channel allows it, reduce any reply.
    /// `Ok(Some(state))` is the raw AVCS state; every error is final.
    pub fn step<I>(&mut self, io: &mut I, now_us: u64) -> Result<Option<u32>> where F: Fifo<I> {
        if let Some(state) = self.observed.state {
            return Ok(Some(state));
        }
        self.flush(io, now_us)?;
        self.receive(io, now_us)?;
        self.flush(io, now_us)?;
        let at = self.since(now_us);
        if self.observed.version_at.is_none() && matches!(self.link.endpoint().state(), State::Opening | State::Open) {
            self.observed.version_at = Some(at);
        }
        if self.observed.open_at.is_none() && self.link.opened() {
            self.observed.open_at = Some(at);
        }
        if let Some(until) = self.late_until {
            self.link.pump(EPOCH, now_us)?;
            if let Some(packet) = self.link.take_packet(EPOCH, now_us).or_else(|e| if e == Error::Busy { Ok(None) } else { Err(e) })? {
                self.observed.packets += 1;
                self.observed.reply = Some(Raw::new(&packet, at));
            }
            return if now_us >= until { Err(Error::Timeout) } else { Ok(None) };
        }
        if self.query.is_none() {
            if let Some(open) = self.observed.open_at {
                let ready = self.link.endpoint().free_remote_intents() > 0 || at.saturating_sub(open) >= INTENT_WAIT_US;
                if ready && self.link.opened() {
                    let mut query = Query::new(TOKEN, now_us)?;
                    let packet = query.take_request(now_us)?;
                    self.query = Some(query);
                    self.link.submit(&packet, EPOCH, now_us)?;
                    self.observed.sent_at = Some(at);
                    self.flush(io, now_us)?;
                    return Ok(None);
                }
            }
            // Enforces the 5 s open bound (R11 APR_OPEN_TIMEOUT_MS) and the outer deadline.
            self.link.pump(EPOCH, now_us)?;
            return Ok(None);
        }
        // Sends a request still waiting for a remote intent.
        self.link.pump(EPOCH, now_us)?;
        self.flush(io, now_us)?;
        let query = self.query.as_mut().ok_or(Error::Busy)?;
        let reduced = match self.link.take_packet(EPOCH, now_us) {
            Ok(Some(packet)) => {
                self.observed.packets += 1;
                self.observed.reply = Some(Raw::new(&packet, at));
                query.response(now_us, &packet)
            }
            Ok(None) => query.no_reply(now_us).map(|()| None),
            Err(Error::Busy) => query.check_time(now_us).map(|()| None),
            Err(e) => Err(e),
        };
        match reduced {
            Ok(Some(state)) => {
                self.observed.state = Some(state);
                Ok(Some(state))
            }
            Ok(None) => Ok(None),
            Err(Error::Timeout) if self.query.as_ref().is_some_and(|q| q.phase() == q6core::Phase::Uncertain) => {
                self.observed.timeout_at = Some(at);
                self.late_until = Some(now_us.saturating_add(LATE_US));
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    /// After GET_STATE the channel stays open for further APR commands (the
    /// speaker tone). Extends the link's outer bound; never shortens it.
    pub fn extend_deadline(&mut self, deadline_us: u64) -> Result<()> {
        if self.observed.state.is_none() {
            return Err(Error::Busy);
        }
        self.link.extend_deadline(deadline_us)
    }
    /// A command can be queued now: GET_STATE answered, channel open, nothing
    /// queued or waiting for a remote intent.
    pub fn can_send(&self) -> bool {
        self.observed.state.is_some() && self.link.can_submit()
    }
    /// Queue one complete APR command and publish what the FIFO takes.
    pub fn send<I>(&mut self, io: &mut I, packet: &[u8], now_us: u64) -> Result<()> where F: Fifo<I> {
        if !self.can_send() {
            return Err(Error::Busy);
        }
        self.link.submit(packet, EPOCH, now_us)?;
        self.flush(io, now_us)
    }
    /// One bounded poll after GET_STATE: publish queued frames, read at most
    /// 32 commands, return one received APR packet if any.
    pub fn poll<I>(&mut self, io: &mut I, now_us: u64) -> Result<Option<alloc::vec::Vec<u8>>> where F: Fifo<I> {
        if self.observed.state.is_none() {
            return Err(Error::Busy);
        }
        self.flush(io, now_us)?;
        self.receive(io, now_us)?;
        self.link.pump(EPOCH, now_us)?;
        self.flush(io, now_us)?;
        match self.link.take_packet(EPOCH, now_us) {
            Ok(Some(packet)) => {
                self.observed.packets += 1;
                Ok(Some(packet))
            }
            Ok(None) | Err(Error::Busy) => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn flush<I>(&mut self, io: &mut I, now: u64) -> Result<()> where F: Fifo<I> {
        for _ in 0..FRAMES_PER_STEP {
            #[cfg(feature="lpass-ns")]
            if let Some(ns)=self.ns.as_mut() && let Some(frame)=ns.front(){
                match self.fifo.send(io,frame){Ok(())=>{ns.published();self.notified=false;self.observed.tx_frames+=1;continue},Err(Error::Busy)=>{if !self.notified {match self.fifo.notify(io){Ok(())=>self.notified=true,Err(Error::Busy)=>{},Err(e)=>return Err(e)}}break},Err(e)=>return Err(e)}
            }
            let Some((sequence, frame)) = self.link.front() else { break };
            match self.fifo.send(io, frame) {
                Ok(()) => {
                    self.link.published(sequence, EPOCH, now)?;
                    self.observed.tx_frames += 1;
                    self.notified = false;
                }
                Err(Error::Busy) => {
                    if !self.notified {
                        match self.fifo.notify(io) {
                            Ok(()) => self.notified = true,
                            Err(Error::Busy) => {}
                            Err(e) => return self.io(Err(e)),
                        }
                    }
                    break;
                }
                Err(e) => return self.io(Err(e)),
            }
        }
        Ok(())
    }
    fn receive<I>(&mut self, io: &mut I, now: u64) -> Result<()> where F: Fifo<I> {
        let Some(length) = self.fifo.rx_capacity() else { return Ok(()) };
        for _ in 0..FRAMES_PER_STEP {
            let available = { let r = self.fifo.available(io); self.io(r)? };
            if available < 8 {
                break;
            }
            let mut prefix = { let r = self.fifo.peek(io, 8); self.io(r)? };
            let header = Header::parse(&prefix).map_err(|_| Error::Malformed)?;
            self.observed.last_header = Some((header.command, header.channel, header.value));
            if matches!(header.command, 9 | 12) {
                if available < 16 {
                    break;
                }
                prefix = { let r = self.fifo.peek(io, 16); self.io(r)? };
            }
            let size = match glink::wire_size_with(&prefix, glink::APR_INTENTS_PER_COMMAND) {
                Ok(n) if n <= length - 8 => n,
                _ => {
                    self.link.transport_failed();
                    return Err(Error::Malformed);
                }
            };
            if size > available {
                break;
            }
            let frame = { let r = self.fifo.peek(io, size); self.io(r)? };
            self.observe(&frame, header, now);
            #[cfg(feature="lpass-ns")]
            let routed = if let Some(ns)=self.ns.as_mut(){ns.time(now)?;ns.accept(&frame,header,self.link.endpoint().remote_id(),now)?}else{false};
            #[cfg(not(feature="lpass-ns"))] let routed=false;
            if !routed {self.link.receive(&frame, EPOCH, now)?;}
            { let r = self.fifo.consume(io, size); self.io(r)? };
            if header.command == 13 {
                // The remote waits for space in its FIFO: tell it we read.
                let r = self.fifo.kick(io);
                self.io(r)?;
            }
        }
        Ok(())
    }
    fn observe(&mut self, frame: &[u8], h: Header, now: u64) {
        let at = self.since(now);
        let ours = self.link.endpoint().remote_id() == Some(h.channel);
        let o = &mut self.observed;
        o.rx_frames = o.rx_frames.saturating_add(1);
        if h.command < 16 {
            o.commands |= 1 << h.command;
        }
        match h.command {
            0 => o.remote_version = Some((h.channel, h.value)),
            2 => {
                let name = &frame[8..8 + h.value as usize];
                if name == APR_NAME {
                    o.apr_remote_open = true;
                } else {
                    if o.channel_count < CHANNELS {
                        let text = &name[..name.len().saturating_sub(1)];
                        let n = text.len().min(NAME_BYTES);
                        o.channels[o.channel_count][..n].copy_from_slice(&text[..n]);
                    }
                    o.channel_count += 1;
                }
            }
            9 if ours => {
                let chunk = u32::from_le_bytes(frame[8..12].try_into().unwrap()) as usize;
                o.data = Some(Raw::new(&frame[16..16 + chunk], at));
            }
            _ => {}
        }
    }
}
