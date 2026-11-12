//! The GLINK frame pump: one channel's endpoint, its bounded out-queues, and the
//! rules for taking one whole frame off an edge.
//!
//! Nothing here knows what the bytes mean. Above it sits a protocol - QRTR for
//! the modem link and the Wi-Fi handshake, APR for audio - and below it an
//! [`Edge`] that moves bytes to a channel someone else owns. The reason this is
//! a module of its own is that the framing rules were written twice: once in
//! [`crate::discovery::Discovery::poll`] and once in the firmware service's own
//! loop, and every hard bug in this area has been a rule expressed twice and
//! then changed in one place only. A pump is constructed with the endpoint the
//! caller chose (`IPCRTR` or `apr_audio_svc`) and the sizing function that
//! matches that profile, so it does not have to know which channel it is on.
//!
//! It does one frame per [`Pump::read`] and no work of its own beyond that. A
//! caller that wants to keep reading calls again; a caller with a bound on its
//! time stops when it likes. Nothing here can wait.
use crate::{
    Error, Result,
    glink::{self, Endpoint, Header},
    discovery::Edge,
};
use alloc::{collections::VecDeque, vec::Vec};

/// One pass over the inbound side.
#[derive(Debug)]
pub enum Read {
    /// Nothing was waiting on the edge. Whether that means anything is the
    /// caller's business: [`Pump::ready`] says when the channel is idle.
    Idle,
    /// A whole frame had not arrived yet. Not an error and not a completion.
    Partial,
    /// The channel opened. The caller decides what a new channel means.
    Opened,
    /// One frame's payload, already taken off the edge.
    Packet(Vec<u8>),
}

pub struct Pump {
    endpoint: Endpoint,
    /// Whole GLINK frames waiting for the peer to accept one.
    frames: VecDeque<Vec<u8>>,
    frame_bytes: usize,
    /// Protocol packets waiting to be framed. The pump never reads them.
    packets: VecDeque<Vec<u8>>,
    packet_bytes: usize,
    /// A read notification has been asked for and the tx side has not moved
    /// since, so the peer has been told once and does not need telling again.
    notified: bool,
    /// How large a command this profile may carry. `IPCRTR` and `apr_audio_svc`
    /// bound the intents in an INTENT command differently, and reading a frame
    /// with the wrong bound reads the wrong length.
    sizes: fn(&[u8]) -> Result<usize>,
    /// What the transport saw, for whoever reports a run. `command` is the last
    /// GLINK command read, which is the first thing worth knowing when a frame
    /// did not arrive.
    pub rx: u32,
    pub tx: u32,
    pub command: Option<u16>,
}

impl Pump {
    /// A pump over the endpoint the caller built, with the sizing rules they
    /// name. Taking the endpoint rather than a channel number is what keeps this
    /// generic: the profile, the features and the channel are the caller's.
    pub fn new(endpoint: Endpoint, sizes: fn(&[u8]) -> Result<usize>) -> Self {
        Self {
            endpoint,
            frames: VecDeque::new(),
            frame_bytes: 0,
            packets: VecDeque::new(),
            packet_bytes: 0,
            notified: false,
            sizes,
            rx: 0,
            tx: 0,
            command: None,
        }
    }

    pub fn state(&self) -> glink::State {
        self.endpoint.state()
    }

    /// Everything the peer has been given and every frame we still owe it,
    /// drained. A run is only idle when this is true.
    pub fn ready(&self) -> bool {
        self.endpoint.state() == glink::State::Open
            && self.endpoint.tx_drained()
            && self.frames.is_empty()
            && self.packets.is_empty()
    }

    /// The GLINK open, queued as the first frame.
    pub fn begin(&mut self) -> Result<()> {
        let frame = self.endpoint.begin()?;
        self.queue(alloc::vec![frame])
    }

    /// Queue whole frames to write. Bounded, and the bound is checked before any
    /// of them is taken, so a rejected batch leaves the queue exactly as it was.
    pub fn queue(&mut self, frames: Vec<Vec<u8>>) -> Result<()> {
        use crate::discovery::{BYTES_MAX, FRAME_MAX, QUEUE_MAX};
        let bytes = frames.iter().try_fold(0usize, |a, b| a.checked_add(b.len()).ok_or(Error::Range))?;
        if frames.iter().any(|b| b.is_empty() || b.len() > FRAME_MAX)
            || self.frames.len() + frames.len() > QUEUE_MAX
            || self.frame_bytes.checked_add(bytes).is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        self.frame_bytes += bytes;
        self.frames.extend(frames);
        Ok(())
    }

