//! A send queue and an H4 receiver over a [`Port`], with in-band sleep applied to every packet.
//!
//! This is `hci_qca.c`'s `txq`, `tx_wait_q`, `qca_enqueue` and `qca_recv` without threads.
//! Packets and sleep bytes are queued whole and leave in queue order, so a sleep byte never
//! lands inside a packet. While in-band sleep is disabled (start-up, as `QCA_IBS_DISABLED`)
//! packets go straight to the queue; the controller's wake indications are still answered,
//! as Linux answers them.
//!
//! After start-up, [`Link::send`] and [`Link::recv`] are the whole transport a host stack needs
//! (`driver/bt-host`'s `handle_packet` and `poll_transmit`): packets without their H4 type byte,
//! in and out, with in-band sleep handled inside. Nothing else on the link is for the host.

use alloc::vec::Vec;

use crate::h4::{self, IbsByte, Item, PacketType, Receiver};
use crate::ibs::Ibs;
use crate::port::Port;

/// Bytes the send queue and the hold queue can each take.
pub const QUEUE_CAPACITY: usize = 2048;
/// Send-queue bytes packets may not use, so sleep bytes always fit.
const SLEEP_RESERVE: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkError<E> {
    Port(E),
    /// No room in the send or hold queue; poll and try again.
    QueueFull,
    Frame(h4::FrameError),
}

struct Queue {
    buf: [u8; QUEUE_CAPACITY],
    head: usize,
    len: usize,
}

impl Queue {
    const fn new() -> Self {
        Self { buf: [0; QUEUE_CAPACITY], head: 0, len: 0 }
    }

    fn room(&self) -> usize {
        QUEUE_CAPACITY - self.len
    }

    fn push(&mut self, bytes: &[u8]) {
        assert!(bytes.len() <= self.room());
        for &b in bytes {
            self.buf[(self.head + self.len) % QUEUE_CAPACITY] = b;
            self.len += 1;
        }
    }

    /// Contiguous bytes at the front.
    fn front(&self) -> &[u8] {
        let end = (self.head + self.len).min(QUEUE_CAPACITY);
        &self.buf[self.head..end]
    }

    fn consume(&mut self, n: usize) {
        self.head = (self.head + n) % QUEUE_CAPACITY;
        self.len -= n;
        if self.len == 0 {
            self.head = 0;
        }
    }

    fn pop(&mut self) -> Option<u8> {
        (self.len > 0).then(|| {
            let b = self.buf[self.head];
            self.consume(1);
            b
        })
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stats {
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub packets_received: u32,
    /// Times the receiver skipped junk (Linux: "Frame reassembly failed"): a byte that was no
    /// packet type or sleep byte, a header no real packet has, or an unfinished packet dropped.
    pub framing_errors: u32,
    /// Bytes skipped as junk.
    pub skipped: u64,
}

/// A received packet, without its type byte.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Packet<'a> {
    pub kind: PacketType,
    pub bytes: &'a [u8],
}

pub struct Link<P> {
    port: P,
    rx: Receiver,
    ibs: Ibs,
    ibs_enabled: bool,
    txq: Queue,
    waitq: Queue,
    releasing: bool,
    input: [u8; 64],
    input_pos: usize,
    input_len: usize,
    stats: Stats,
}

impl<P: Port> Link<P> {
    /// In-band sleep disabled, both sides assumed asleep.
    pub fn new(port: P) -> Self {
        Self {
            port,
            rx: Receiver::new(),
            ibs: Ibs::new(),
            ibs_enabled: false,
            txq: Queue::new(),
            waitq: Queue::new(),
            releasing: false,
            input: [0; 64],
            input_pos: 0,
            input_len: 0,
            stats: Stats::default(),
        }
    }

    pub fn port(&mut self) -> &mut P {
        &mut self.port
    }

    pub fn into_port(self) -> P {
        self.port
    }

    pub fn ibs(&self) -> &Ibs {
        &self.ibs
    }

    pub fn ibs_enabled(&self) -> bool {
        self.ibs_enabled
    }

