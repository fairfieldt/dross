//! USB CDC-ECM to the OETH capability protocol. Up to `DEPTH` RX and TX transfers in flight, each in its
//! own slot of one buffer, as Linux's usbnet keeps several URBs queued: with one, every frame waited for a
//! complete wake-and-requeue round trip, and the adapter dropped what arrived meanwhile.
//! All DMA backing stays owned until the controller/driver's teardown.
use super::{
    DmaBuffer, Handle, Path, Ring, TRB_CONFIGURE_EP, TRB_NORMAL, Trb, Xhci, code, println, sys,
};
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::Error;
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};
use crate::ecm::{self, Config};
use crate::ecm_pm::{self, Host, Target};

/// Transfers kept in flight on the data endpoints.
const DEPTH: usize = 16;
/// One frame's slot in a pipe's buffer.
const SLOT: usize = 2048;

struct Pipe {
    ring: Ring,
    dci: u8,
    /// `depth` slots of `SLOT` bytes (one for the notification pipe).
    buffer: DmaBuffer,
    depth: usize,
    /// Each queued transfer's completing TRB and buffer slot, oldest first: an endpoint completes in order.
    active: VecDeque<(u64, usize)>,
    next: usize,
}

pub(crate) struct Network {
    slot: u8,
    config: Config,
    channel: Handle,
    rx: Pipe,
    tx: Pipe,
    notify: Pipe,
    received: VecDeque<Vec<u8>>,
    sending: VecDeque<Vec<u8>>,
    link: Link,
    alive: bool,
    paused: bool,
    quiesced: bool,
    resumed_rx: bool,
    resumed_tx: bool,
    resumed_notify: bool,
    stats: Stats,
}

/// Five-second traffic counters and the longest pause between services, logged while there
/// is traffic or a stall.
#[derive(Default)]
struct Stats {
    since: u64,
    last_poll: u64,
    max_gap: u64,
    rx: u64,
    tx: u64,
    dropped_full: u64,
    dropped_length: u64,
}
const REPORT_NS: u64 = 5_000_000_000;
const STALL_NS: u64 = 250_000_000;

fn context(x: &Xhci, slot: u8, endpoint: u8) -> (u8, u64) {
    let Some(c) = x.contexts.get(slot as usize).and_then(|c| c.as_ref()) else {
        return (0, 0);
    };
    let at = endpoint as usize * x.ctx_size;
    (
        c.read32(at) as u8 & 7,
        c.read32(at + 8) as u64 | (c.read32(at + 12) as u64) << 32,
    )
}
struct EndpointHost<'a> {
    x: &'a mut Xhci,
    slot: u8,
}
impl Host for EndpointHost<'_> {
    fn state(&self, endpoint: u8) -> u8 {
        context(self.x, self.slot, endpoint).0
    }
    fn dequeue(&self, endpoint: u8) -> u64 {
        context(self.x, self.slot, endpoint).1
    }
    fn stop(&mut self, endpoint: u8) -> Option<u8> {
        // Cancellation uses Stop Endpoint without Suspend. The network URBs
        // are retired, unlike the input TDs retained by the HCD-level stop.
        self.x
            .try_command(
                [
                    0,
                    0,
                    0,
                    15 << 10 | (endpoint as u32) << 16 | (self.slot as u32) << 24,
                ],
                500,
            )
            .map(|event| code(&event) as u8)
    }
    fn set_dequeue(&mut self, endpoint: u8, dequeue: u64) -> Option<u8> {
        self.x
            .try_command(
                [
                    dequeue as u32,
                    (dequeue >> 32) as u32,
                    0,
                    super::TRB_SET_DEQUEUE << 10
                        | (endpoint as u32) << 16
                        | (self.slot as u32) << 24,
                ],
                500,
            )
            .map(|event| code(&event) as u8)
    }
}

impl Pipe {
    fn new(ring: Ring, dci: u8, buffer: DmaBuffer, depth: usize) -> Self {
        Self { ring, dci, buffer, depth, active: VecDeque::new(), next: 0 }
    }
    fn full(&self) -> bool {
        self.active.len() >= self.depth
    }
    /// The next free slot, which the caller fills and then submits with `submitted`.
    fn take_slot(&mut self) -> (usize, u64) {
        let index = self.next;
        self.next = (self.next + 1) % self.depth;
        (index, self.buffer.iova + (index * SLOT) as u64)
    }
    fn queue(&mut self, x: &Xhci, slot: u8, len: u32) {
        let (index, iova) = self.take_slot();
        let addr = self.ring.push([iova as u32, (iova >> 32) as u32, len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2]);
        self.active.push_back((addr, index));
        x.doorbell(slot, self.dci);
    }
}

