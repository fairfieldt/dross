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
};
use alloc::{collections::VecDeque, vec::Vec};

/// The byte-level owner of one channel: FIFO the caller holds, and the notify
/// and kick the peer expects. Anything that can do these six things can carry a
/// pump, which is what lets the same framing rules serve the modem edge, the
/// audio edge and a test's `VecDeque`.
pub trait Edge {
    fn write(&mut self, frame: &[u8]) -> Result<()>;
    fn read_notification(&mut self) -> Result<()>;
    fn available(&mut self) -> Result<usize>;
    fn peek(&mut self, offset: usize, bytes: usize) -> Result<Vec<u8>>;
    fn consume(&mut self, bytes: usize) -> Result<()>;
    fn kick(&mut self) -> Result<()>;
}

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
    /// A frame was taken off the edge and answered only at the transport: a
    /// read notification, an intent grant, a first chunk whose continuation is
    /// still coming, a signal. Not idle, and not the caller's protocol either.
    Consumed,
}

/// One frame waiting for the peer to accept it, and the caller's work it
/// finishes when it goes.
struct Frame {
    bytes: Vec<u8>,
    /// An opaque number the pump only carries: it names work the caller is
    /// waiting on, and `flush` reports it back when the frame has actually been
    /// written. TFTP needs this - a reader may not advance until its last
    /// fragment is on the wire - and QRTR never does, so the pump knows only
    /// that some frame completes something.
    completes: Option<u64>,
}