    /// Start or stop applying in-band sleep to packets (`QCA_IBS_DISABLED` cleared or set).
    pub fn set_ibs(&mut self, enabled: bool) {
        self.ibs_enabled = enabled;
    }

    pub fn stats(&self) -> Stats {
        Stats { framing_errors: self.rx.drops(), skipped: self.rx.skipped(), ..self.stats }
    }

    /// Start-up receive rules ([`Receiver::set_strict`]): events only, junk skipped strictly.
    pub fn set_strict(&mut self, strict: bool) {
        self.rx.set_strict(strict);
    }

    /// Why the receiver last skipped bytes.
    pub fn last_drop(&self) -> Option<h4::RxError> {
        self.rx.last_drop()
    }

    /// Drop an unfinished packet, counted as skipped; bytes read but not yet examined are kept.
    /// Returns the bytes dropped.
    pub fn drop_partial(&mut self) -> usize {
        self.rx.drop_partial()
    }

    /// Nothing queued or held.
    pub fn idle(&self) -> bool {
        self.txq.len == 0 && self.waitq.len == 0
    }

    /// Drop queued, held and partly received data (`qca_flush`, or a port reopen).
    pub fn flush(&mut self) {
        self.txq.clear();
        self.waitq.clear();
        self.releasing = false;
        self.rx.reset();
        self.input_pos = 0;
        self.input_len = 0;
    }

    /// Drop partly received data and what the port holds now, as a port reopen does. Reads at
    /// most 64 times; returns the number of bytes dropped from the port.
    pub fn discard_input(&mut self) -> Result<usize, LinkError<P::Error>> {
        self.rx.reset();
        self.input_pos = 0;
        self.input_len = 0;
        let mut dropped = 0;
        for _ in 0..64 {
            let n = self.port.recv(&mut self.input).map_err(LinkError::Port)?;
            if n == 0 {
                break;
            }
            dropped += n;
        }
        Ok(dropped)
    }

    /// Earliest time an in-band sleep timer fires.
    pub fn deadline(&self) -> Option<u64> {
        self.ibs.deadline()
    }

    /// Queue bytes as they are, bypassing in-band sleep: power pulses and the baud command.
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), LinkError<P::Error>> {
        if bytes.len() > self.txq.room() {
            return Err(LinkError::QueueFull);
        }
        self.txq.push(bytes);
        self.pump()
    }

    /// Queue an HCI command.
    pub fn send_command(&mut self, opcode: u16, params: &[u8]) -> Result<(), LinkError<P::Error>> {
        let mut frame = [0; 4 + 255];
        let n = h4::command(opcode, params, &mut frame).map_err(LinkError::Frame)?;
        self.send_frame(&frame[..n])
    }

    /// Queue a packet of `kind` (without its type byte).
    pub fn send_packet(&mut self, kind: PacketType, packet: &[u8]) -> Result<(), LinkError<P::Error>> {
        h4::check(kind, packet).map_err(LinkError::Frame)?;
        // Room for the type byte and a wake byte in either queue.
        if packet.len() + 2 + SLEEP_RESERVE > self.txq.room().min(self.waitq.room()) {
            return Err(LinkError::QueueFull);
        }
        self.enqueue(&[kind.byte()], packet)
    }

    /// Transport for the host stack, after start-up: queue one packet of `kind`, given without
    /// its H4 type byte, which the link adds. Never waits: [`LinkError::QueueFull`] means poll
    /// with [`Link::recv`] and offer the same packet again. In-band sleep wakes the controller
    /// first when it is on.
    pub fn send(&mut self, kind: PacketType, packet: &[u8]) -> Result<(), LinkError<P::Error>> {
        self.send_packet(kind, packet)
    }

    /// Transport for the host stack, after start-up: one [`Link::poll`] step, returning the next
    /// whole packet with its type and without its H4 type byte. Sleep bytes never come out of
    /// here. `None` when no whole packet has arrived; never waits.
    pub fn recv(&mut self) -> Result<Option<(PacketType, Vec<u8>)>, LinkError<P::Error>> {
        Ok(self.poll()?.map(|p| (p.kind, p.bytes.to_vec())))
    }