impl Xhci {
    pub(crate) fn network_suspend(&mut self) -> Result<(), Error> {
        let Some(mut network) = self.network.take() else {
            return Ok(());
        };
        let result = network.suspend(self);
        self.network = Some(network);
        result
    }
    pub(crate) fn network_resume(&mut self) -> Result<(), Error> {
        let Some(mut network) = self.network.take() else {
            return Ok(());
        };
        let result = network.resume(self);
        self.network = Some(network);
        result
    }
    pub(crate) fn find_ethernet(&mut self, slot: u8, path: Path, speed: u32, configs: u8) -> bool {
        let Some(channel) = self.ethernet else {
            return false;
        };
        if self.network.is_some() {
            return false;
        }
        let buf = self.space.alloc(4096).expect("ECM descriptors");
        for index in 0..configs.min(8) {
            if !self.get_descriptor(slot, 2, index, 9, &buf) {
                continue;
            }
            let b = buf.slice();
            let total = u16::from_le_bytes([b[2], b[3]]);
            if !(9..=4096).contains(&total) || !self.get_descriptor(slot, 2, index, total, &buf) {
                continue;
            }
            let Some(config) = Config::parse(&buf.slice()[..total as usize]) else {
                continue;
            };
            if !self.start_ethernet(slot, path, speed, config, channel, &buf) {
                println!("CDC-ECM slot {slot}: initialization failed");
            }
            return true;
        }
        false
    }