    /// Queue one protocol packet to frame and send. The pump does not look
    /// inside it.
    pub fn send(&mut self, packet: Vec<u8>) -> Result<()> {
        use crate::discovery::{BYTES_MAX, QUEUE_MAX};
        if packet.len() > glink::PACKET_LIMIT
            || self.packets.len() == QUEUE_MAX
            || self.packet_bytes.checked_add(packet.len()).is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        self.packet_bytes += packet.len();
        self.packets.push_back(packet);
        Ok(())
    }

    /// Frame and write what is queued, while the peer accepts it. A full tx side
    /// asks for a read notification once and returns; it is not an error to have
    /// written nothing this time.
    pub fn flush(&mut self, edge: &mut impl Edge) -> Result<()> {
        // Bounded queues: every successful iteration removes one whole frame.
        while let Some(frame) = self.frames.front() {
            match edge.write(frame) {
                Ok(()) => {
                    self.tx = self.tx.saturating_add(1);
                    self.frame_bytes -= self.frames.pop_front().unwrap().len();
                    self.notified = false;
                }
                Err(Error::Busy) => {
                    if !self.notified {
                        match edge.read_notification() {
                            Ok(()) => self.notified = true,
                            Err(Error::Busy) => {}
                            Err(e) => return Err(e),
                        }
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Turn queued packets into frames, as far as the frame queue and the
    /// endpoint's intents allow. A packet that does not fit yet stays at the
    /// head: order is what the peer expects.
    pub fn transmit(&mut self) -> Result<()> {
        use crate::discovery::{BYTES_MAX, QUEUE_MAX};
        if self.endpoint.state() != glink::State::Open {
            return Ok(());
        }
        // This private producer only queues bounded packets, so its reserve
        // covers one complete packet plus GLINK headers.
        while let Some(packet) = self.packets.front() {
            if self.frames.len() + 2 > QUEUE_MAX || self.frame_bytes + packet.len() + 24 > BYTES_MAX {
                break;
            }
            match self.endpoint.send(packet) {
                Ok(frames) => {
                    self.queue(frames)?;
                    self.packet_bytes -= self.packets.pop_front().unwrap().len();
                }
                Err(Error::Busy) => {
                    match self.endpoint.request_intent(packet.len()) {
                        Ok(frame) => self.queue(alloc::vec![frame])?,
                        Err(Error::Busy) => {}
                        Err(e) => return Err(e),
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// At most one inbound command, and no outbound work: the caller decides
    /// when to [`Pump::transmit`] and [`Pump::flush`], because the two callers
    /// order them differently and both orders are what their peers expect.
    pub fn read(&mut self, edge: &mut impl Edge) -> Result<Read> {
        use crate::discovery::FRAME_MAX;
        let available = edge.available()?;
        if available > glink::FIFO_BYTES - 8 || available & 7 != 0 {
            return Err(Error::Range);
        }
        if available == 0 {
            return Ok(Read::Idle);
        }
        if available < 8 {
            return Ok(Read::Partial);
        }
        let mut prefix = edge.peek(0, 8)?;
        let header = Header::parse(&prefix)?;
        self.command = Some(header.command);
        // A queue-offer or intent command names its payload after the pairs it
        // carries, so the length is not in the first eight bytes.
        if matches!(header.command, 9 | 12) {
            if available < 16 {
                return Ok(Read::Partial);
            }
            prefix = edge.peek(0, 16)?;
        }
        let size = (self.sizes)(&prefix)?;
        if size > FRAME_MAX {
            return Err(Error::Length);
        }
        if size > available {
            return Ok(Read::Partial);
        }
        let bytes = edge.peek(0, size)?;
        let effects = self.endpoint.receive(&bytes)?;
        self.queue(effects.transmit)?;
        edge.consume(size)?;
        self.rx = self.rx.saturating_add(1);
        match effects.event {
            glink::Event::Opened => Ok(Read::Opened),
            glink::Event::Packet(packet) => Ok(Read::Packet(packet)),
            // The peer needs to know its rx side was read, and that is a
            // transport fact, not a protocol one.
            glink::Event::ReadNotification => {
                edge.kick()?;
                Ok(Read::Idle)
            }
            glink::Event::Closed => Err(Error::Uncertain),
            _ => Ok(Read::Idle),
        }
    }
}