    /// Hand queued bytes to the port without reading.
    pub fn transmit(&mut self) -> Result<(), LinkError<P::Error>> {
        self.pump()
    }

    fn send_frame(&mut self, frame: &[u8]) -> Result<(), LinkError<P::Error>> {
        if frame.len() + 1 + SLEEP_RESERVE > self.txq.room().min(self.waitq.room()) {
            return Err(LinkError::QueueFull);
        }
        self.enqueue(&[], frame)
    }

    /// `qca_enqueue`: the frame is `head` followed by `body`.
    fn enqueue(&mut self, head: &[u8], body: &[u8]) -> Result<(), LinkError<P::Error>> {
        if !self.ibs_enabled {
            self.txq.push(head);
            self.txq.push(body);
            return self.pump();
        }
        let now = self.port.now_ms();
        let e = self.ibs.enqueue(now);
        if let Some(b) = e.ibs {
            self.txq.push(&[b]);
        }
        // Packets never overtake held ones.
        let direct = e.send_now && !self.releasing && self.waitq.len == 0;
        let q = if direct { &mut self.txq } else { &mut self.waitq };
        q.push(head);
        q.push(body);
        self.pump()
    }

    /// Move held packets behind what is queued, all at once so nothing can come between them.
    fn try_release(&mut self) {
        if self.releasing && self.waitq.len <= self.txq.room() {
            while let Some(b) = self.waitq.pop() {
                self.txq.push(&[b]);
            }
            self.releasing = false;
        }
    }

    /// Hand queued bytes to the port until it takes no more.
    fn pump(&mut self) -> Result<(), LinkError<P::Error>> {
        self.try_release();
        while self.txq.len > 0 {
            let n = self.port.send(self.txq.front()).map_err(LinkError::Port)?;
            if n == 0 {
                break;
            }
            self.txq.consume(n);
            self.stats.bytes_sent += n as u64;
            self.try_release();
        }
        Ok(())
    }

    fn sleep_byte(&mut self, byte: IbsByte, now: u64) -> Result<(), LinkError<P::Error>> {
        let r = self.ibs.received(byte, now);
        if let Some(b) = r.reply {
            if self.txq.room() == 0 {
                return Err(LinkError::QueueFull);
            }
            self.txq.push(&[b]);
        }
        if r.release {
            self.releasing = true;
        }
        Ok(())
    }

    /// Run timers, send what is queued, read what has arrived. Returns the next whole packet,
    /// if any; sleep bytes are handled here. Bounded: one port read per call.
    pub fn poll(&mut self) -> Result<Option<Packet<'_>>, LinkError<P::Error>> {
        let now = self.port.now_ms();
        // A timer only fires when its byte can be queued; otherwise it fires on a later poll.
        if self.txq.room() > 0
            && let Some(b) = self.ibs.poll(now)
        {
            self.txq.push(&[b]);
        }
        self.pump()?;
        let mut read = false;
        loop {
            // Items the held bytes complete first (skipping junk can leave more than one).
            let item = match self.rx.next_item() {
                Some(item) => item,
                None => {
                    if self.input_pos == self.input_len {
                        if read {
                            break;
                        }
                        read = true;
                        self.input_len = self.port.recv(&mut self.input).map_err(LinkError::Port)?;
                        self.input_pos = 0;
                        self.stats.bytes_received += self.input_len as u64;
                        if self.input_len == 0 {
                            break;
                        }
                    }
                    let byte = self.input[self.input_pos];
                    self.input_pos += 1;
                    match self.rx.push(byte) {
                        Some(item) => item,
                        None => continue,
                    }
                }
            };
            match item {
                Item::Ibs(b) => {
                    self.sleep_byte(b, now)?;
                    self.pump()?;
                }
                Item::Packet(kind) => {
                    self.stats.packets_received += 1;
                    self.pump()?;
                    return Ok(Some(Packet { kind, bytes: self.rx.packet() }));
                }
            }
        }
        self.pump()?;
        Ok(None)
    }
}