    fn start_ethernet(
        &mut self,
        slot: u8,
        path: Path,
        speed: u32,
        c: Config,
        channel: Handle,
        buf: &DmaBuffer,
    ) -> bool {
        if !self.control(slot, [0, 9, c.value, 0, 0, 0, 0, 0], None) {
            return false;
        }
        let mut language = 0x0409u16;
        if self.control(slot, [0x80, 6, 0, 3, 0, 0, 4, 0], Some(buf)) && buf.slice()[0] >= 4 {
            language = u16::from_le_bytes([buf.slice()[2], buf.slice()[3]]);
        }
        let lang = language.to_le_bytes();
        if !self.control(
            slot,
            [0x80, 6, c.mac_string, 3, lang[0], lang[1], 26, 0],
            Some(buf),
        ) {
            return false;
        }
        let Some(mac) = ecm::mac_string(buf.slice()) else {
            return false;
        };
        if !self.control(slot, [1, 11, c.alternate, 0, c.data, 0, 0, 0], None) {
            return false;
        }

        let input = self.input_context();
        let bulk = (
            (c.output.number, c.output.mps, c.output.burst),
            (c.input.number, c.input.mps, c.input.burst),
        );
        let (out, inp) = self.storage_endpoints(&input, bulk);
        let notify_ring = Ring::new(&mut self.space);
        let notify_dci = c.notify.number * 2 + 1;
        let interval = if speed >= 3 {
            (c.notify.interval.clamp(1, 16) - 1) as u32
        } else {
            (31 - ((c.notify.interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10)
        };
        let context = notify_dci as usize + 1;
        self.ctx_w(&input, context, 0, interval << 16);
        self.ctx_w(
            &input,
            context,
            1,
            3 << 1 | 7 << 3 | (c.notify.mps as u32) << 16,
        );
        self.ctx_w(&input, context, 2, notify_ring.buf.iova as u32 | 1);
        self.ctx_w(&input, context, 3, (notify_ring.buf.iova >> 32) as u32);
        self.ctx_w(&input, context, 4, (c.notify.mps as u32) << 16 | 16);
        self.ctx_w(&input, 0, 1, 1 | 1 << out.1 | 1 << inp.1 | 1 << notify_dci);
        self.ctx_w(
            &input,
            1,
            0,
            path.slot0(speed, out.1.max(inp.1).max(notify_dci)),
        );
        self.ctx_w(&input, 1, 1, path.slot1());
        self.ctx_w(&input, 1, 2, path.slot2());
        if self.command([
            input.iova as u32,
            (input.iova >> 32) as u32,
            0,
            TRB_CONFIGURE_EP << 10 | (slot as u32) << 24,
        ]).is_none() {
            return false;
        }
        let mut n = Network {
            slot,
            config: c,
            channel,
            rx: Pipe::new(inp.0, inp.1, self.space.alloc(DEPTH * SLOT).unwrap(), DEPTH),
            tx: Pipe::new(out.0, out.1, self.space.alloc(DEPTH * SLOT).unwrap(), DEPTH),
            notify: Pipe::new(notify_ring, notify_dci, self.space.alloc(1024).unwrap(), 1),
            received: VecDeque::new(),
            sending: VecDeque::new(),
            link: Link { up: false, mbps: 0 },
            alive: true,
            paused: false,
            quiesced: false,
            resumed_rx: false,
            resumed_tx: false,
            resumed_notify: false,
            stats: Stats::default(),
        };
        n.received.push_back(
            encode(Packet::Info(Info {
                mac,
                mtu: 1500,
                link: n.link,
            }))
            .unwrap(),
        );
        // Firmware handles framing and PHY setup in ECM mode. No checksum/VLAN offloads are requested.
        if !self.control(slot, [0x21, 0x43, 0x0e, 0, c.control, 0, 0, 0], None) {
            // Endpoint contexts are live: retain their backing even if filter setup fails.
            n.fail();
            self.network = Some(n);
            return false;
        }
        n.poll(self);
        self.network = Some(n);
        println!(
            "CDC-ECM slot {slot}: MAC {:02x?}, configuration {}, route {:#x}, speed {speed}",
            mac, c.value, path.route
        );
        true
    }
}

impl Network {
    pub(crate) fn slot(&self) -> u8 {
        self.slot
    }
    /// The adapter left. Its client keeps the channel and sees the link drop; a new adapter sends Info.
    pub(crate) fn unplugged(self) {
        let down = encode(Packet::Link(Link { up: false, mbps: 0 })).unwrap();
        let _ = sys::channel_write(self.channel, &down, &[]);
    }
    pub(crate) fn owns_endpoint(&self, slot: usize, dci: usize) -> bool {
        slot == self.slot as usize
            && [self.rx.dci, self.tx.dci, self.notify.dci].contains(&(dci as u8))
    }
    fn targets(&self) -> [Target; 3] {
        [&self.rx, &self.tx, &self.notify].map(|pipe| Target {
            endpoint: pipe.dci,
            dequeue: pipe.ring.buf.iova + (pipe.ring.idx * 16) as u64 | pipe.ring.cycle as u64,
        })
    }
    fn suspend(&mut self, x: &mut Xhci) -> Result<(), Error> {
        if !self.alive {
            return Err(Error::PeerClosed);
        }
        if self.paused {
            return Err(Error::Busy);
        }
        self.paused = true;
        self.quiesced = false;
        println!(
            "CDC-ECM PM slot {}: cancel RX/TX/notify, channel and DMA retained",
            self.slot
        );
        let targets = self.targets();
        if let Err(failure) = ecm_pm::cancel(&mut EndpointHost { x, slot: self.slot }, &targets) {
            let (state, dequeue) = context(x, self.slot, failure.endpoint);
            println!(
                "CDC-ECM PM slot {} ep{}: {:?} failed, state{} code{:?} dequeue{dequeue:#x}",
                self.slot, failure.endpoint, failure.stage, state, failure.completion
            );
            return Err(
                if failure.completion.is_none()
                    && matches!(failure.stage, ecm_pm::Stage::Stop | ecm_pm::Stage::Dequeue)
                {
                    Error::TimedOut
                } else {
                    Error::Busy
                },
            );
        }
        // Stop/SetDequeue completion proves that none of these buffers can be
        // touched by their old TDs. Consume already-posted network completions
        // before clearing software ownership and submitting any new TD.
        let mut deferred = VecDeque::new();
        while let Some(event) = x.pending.pop_front() {
            if super::trb_type(&event) != super::EV_TRANSFER || !self.event(x, &event) {
                deferred.push_back(event);
            }
        }
        let mut empty = false;
        for _ in 0..super::RING_TRBS {
            let Some(event) = x.poll_event() else {
                empty = true;
                break;
            };
            if super::trb_type(&event) != super::EV_TRANSFER || !self.event(x, &event) {
                deferred.push_back(event);
            }
        }
        if !empty {
            if let Some(event) = x.poll_event() {
                deferred.push_back(event);
            } else {
                empty = true;
            }
        }
        x.pending = deferred;
        if !empty {
            // Bound this drain. A still-producing event source is uncertain;
            // the controller owner will halt/BME-disable without freeing RAM.
            return Err(Error::Busy);
        }
        if !self.alive {
            return Err(Error::PeerClosed);
        }
        let canceled_tx = self.tx.active.len();
        self.rx.active.clear();
        self.tx.active.clear();
        self.notify.active.clear();
        self.quiesced = true;
        for target in targets {
            println!(
                "CDC-ECM PM slot {} ep{}: stopped, dequeue {:#x}",
                self.slot, target.endpoint, target.dequeue
            );
        }
        println!(
            "CDC-ECM PM slot {}: quiesced, canceled_tx={} queued_tx={} queued_rx={}",
            self.slot,
            canceled_tx,
            self.sending.len(),
            self.received.len()
        );
        Ok(())
    }
    fn resume(&mut self, x: &Xhci) -> Result<(), Error> {
        if !self.paused || !self.quiesced || !self.alive {
            return Err(Error::Busy);
        }
        for target in self.targets() {
            let (state, dequeue) = context(x, self.slot, target.endpoint);
            if state != 3 || dequeue & !0xf != target.dequeue & !0xf {
                println!(
                    "CDC-ECM PM slot {} ep{}: resume context mismatch state{state} dequeue{dequeue:#x}, wanted{:#x}",
                    self.slot, target.endpoint, target.dequeue
                );
                return Err(Error::Busy);
            }
        }
        self.resumed_rx = true;
        self.resumed_tx = true;
        self.resumed_notify = true;
        self.paused = false;
        self.quiesced = false;
        self.poll(x);
        if !self.alive {
            self.paused = true;
            return Err(Error::PeerClosed);
        }
        println!(
            "CDC-ECM PM slot {}: fresh RX {} notify {} TX {}, original network channel retained",
            self.slot, self.rx.active.len(), self.notify.active.len(), self.tx.active.len()
        );
        Ok(())
    }
    fn fail(&mut self) {
        if self.alive {
            let _ = sys::close(self.channel);
            self.alive = false;
        }
    }
    pub(crate) fn event(&mut self, x: &Xhci, ev: &Trb) -> bool {
        if (ev[3] >> 24) as u8 != self.slot {
            return false;
        }
        let dci = (ev[3] >> 16 & 31) as u8;
        let at = ev[0] as u64 | (ev[1] as u64) << 32;
        let (state, dequeue) = if matches!(code(ev), 1 | 13) {
            (0, 0)
        } else {
            context(x, self.slot, dci)
        };
        let p = if dci == self.rx.dci {
            &mut self.rx
        } else if dci == self.tx.dci {
            &mut self.tx
        } else if dci == self.notify.dci {
            &mut self.notify
        } else {
            return false;
        };
        if matches!(code(ev), 26..=28) && self.paused {
            println!(
                "CDC-ECM PM slot {} ep{dci}: stop completion code{} state{state} event{at:#x} dequeue{dequeue:#x}",
                self.slot,
                code(ev)
            );
            return true;
        }
        if p.active.front().map(|&(addr, _)| addr) != Some(at) {
            if !matches!(code(ev), 1 | 13) {
                println!(
                    "CDC-ECM slot {} ep{dci}: stale code{} state{state} event{at:#x} active{:?} dequeue{dequeue:#x} paused{}",
                    self.slot,
                    code(ev),
                    p.active.front(),
                    self.paused
                );
            }
            return true;
        }
        let (active, index) = p.active.pop_front().map_or((None, 0), |(addr, index)| (Some(addr), index));
        if !matches!(code(ev), 1 | 13) {
            println!(
                "CDC-ECM slot {} ep{dci}: transfer failed code{} state{state} event{at:#x} active{active:?} dequeue{dequeue:#x} paused{}",
                self.slot,
                code(ev),
                self.paused
            );
            self.fail();
            return true;
        }
        if !self.alive {
            return true;
        }
        if dci == self.rx.dci {
            if let Some(len) = SLOT.checked_sub((ev[2] & 0xff_ffff) as usize) {
                if !(14..=1514).contains(&len) {
                    self.stats.dropped_length += 1;
                } else if self.received.len() >= 32 {
                    self.stats.dropped_full += 1;
                }
                if (14..=1514).contains(&len) && self.received.len() < 32 {
                    self.stats.rx += 1;
                    if self.resumed_rx {
                        println!(
                            "CDC-ECM PM slot {}: first RX after resume, {len} bytes",
                            self.slot
                        );
                        self.resumed_rx = false;
                    }
                    self.received
                        .push_back(encode(Packet::Frame(&self.rx.buffer.slice()[index * SLOT..][..len])).unwrap());
                }
            }
        } else if dci == self.notify.dci {
            let Some(got) = (self.config.notify.mps as usize)
                .max(16)
                .checked_sub((ev[2] & 0xff_ffff) as usize)
            else {
                self.fail();
                return true;
            };
            let b = &self.notify.buffer.slice()[index * SLOT..][..got];
            let interface = b
                .get(4..6)
                .map(|b| u16::from_le_bytes(b.try_into().unwrap()));
            // Both interfaces belong to the same CDC function; QEMU names the data interface here.
            if b.len() >= 8
                && b[0] == 0xa1
                && matches!(interface, Some(i) if i == self.config.control as u16 || i == self.config.data as u16)
            {
                if self.resumed_notify {
                    println!(
                        "CDC-ECM PM slot {}: first CDC notification after resume, {} bytes",
                        self.slot,
                        b.len()
                    );
                    self.resumed_notify = false;
                }
                if b[1] == 0 && b[2] <= 1 {
                    self.link.up = b[2] != 0;
                } else if b[1] == 0x2a && b.len() >= 16 {
                    self.link.mbps = u32::from_le_bytes(b[8..12].try_into().unwrap()) / 1_000_000;
                }
                if self.received.len() < 32 {
                    self.received
                        .push_back(encode(Packet::Link(self.link)).unwrap());
                }
            }
        } else if dci == self.tx.dci && self.resumed_tx {
            println!(
                "CDC-ECM PM slot {}: first TX completion after resume",
                self.slot
            );
            self.resumed_tx = false;
        }
        self.poll(x);
        true
    }

    pub(crate) fn poll(&mut self, x: &Xhci) {
        if !self.alive || self.paused {
            return;
        }
        self.report(sys::clock());
        while let Some(packet) = self.received.front() {
            match sys::channel_write(self.channel, packet, &[]) {
                Ok(()) => {
                    self.received.pop_front();
                }
                Err(dross_rt::Error::ShouldWait) => break,
                Err(_) => {
                    self.fail();
                    return;
                }
            }
        }
        let mut bytes = [0u8; MAX_PACKET];
        let mut handles = [Handle(0); 64];
        for _ in 0..32 {
            if self.sending.len() == 32 {
                break;
            }
            match sys::channel_read(self.channel, &mut bytes, &mut handles, 0) {
                Ok((n, nh)) => {
                    for h in &handles[..nh] {
                        let _ = sys::close(*h);
                    }
                    if nh != 0 {
                        self.fail();
                        return;
                    }
                    if let Ok(Packet::Frame(frame)) = decode(&bytes[..n]) {
                        self.sending.push_back(frame.to_vec());
                    } else {
                        self.fail();
                        return;
                    }
                }
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => break,
                Err(_) => {
                    self.fail();
                    return;
                }
            }
        }
        // Every queued receive can complete into `received`, which holds 32 frames for netd.
        while !self.rx.full() && self.received.len() + self.rx.active.len() < 32 {
            self.rx.queue(x, self.slot, SLOT as u32);
        }
        if self.notify.active.is_empty() && self.received.len() < 32 {
            self.notify
                .queue(x, self.slot, (self.config.notify.mps as u32).max(16));
        }
        let mut sent = false;
        while !self.tx.full() {
            let Some(mut frame) = self.sending.pop_front() else { break };
            {
                frame.resize(frame.len().max(60), 0);
                let (index, iova) = self.tx.take_slot();
                self.tx.buffer.slice()[index * SLOT..][..frame.len()].copy_from_slice(&frame);
                let zlp = frame.len().is_multiple_of(self.config.output.mps as usize);
                // A zero-length packet is its own TD. Chaining it into the data TD does not send a ZLP.
                let at = self.tx.ring.push([
                    iova as u32,
                    (iova >> 32) as u32,
                    frame.len() as u32,
                    TRB_NORMAL << 10 | if zlp { 0 } else { 1 << 5 },
                ]);
                let done = if zlp { self.tx.ring.push([0, 0, 0, TRB_NORMAL << 10 | 1 << 5]) } else { at };
                self.tx.active.push_back((done, index));
                self.stats.tx += 1;
                sent = true;
            }
        }
        if sent { x.doorbell(self.slot, self.tx.dci); }
    }

    fn report(&mut self, now: u64) {
        let s = &mut self.stats;
        if s.since == 0 {
            (s.since, s.last_poll) = (now, now);
        }
        let gap = now.saturating_sub(s.last_poll);
        s.last_poll = now;
        s.max_gap = s.max_gap.max(gap);
        if gap > STALL_NS {
            println!("CDC-ECM slot {}: not serviced for {} ms", self.slot, gap / 1_000_000);
        }
        if now.saturating_sub(s.since) >= REPORT_NS {
            if s.rx + s.tx + s.dropped_full + s.dropped_length != 0 {
                println!(
                    "CDC-ECM slot {}: {} ms: rx {} tx {} dropped full {} length {} max-gap {} ms",
                    self.slot, now.saturating_sub(s.since) / 1_000_000, s.rx, s.tx,
                    s.dropped_full, s.dropped_length, s.max_gap / 1_000_000
                );
            }
            *s = Stats { since: now, last_poll: now, ..Stats::default() };
        }
    }
}
