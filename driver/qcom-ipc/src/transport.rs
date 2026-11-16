//! Nonblocking GLINK FIFO executor. Platform owns mappings, hwlock, IPC and epoch reset.
use crate::{
    Error, Result,
    fifo::Fifo,
    glink::{self, Endpoint, Event, Header},
};
use alloc::{collections::VecDeque, vec::Vec};
const QUEUE_BYTES: usize = 8 * glink::PACKET_LIMIT;
const QUEUE_FRAMES: usize = 128;

pub struct Transport {
    tx: Fifo,
    rx: Fifo,
    endpoint: Endpoint,
    pending: VecDeque<Vec<u8>>,
    pending_bytes: usize,
    read_notified: bool,
}
impl Transport {
    pub fn new(tx: Fifo, rx: Fifo, local_channel: u16) -> Result<Self> {
        Ok(Self {
            tx,
            rx,
            endpoint: Endpoint::new(local_channel)?,
            pending: VecDeque::new(),
            pending_bytes: 0,
            read_notified: false,
        })
    }
    pub fn state(&self) -> glink::State {
        self.endpoint.state()
    }
    fn enqueue(&mut self, frames: Vec<Vec<u8>>) -> Result<()> {
        let bytes = frames.iter().map(Vec::len).sum::<usize>();
        if self.pending.len() + frames.len() > QUEUE_FRAMES || self.pending_bytes + bytes > QUEUE_BYTES {
            return Err(Error::Range);
        }
        self.pending_bytes += bytes;
        self.pending.extend(frames);
        Ok(())
    }
    pub fn begin(&mut self) -> Result<()> {
        let frame = self.endpoint.begin()?;
        self.enqueue(alloc::vec![frame])
    }
    /// Busy means no remote intent was reserved and the caller retains `packet`.
    /// On success ownership is retained in this executor through FIFO backpressure.
    pub fn send_packet(&mut self, packet: &[u8]) -> Result<()> {
        let overhead = packet.len().div_ceil(8192) * 24;
        if self.pending_bytes + packet.len() + overhead > QUEUE_BYTES
            || self.pending.len() + packet.len().div_ceil(8192) > QUEUE_FRAMES
        {
            return Err(Error::Busy);
        }
        let frames = self.endpoint.send(packet)?;
        self.enqueue(frames)
    }
    pub fn request_intent(&mut self, size: usize) -> Result<()> {
        if self.pending.len() == QUEUE_FRAMES || self.pending_bytes + 8 > QUEUE_BYTES {
            return Err(Error::Busy);
        }
        let frame = self.endpoint.request_intent(size)?;
        self.enqueue(alloc::vec![frame])
    }
    fn flush(&mut self, kick: &mut impl FnMut() -> Result<()>) -> Result<()> {
        // Fixed queue length bounds every call; each write is nonblocking.
        while let Some(frame) = self.pending.front() {
            if frame.len() > self.tx.capacity() - 16 {
                return Err(Error::Length);
            }
            match self.tx.write(frame) {
                Ok(()) => {
                    let frame = self.pending.pop_front().unwrap();
                    self.pending_bytes -= frame.len();
                    self.read_notified = false;
                    // Publication already happened; a failed kick must never replay the frame.
                    kick()?;
                }
                Err(Error::Busy) => {
                    if !self.read_notified {
                        self.tx.read_notification()?;
                        self.read_notified = true;
                        kick()?;
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Processes at most one inbound command. Call from a bounded IRQ/poll loop.
    /// Any protocol/mapping/kick error quarantines this executor: do not recreate
    /// it or reset indices without platform proof that the remote epoch stopped.
    pub fn poll(&mut self, kick: &mut impl FnMut() -> Result<()>) -> Result<Option<Event>> {
        self.flush(kick)?;
        let available = self.rx.available()?;
        if available < 8 {
            return Ok(None);
        }
        let mut prefix = self.rx.peek(0, 8)?;
        let header = Header::parse(&prefix)?;
        if header.command == 9 || header.command == 12 {
            if available < 16 {
                return Ok(None);
            }
            prefix = self.rx.peek(0, 16)?;
        }
        let size = glink::wire_size(&prefix)?;
        if size > self.rx.capacity() - 8 {
            return Err(Error::Length);
        }
        if size > available {
            return Ok(None);
        }
        let bytes = self.rx.peek(0, size)?;
        let effects = self.endpoint.receive(&bytes)?;
        self.enqueue(effects.transmit)?;
        self.rx.consume(size)?;
        if effects.event == Event::ReadNotification {
            kick()?;
        }
        self.flush(kick)?;
        Ok(Some(effects.event))
    }
}