pub struct Pump {
    endpoint: Endpoint,
    /// Whole GLINK frames waiting for the peer to accept one, in the order they
    /// were given: the caller's protocol traffic, and the transport's own replies
    /// to what it just read.
    frames: VecDeque<Frame>,
    frame_bytes: usize,
    /// The same channel's second, lower stream: a caller's bulk (firmware file
    /// data) that must never overtake or be interleaved with the first. Kept
    /// apart rather than tagged because the rule is not "some frames are
    /// important" but "one producer yields to the other", which is what both
    /// callers did before this type existed and what their peers expect.
    bulk: VecDeque<Frame>,
    bulk_bytes: usize,
    /// Protocol packets waiting to be framed. The pump never reads them.
    packets: VecDeque<Vec<u8>>,
    packet_bytes: usize,
    /// A read notification has been asked for and the tx side has not moved
    /// since, so the peer has been told once and does not need telling again.
    notified: bool,
    /// The last GLINK header seen, as it arrived: command, channel, value. The
    /// first thing worth knowing when a frame did not turn up.
    pub last_header: Option<(u16, u16, u32)>,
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
            bulk: VecDeque::new(),
            bulk_bytes: 0,
            packets: VecDeque::new(),
            packet_bytes: 0,
            notified: false,
            last_header: None,
            sizes,
            rx: 0,
            tx: 0,
            command: None,
        }
    }

    pub fn state(&self) -> glink::State {
        self.endpoint.state()
    }

    /// The channel itself, for a caller that has bulk of its own to frame on the
    /// same edge. Taking the endpoint rather than a copy of its state is what
    /// keeps one owner of it.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Every frame this pump was given has reached the peer.
    pub fn tx_drained(&self) -> bool {
        self.endpoint.tx_drained()
    }

    /// Whether anything is still owed to the peer. Two producers on one channel
    /// take turns by asking this, which is how the Wi-Fi path keeps its control
    /// replies ahead of firmware data.
    /// Whether the primary stream still owes the peer anything. A bulk producer
    /// asks this and yields: that is the whole priority rule.
    pub fn pending(&self) -> bool {
        !self.frames.is_empty() || !self.packets.is_empty()
    }

    /// Whether either stream owes the peer anything. The question a run asks
    /// before it publishes, not the one a bulk producer asks before it sends.
    pub fn pending_all(&self) -> bool {
        self.pending() || !self.bulk.is_empty()
    }

    /// Everything the peer has been given and every frame we still owe it,
    /// drained. A run is only idle when this is true.
    pub fn ready(&self) -> bool {
        self.endpoint.state() == glink::State::Open
            && self.endpoint.tx_drained()
            && self.frames.is_empty()
            && self.bulk.is_empty()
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
        self.queue_completing(frames, None)
    }

    /// The same, with the last frame marked as completing the caller's work
    /// numbered `completes`. `flush` says so when it is on the wire.
    pub fn queue_completing(&mut self, frames: Vec<Vec<u8>>, completes: Option<u64>) -> Result<()> {
        self.stream(true, frames, completes)
    }

    /// Bulk on the same channel: written only while the primary stream is empty.
    pub fn queue_bulk(&mut self, frames: Vec<Vec<u8>>, completes: Option<u64>) -> Result<()> {
        self.stream(false, frames, completes)
    }

    fn stream(&mut self, primary: bool, frames: Vec<Vec<u8>>, completes: Option<u64>) -> Result<()> {
        use crate::discovery::{BYTES_MAX, FRAME_MAX, QUEUE_MAX};
        let bytes = frames.iter().try_fold(0usize, |a, b| a.checked_add(b.len()).ok_or(Error::Range))?;
        let (len, held) = if primary {
            (self.frames.len(), self.frame_bytes)
        } else {
            (self.bulk.len(), self.bulk_bytes)
        };
        if frames.iter().any(|b| b.is_empty() || b.len() > FRAME_MAX)
            || len + frames.len() > QUEUE_MAX
            || held.checked_add(bytes).is_none_or(|n| n > BYTES_MAX)
        {
            return Err(Error::Range);
        }
        let last = frames.len().saturating_sub(1);
        let queued = frames
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| Frame { bytes, completes: completes.filter(|_| i == last) });
        if primary {
            self.frame_bytes += bytes;
            self.frames.extend(queued);
        } else {
            self.bulk_bytes += bytes;
            self.bulk.extend(queued);
        }
        Ok(())
    }



    /// Ask the peer for room for a packet this large, and queue the request. A
    /// peer that will not say yet is not an error: the caller will ask again
    /// after the next notification.
    pub fn ask_intent(&mut self, bytes: usize) -> Result<()> {
        match self.endpoint.request_intent(bytes) {
            Ok(frame) => self.queue(alloc::vec![frame]),
            Err(Error::Busy) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Frame one protocol packet and queue the result, marking its last frame as
    /// completing `completes`. `false` means the peer has no room: the intent
    /// request has been queued, and the packet stays where it is for the next
    /// caller, in order.
    pub fn frame(&mut self, packet: &[u8], completes: Option<u64>) -> Result<bool> {
        match self.endpoint.send(packet) {
            Ok(frames) => {
                let queued = !frames.is_empty();
                self.queue_bulk(frames, completes.filter(|_| queued))?;
                Ok(queued)
            }
            Err(Error::Busy) => {
                self.ask_intent(packet.len())?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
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
    /// written nothing this time. The numbers of the caller's work that reached
    /// the wire come back in the order they went.
    pub fn flush(&mut self, edge: &mut impl Edge) -> Result<Vec<u64>> {
        let mut completed = Vec::new();
        // Bounded queues: every successful iteration removes one whole frame.
        // The primary stream is written first and completely; bulk starts only
        // once it is empty, so a file transfer can never sit in front of a
        // control reply the peer is waiting for, and never interleaves with one.
        let mut primary = true;
        loop {
            let frame = if primary { self.frames.front() } else { self.bulk.front() };
            let Some(frame) = frame else {
                if primary {
                    primary = false;
                    continue;
                }
                break;
            };
            match edge.write(&frame.bytes) {
                Ok(()) => {
                    self.tx = self.tx.saturating_add(1);
                    let frame = if primary {
                        self.frame_bytes -= self.frames.front().unwrap().bytes.len();
                        self.frames.pop_front().unwrap()
                    } else {
                        self.bulk_bytes -= self.bulk.front().unwrap().bytes.len();
                        self.bulk.pop_front().unwrap()
                    };
                    self.notified = false;
                    completed.extend(frame.completes);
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
        Ok(completed)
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
        self.last_header = Some((header.command, header.channel, header.value));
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
                Ok(Read::Consumed)
            }
            glink::Event::Closed => Err(Error::Uncertain),
            // A grant, a first chunk whose continuation is still on its way, a
            // signal, a frame for another channel: none of it is the caller's
            // protocol, but a frame was taken off the edge, and the caller must
            // not mistake that for a link with nothing in it. What it does next
            // — serve, flush, transmit — is its own order, not the pump's.
            _ => Ok(Read::Consumed),
        }
    }
}
