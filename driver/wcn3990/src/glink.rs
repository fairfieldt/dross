//! Intent-based GLINK v1 for fixed IPCRTR and APR audio channels.
//! Output frames must be published in order and retained across FIFO backpressure.
use crate::{Error, Result, le16, le32};
use alloc::vec::Vec;
pub const DESCRIPTOR_ITEM: u16 = 478;
pub const TX_FIFO_ITEM: u16 = 479;
pub const RX_FIFO_ITEM: u16 = 480;
pub const FIFO_BYTES: usize = 16 * 1024;
pub const PACKET_LIMIT: usize = 64 * 1024;
const INTENT_LIMIT: usize = 64;
/// Largest INTENT command the APR edge parses: as many pairs as fit a FIFO.
/// Linux qcom_glink_handle_intent has no count limit of its own.
pub const APR_INTENTS_PER_COMMAND: usize = (FIFO_BYTES - 8) / 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub command: u16,
    pub channel: u16,
    pub value: u32,
}
impl Header {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 8 {
            return Err(Error::Length);
        }
        Ok(Self { command: le16(&bytes[..2])?, channel: le16(&bytes[2..4])?, value: le32(&bytes[4..8])? })
    }
    pub fn encode(self) -> Vec<u8> {
        let mut b = Vec::with_capacity(8);
        b.extend_from_slice(&self.command.to_le_bytes());
        b.extend_from_slice(&self.channel.to_le_bytes());
        b.extend_from_slice(&self.value.to_le_bytes());
        b
    }
}
/// Required bytes including 8-byte FIFO alignment. `prefix` need only have
/// eight bytes, or sixteen for data. A partial command must stay unconsumed.
pub fn wire_size(prefix: &[u8]) -> Result<usize> {
    wire_size_with(prefix, INTENT_LIMIT)
}
/// `wire_size` with a different limit on intents per INTENT command.
pub fn wire_size_with(prefix: &[u8], intents: usize) -> Result<usize> {
    let h = Header::parse(prefix)?;
    let size = match h.command {
        0 | 1 | 3 | 4 | 6 | 7 | 8 | 11 | 13 | 14 | 15 => 8,
        2 => {
            if h.value == 0 || h.value > 32 {
                return Err(Error::Length);
            }
            8 + h.value as usize
        }
        5 => {
            if h.value as usize > intents {
                return Err(Error::Length);
            }
            8 + 8 * h.value as usize
        }
        9 | 12 => {
            if prefix.len() < 16 {
                return Err(Error::Length);
            }
            let chunk = le32(&prefix[8..12])? as usize;
            if chunk == 0 || chunk > PACKET_LIMIT {
                return Err(Error::Length);
            }
            16 + chunk
        }
        _ => return Err(Error::Unsupported),
    };
    Ok((size + 7) & !7)
}
fn control(command: u16, channel: u16, value: u32) -> Vec<u8> {
    Header { command, channel, value }.encode()
}
#[derive(Clone, Copy)]
enum Profile { Ipcrtr, AprAudio }
impl Profile {
    fn name(self) -> &'static [u8] {
        match self { Self::Ipcrtr => b"IPCRTR\0", Self::AprAudio => b"apr_audio_svc\0" }
    }
    fn intents(self) -> (usize, usize) {
        // APR R11 apr_tal.h/apr_tal_glink.c: 20 x APR_MAX_BUF(512).
        // Source qualification: results/oneplus-6/port-20261111/audio/.
        match self { Self::Ipcrtr => (5, 1024), Self::AprAudio => (20, 512) }
    }
    /// Linux qcom_glink_native.c drops commands for channels it has no
    /// endpoint on ("intents for non-existing channel", "Data on non-existing
    /// channel", ...) and only logs a remote intent it cannot store ("failed
    /// to store remote intent"). The ADSP opens five other channels and
    /// announces more than 64 intents on apr_audio_svc, one per command
    /// (results/oneplus-6/port-20261111/adsp-apr-1). The modem profile keeps
    /// its strict checks, unchanged from the runs that work on the phone.
    fn linux_tolerant(self) -> bool {
        matches!(self, Self::AprAudio)
    }
    fn intents_per_command(self) -> usize {
        if self.linux_tolerant() { APR_INTENTS_PER_COMMAND } else { INTENT_LIMIT }
    }
    fn packet_limit(self) -> usize {
        match self { Self::Ipcrtr => PACKET_LIMIT, Self::AprAudio => 512 }
    }
}
fn open(channel: u16, profile: Profile) -> Vec<u8> {
    let name = profile.name();
    let mut b = control(2, channel, name.len() as u32);
    b.extend_from_slice(name);
    b.resize((b.len() + 7) & !7, 0);
    b
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    New,
    Negotiating,
    Opening,
    Open,
    Closed,
}
/// An endpoint's own tables, for the one line printed when a run fails.
#[derive(Clone, Debug)]
pub struct EndpointView {
    pub state: State,
    pub local: u16,
    pub remote: Option<u16>,
    pub intent_requested: bool,
    /// Messages the peer has started into us and not finished: id, bytes taken,
    /// bytes still expected.
    pub open: Vec<(u32, usize, Option<usize>)>,
    /// Receive buffers we have offered: id, size, and whether the peer may put
    /// another message into the same one.
    pub offered: Vec<(u32, usize, bool)>,
    /// Send buffers the peer offered us: id, and whether we are holding one.
    pub peer_intents: Vec<(u32, bool)>,
    /// The completions we sent last: 6 (RX_DONE) or 14 (RX_DONE_W_REUSE).
    pub done_sent: Vec<u16>,
}

/// How many completions a view remembers. Enough to see which of two sides
/// stopped agreeing, small enough to print on a photographed console.
const DONE_HISTORY: usize = 6;

#[derive(Debug, Eq, PartialEq)]
pub enum Event {
    None,
    Opened,
    Packet(Vec<u8>),
    ReadNotification,
    IntentGranted(bool),
    Closed,
    OtherChannel,
}
pub struct Effects {
    pub transmit: Vec<Vec<u8>>,
    pub event: Event,
}
impl Effects {
    fn new() -> Self {
        Self { transmit: Vec::new(), event: Event::None }
    }
}
struct RemoteIntent {
    id: u32,
    size: usize,
    in_use: bool,
}
struct LocalIntent {
    id: u32,
    size: usize,
    reusable: bool,
    data: Vec<u8>,
    remaining: Option<usize>,
}

pub struct Endpoint {
    profile: Profile,
    state: State,
    features: u32,
    version_acked: bool,
    local: u16,
    remote: Option<u16>,
    open_acked: bool,
    next_intent: u32,
    local_intents: Vec<LocalIntent>,
    remote_intents: Vec<RemoteIntent>,
    /// The last few completions this endpoint sent, newest last: 6 or 14.
    done_sent: alloc::collections::VecDeque<u16>,
    intent_requested: bool,
    ignored_intents: u32,
    foreign_commands: u32,
}
impl Endpoint {
    /// Only construct after the platform proves ownership of a fresh SMEM edge epoch.
    pub fn new(local_channel: u16) -> Result<Self> {
        Self::with_profile(local_channel, Profile::Ipcrtr)
    }
    /// Pure fixed APR audio protocol only. This does not acquire a host2 edge,
    /// authenticate ADSP, grant a service or prove any platform ownership.
    pub fn apr_audio(local_channel: u16) -> Result<Self> {
        Self::with_profile(local_channel, Profile::AprAudio)
    }
    fn with_profile(local_channel: u16, profile: Profile) -> Result<Self> {
        if local_channel == 0 {
            return Err(Error::Range);
        }
        Ok(Self {
            profile,
            state: State::New,
            features: 1,
            version_acked: false,
            local: local_channel,
            remote: None,
            open_acked: false,
            next_intent: 1,
            local_intents: Vec::new(),
            remote_intents: Vec::new(),
            done_sent: alloc::collections::VecDeque::new(),
            intent_requested: false,
            ignored_intents: 0,
            foreign_commands: 0,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }
    /// Features after VERSION negotiation (or those still offered).
    pub fn features(&self) -> u32 {
        self.features
    }
    /// The remote acknowledged our OPEN.
    pub fn open_acked(&self) -> bool {
        self.open_acked
    }
    /// The remote's id for this channel, once it opened it.
    pub fn remote_id(&self) -> Option<u16> {
        self.remote
    }
    /// Remote intents announced but not stored (APR profile only).
    pub fn ignored_intents(&self) -> u32 {
        self.ignored_intents
    }
    /// Commands for channels this endpoint does not serve, dropped (APR profile only).
    pub fn foreign_commands(&self) -> u32 {
        self.foreign_commands
    }
    /// Remote intents not in use: send admission only, not delivery.
    pub fn free_remote_intents(&self) -> usize {
        self.remote_intents.iter().filter(|i| !i.in_use).count()
    }
    /// All outgoing intents received their actual matching command6/14. This
    /// is GLINK completion, not a QMI/media ACK or permission to reclaim memory.
    pub fn tx_drained(&self)->bool{
        self.state==State::Open&&!self.intent_requested&&self.remote_intents.iter().all(|i|!i.in_use)
    }

    /// What this endpoint believes, in the two tables the peer and we each
    /// keep, plus the completions we have sent.
    ///
    /// This exists to be printed from a failed run. A refused frame reports only
    /// `Correlation`; what decides the next move is which side thinks which
    /// intent exists, and a phone boot is the only place that sees it.
    pub fn view(&self) -> EndpointView {
        let open = self
            .local_intents
            .iter()
            .filter(|i| i.remaining.is_some() || !i.data.is_empty())
            .map(|i| (i.id, i.data.len(), i.remaining))
            .collect();
        EndpointView {
            state: self.state,
            local: self.local,
            remote: self.remote,
            intent_requested: self.intent_requested,
            open,
            offered: self
                .local_intents
                .iter()
                .map(|i| (i.id, i.size, i.reusable))
                .collect(),
            peer_intents: self.remote_intents.iter().map(|i| (i.id, i.in_use)).collect(),
            done_sent: self.done_sent.iter().copied().collect(),
        }
    }

    pub fn begin(&mut self) -> Result<Vec<u8>> {
        if self.state != State::New {
            return Err(Error::Correlation);
        }
        self.state = State::Negotiating;
        Ok(control(0, 1, self.features))
    }
    fn remote_channel(&self, h: Header) -> Result<()> {
        if self.remote != Some(h.channel) {
            return Err(Error::Correlation);
        }
        Ok(())
    }
    fn intent(&mut self, size: usize, reusable: bool) -> Result<Vec<u8>> {
        if size == 0 || size > self.profile.packet_limit() || self.local_intents.len() >= INTENT_LIMIT || self.next_intent == u32::MAX
        {
            return Err(Error::Range);
        }
        // Bounded aggregate allocation, independent of remote request count.
        if self.local_intents.iter().map(|i| i.size).sum::<usize>() + size > 8 * PACKET_LIMIT {
            return Err(Error::Range);
        }
        let id = self.next_intent;
        self.next_intent += 1;
        let mut b = control(5, self.local, 1);
        b.extend_from_slice(&(size as u32).to_le_bytes());
        b.extend_from_slice(&id.to_le_bytes());
        self.local_intents.push(LocalIntent { id, size, reusable, data: Vec::with_capacity(size), remaining: None });
        Ok(b)
    }
    fn opened(&mut self, effects: &mut Effects) -> Result<()> {
        if self.state == State::Opening && self.open_acked && self.remote.is_some() {
            self.state = State::Open;
            effects.event = Event::Opened;
            let (count, bytes) = self.profile.intents();
            for _ in 0..count {
                let frame = self.intent(bytes, self.features & 1 != 0)?;
                effects.transmit.push(frame);
            }
        }
        Ok(())
    }
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Effects> {
        let h = Header::parse(bytes)?;
        if wire_size_with(bytes, self.profile.intents_per_command())? != bytes.len() {
            return Err(Error::Length);
        }
        let mut out = Effects::new();
        if self.state == State::Closed {
            return Err(Error::Uncertain);
        }
        if self.profile.linux_tolerant() {
            let ours = match h.command {
                3 | 5 | 6 | 7 | 8 | 9 | 12 | 14 | 15 => self.remote == Some(h.channel),
                11 => h.channel == self.local,
                _ => true,
            };
            if !ours {
                self.foreign_commands = self.foreign_commands.saturating_add(1);
                out.event = Event::OtherChannel;
                return Ok(out);
            }
        }
        match h.command {
            0 => {
                if h.channel == 0 {
                    return Err(Error::Unsupported);
                }
                if h.channel == 1 {
                    self.features &= h.value;
                }
                out.transmit.push(control(1, 1, self.features));
            }
            1 => {
                if h.channel != 1 {
                    return Err(Error::Unsupported);
                }
                if h.value != self.features {
                    self.features &= h.value;
                    out.transmit.push(control(0, 1, self.features));
                } else if !self.version_acked {
                    self.version_acked = true;
                    self.state = State::Opening;
                    out.transmit.push(open(self.local, self.profile));
                    if let Some(remote) = self.remote {
                        out.transmit.push(control(4, remote, 0));
                    }
                }
            }
            2 => {
                let name = &bytes[8..8 + h.value as usize];
                if *name.last().ok_or(Error::Length)? != 0 || name[..name.len() - 1].contains(&0) {
                    return Err(Error::Malformed);
                }
                if name != self.profile.name() {
                    out.event = Event::OtherChannel;
                    return Ok(out);
                }
                if h.channel == 0 || self.remote.is_some() {
                    return Err(Error::Duplicate);
                }
                self.remote = Some(h.channel);
                if self.version_acked {
                    out.transmit.push(control(4, h.channel, 0));
                }
            }
            4 => {
                if self.state != State::Opening || h.channel != self.local || h.value != 0 {
                    return Err(Error::Correlation);
                }
                self.open_acked = true;
            }
            5 if self.profile.linux_tolerant() => {
                // Linux stores each pair with idr_alloc, also before the
                // channel is fully open, and logs one it cannot store. Keep at
                // most INTENT_LIMIT; a duplicate id, a size this endpoint
                // could never use or one over the limit is counted and ignored.
                for pair in bytes[8..].chunks_exact(8) {
                    let size = le32(&pair[..4])? as usize;
                    let id = le32(&pair[4..])?;
                    if size == 0
                        || size > PACKET_LIMIT
                        || self.remote_intents.len() >= INTENT_LIMIT
                        || self.remote_intents.iter().any(|i| i.id == id)
                    {
                        self.ignored_intents = self.ignored_intents.saturating_add(1);
                        continue;
                    }
                    self.remote_intents.push(RemoteIntent { id, size, in_use: false });
                }
            }
            5 => {
                self.remote_channel(h)?;
                if self.state != State::Open || self.remote_intents.len() + h.value as usize > INTENT_LIMIT {
                    return Err(Error::Range);
                }
                let mut incoming = Vec::new();
                for pair in bytes[8..].chunks_exact(8) {
                    let size = le32(&pair[..4])? as usize;
                    let id = le32(&pair[4..])?;
                    if size == 0
                        || size > PACKET_LIMIT
                        || self.remote_intents.iter().any(|i| i.id == id)
                        || incoming.iter().any(|i: &RemoteIntent| i.id == id)
                    {
                        return Err(Error::Range);
                    }
                    incoming.push(RemoteIntent { id, size, in_use: false });
                }
                self.remote_intents.extend(incoming);
            }
            6 | 14 => {
                self.remote_channel(h)?;
                let i = self.remote_intents.iter().position(|i| i.id == h.value).ok_or(Error::Missing)?;
                if !self.remote_intents[i].in_use {
                    return Err(Error::Correlation);
                }
                if h.command == 14 {
                    self.remote_intents[i].in_use = false;
                } else {
                    self.remote_intents.remove(i);
                }
            }
            7 => {
                self.remote_channel(h)?;
                if self.state != State::Open {
                    return Err(Error::Correlation);
                }
                let granted = if let Ok(frame) = self.intent(h.value as usize, false) {
                    out.transmit.push(frame);
                    true
                } else {
                    false
                };
                out.transmit.push(control(8, self.local, u32::from(granted)));
            }
            8 => {
                self.remote_channel(h)?;
                if h.value > 1 || !self.intent_requested {
                    return Err(Error::Correlation);
                }
                self.intent_requested = false;
                out.event = Event::IntentGranted(h.value != 0);
            }
            9 | 12 => {
                self.remote_channel(h)?;
                if self.state != State::Open {
                    return Err(Error::Correlation);
                }
                let chunk = le32(&bytes[8..12])? as usize;
                let left = le32(&bytes[12..16])? as usize;
                let n = self.local_intents.iter().position(|i| i.id == h.value).ok_or(Error::Missing)?;
                let intent = &mut self.local_intents[n];
                let total = chunk.checked_add(left).ok_or(Error::Range)?;
                if total > intent.size || intent.data.len() + total > intent.size {
                    return Err(Error::Range);
                }
                match (h.command, intent.remaining) {
                    (9, None) => {}
                    (12, Some(remaining)) if total == remaining => {}
                    _ => return Err(Error::Correlation),
                }
                intent.data.extend_from_slice(&bytes[16..16 + chunk]);
                if left != 0 {
                    intent.remaining = Some(left);
                } else {
                    let packet = core::mem::take(&mut intent.data);
                    let reusable = intent.reusable;
                    out.event = Event::Packet(packet);
                    let done = if reusable { 14 } else { 6 };
                    // Which intents we have told the peer it may put again, in
                    // the order we said it. A reuse disagreement shows up as the
                    // peer sending 6 or 14 for something we no longer hold, and
                    // without this the two sides' tables are printed but the
                    // disagreement that produced them is not.
                    self.done_sent.push_back(done);
                    if self.done_sent.len() > DONE_HISTORY {
                        self.done_sent.pop_front();
                    }
                    out.transmit.push(control(done, self.local, h.value));
                    if reusable {
                        intent.remaining = None;
                    } else {
                        self.local_intents.remove(n);
                    }
                }
            }
            13 => out.event = Event::ReadNotification,
            3 => {
                self.remote_channel(h)?;
                out.transmit.push(control(11, h.channel, 0));
                out.transmit.push(control(3, self.local, 0));
                self.state = State::Closed;
                out.event = Event::Closed;
            }
            11 => {
                if h.channel != self.local {
                    return Err(Error::Correlation);
                }
                self.state = State::Closed;
                out.event = Event::Closed;
            }
            15 => {
                self.remote_channel(h)?;
            } // Signals do not establish readiness or complete any request.
            _ => return Err(Error::Unsupported),
        }
        self.opened(&mut out)?;
        Ok(out)
    }
    /// Nonblocking. Busy means request an intent or wait; no remote buffer is reused.
    /// Once returned, retain every fragment in order until published or the edge is proven stopped.
    pub fn send(&mut self, packet: &[u8]) -> Result<Vec<Vec<u8>>> {
        if self.state != State::Open {
            return Err(Error::Correlation);
        }
        if packet.is_empty() || packet.len() > self.profile.packet_limit() {
            return Err(Error::Length);
        }
        let index = self
            .remote_intents
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.in_use && i.size >= packet.len())
            .min_by_key(|(_, i)| i.size)
            .map(|(n, _)| n)
            .ok_or(Error::Busy)?;
        let intent = &mut self.remote_intents[index];
        intent.in_use = true;
        let mut frames = Vec::new();
        let total = packet.len();
        for (n, chunk) in packet.chunks(8192).enumerate() {
            let mut frame = control(if n == 0 { 9 } else { 12 }, self.local, intent.id);
            frame.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            frame.extend_from_slice(&((total - n * 8192 - chunk.len()) as u32).to_le_bytes());
            frame.extend_from_slice(chunk);
            frame.resize((frame.len() + 7) & !7, 0);
            frames.push(frame);
        }
        Ok(frames)
    }
    pub fn request_intent(&mut self, size: usize) -> Result<Vec<u8>> {
        if self.state != State::Open || size == 0 || size > self.profile.packet_limit() {
            return Err(Error::Range);
        }
        if self.intent_requested {
            return Err(Error::Busy);
        }
        self.intent_requested = true;
        Ok(control(7, self.local, size as u32))
    }
}
