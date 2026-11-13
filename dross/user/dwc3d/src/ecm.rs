//! The CDC-ECM data path: a bulk endpoint each way and an interrupt endpoint for link notifications.
//!
//! A frame ends with a short packet. One whose length is a multiple of 512 needs a zero-length packet after it, which this
//! sends as a TRB of its own. A host does the same, except Linux's `usbnet`, which pads such a frame by a byte instead. That
//! byte stays: an extra trailing byte is harmless to IP, and removing it would break a real 1025-byte frame, which looks the same.
use crate::controller::Controller;
use crate::descriptors::{BULK_PACKET, NOTIFY_INTERVAL, NOTIFY_PACKET, Ports, ports};
use crate::regs::{STATUS_BUSERR, TYPE_BULK, TYPE_INTERRUPT};
use crate::trb::{CSP, IOC, NORMAL, Ring};
use crate::{Bus, Error, layout};
use dma_memory::DmaMemory;

const SHORTEST_FRAME: usize = 14;
const LONGEST_FRAME: usize = oscar_ethernet::MAX_FRAME;
const NETWORK_CONNECTION: u8 = 0x00;
const SPEED_CHANGE: u8 = 0x2a;
/// CDC's speeds are bits per second.
const LINE_RATE: u32 = 480_000_000;

/// One endpoint's ring, and the completions events have reported that the TRBs haven't yet been read for.
struct Stream {
    ep: u8,
    ring: Ring,
    resource: u32,
    active: bool,
    halted: bool,
    /// Slots the controller has finished, oldest first from the ring's dequeue point.
    finished: usize,
    /// Which slots finished with a bus error, by slot index.
    failed: u32,
    pending_update: bool,
}

struct Finished {
    index: usize,
    remaining: u32,
    failed: bool,
}

impl Stream {
    const fn new(ep: u8, base: usize, slots: usize) -> Stream {
        Stream {
            ep,
            ring: Ring::new(base, slots),
            resource: 0,
            active: false,
            halted: false,
            finished: 0,
            failed: 0,
            pending_update: false,
        }
    }
    fn start<B: Bus, D: DmaMemory>(
        &mut self,
        hw: &mut Controller<B>,
        dma: &D,
        kind: u32,
        packet: u32,
        interval: u8,
    ) -> Result<(), Error> {
        self.ring.reset(dma);
        (self.finished, self.failed, self.pending_update, self.halted) = (0, 0, false, false);
        self.resource = hw.enable_endpoint(self.ep, kind, packet, interval, self.ring.start_address(dma))?;
        self.active = true;
        Ok(())
    }
    fn stop<B: Bus>(&mut self, hw: &mut Controller<B>) -> Result<(), Error> {
        if !self.active {
            return Ok(());
        }
        hw.disable(self.ep);
        hw.end_transfer(self.ep, self.resource);
        if self.halted {
            hw.clear_stall(self.ep)?;
        }
        (self.active, self.halted) = (false, false);
        Ok(())
    }
    /// Restarts the transfer after a host's Clear Feature(Halt), which also resets the data toggle. What was queued is lost,
    /// which TCP will notice.
    fn restart<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D) -> Result<(), Error> {
        hw.end_transfer(self.ep, self.resource);
        hw.clear_stall(self.ep)?;
        self.ring.reset(dma);
        (self.finished, self.failed, self.pending_update, self.halted) = (0, 0, false, false);
        self.resource = hw.start_transfer(self.ep, self.ring.start_address(dma))?;
        Ok(())
    }
    fn completed(&mut self, status: u8) {
        if self.finished >= self.ring.busy() {
            return;
        }
        if status & STATUS_BUSERR != 0 {
            self.failed |= 1 << (self.ring.oldest_index() + self.finished) % self.ring.slots();
        }
        self.finished += 1;
    }
    /// Takes the oldest finished slot off the ring. An event for a TRB the controller still owns is left over from before an End
    /// Transfer and is ignored, as Linux ignores it. Unless it reports a bus error: that may have stopped the write-back.
    fn pop<D: DmaMemory>(&mut self, dma: &D) -> Option<Finished> {
        while self.finished > 0 {
            self.finished -= 1;
            let index = self.ring.oldest_index();
            let failed = self.failed & 1 << index != 0;
            self.failed &= !(1 << index);
            let trb = self.ring.oldest(dma).unwrap();
            if trb.owned_by_device() {
                if !failed {
                    continue;
                }
                self.ring.disown_oldest(dma, trb);
            }
            self.ring.pop();
            return Some(Finished { index, remaining: trb.remaining(), failed });
        }
        None
    }
    fn commit<B: Bus>(&mut self, hw: &mut Controller<B>) {
        if self.pending_update && self.active {
            hw.update_transfer(self.ep, self.resource);
        }
        self.pending_update = false;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub received: u64,
    /// Frames handed to the controller.
    pub sent: u64,
    /// Frames from the host that were too short, too long or lost to a bus error.
    pub receive_errors: u64,
    /// TRBs for the host lost to a bus error or to a host resetting the endpoint.
    pub send_errors: u64,
}

/// One function's bulk and notification endpoints, in the k-th function's area of the DMA region.
pub struct Ecm {
    /// ACM: a byte stream with no frames and no notifications.
    serial: bool,
    ports: Ports,
    area: usize,
    rx: Stream,
    tx: Stream,
    notify: Stream,
    /// A frame overran its buffer, so everything up to its end is a piece of it.
    discarding: bool,
    /// Notifications not yet given to the controller, the next one first.
    notifications: [Option<u8>; 2],
    pub counters: Counters,
}


impl Ecm {
    /// The k-th function of the configuration.
    pub const fn new(serial: bool, k: usize) -> Ecm {
        let ports = ports(k);
        let area = layout::area(k);
        Ecm {
            serial,
            ports,
            area,
            rx: Stream::new(ports.bulk_out, area + layout::RX_RING, layout::RX_SLOTS),
            tx: Stream::new(ports.bulk_in, area + layout::TX_RING, layout::TX_SLOTS),
            notify: Stream::new(ports.notify, area + layout::NOTIFY_RING, layout::NOTIFY_SLOTS),
            discarding: false,
            notifications: [None; 2],
            counters: Counters { received: 0, sent: 0, receive_errors: 0, send_errors: 0 },
        }
    }

    fn receive_buffer(&self, index: usize) -> usize {
        self.area + layout::RX_DATA + index * layout::FRAME_BUFFER
    }
    fn send_buffer(&self, index: usize) -> usize {
        self.area + layout::TX_DATA + index * layout::FRAME_BUFFER
    }

    /// Whether this physical endpoint is one of this function's.
    pub fn owns(&self, ep: u8) -> bool {
        [self.ports.bulk_out, self.ports.bulk_in, self.ports.notify].contains(&ep)
    }

    pub fn ports(&self) -> Ports {
        self.ports
    }

    /// Runs when the configuration is set.
    pub fn enable_notify<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D) -> Result<(), Error> {
        self.notifications = [None; 2];
        self.notify.start(hw, dma, TYPE_INTERRUPT, NOTIFY_PACKET, NOTIFY_INTERVAL)
    }

    /// Alternate setting 1: the bulk endpoints start, every receive buffer is offered, and the host hears the link is up. A forum
    /// report says a Mac shows the adapter as not connected without that notification.
    pub fn open<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D) -> Result<(), Error> {
        self.rx.start(hw, dma, TYPE_BULK, BULK_PACKET, 0)?;
        self.tx.start(hw, dma, TYPE_BULK, BULK_PACKET, 0)?;
        self.discarding = false;
        while self.rx.ring.free() > 0 {
            self.offer_receive_buffer(dma);
        }
        self.rx.commit(hw);
        if !self.serial {
            self.notifications = [Some(NETWORK_CONNECTION), Some(SPEED_CHANGE)];
            self.send_notification(hw, dma);
        }
        Ok(())
    }

    /// Back to alternate setting 0, or gone.
    pub fn close<B: Bus>(&mut self, hw: &mut Controller<B>) -> Result<(), Error> {
        self.rx.stop(hw)?;
        self.tx.stop(hw)
    }

    pub fn disable_all<B: Bus>(&mut self, hw: &mut Controller<B>) -> Result<(), Error> {
        self.close(hw)?;
        self.notifications = [None; 2];
        self.notify.stop(hw)
    }

    /// Transfers to the host it hasn't taken yet.
    pub fn send_backlog(&self) -> usize {
        self.tx.ring.busy()
    }

    pub fn is_open(&self) -> bool {
        self.rx.active
    }

    fn offer_receive_buffer<D: DmaMemory>(&mut self, dma: &D) {
        let pointer = dma.device_address() + self.receive_buffer(self.rx.ring.next_index()) as u64;
        self.rx.ring.push(dma, pointer, layout::FRAME_BUFFER as u32, NORMAL | CSP | IOC);
        self.rx.pending_update = true;
    }

    fn send_notification<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D) {
        if !self.notify.active || self.notify.ring.busy() > 0 {
            return;
        }
        let Some(kind) = self.notifications[0] else { return };
        self.notifications = [self.notifications[1], None];
        let mut bytes = [0; NOTIFY_PACKET as usize];
        bytes[0] = 0xa1;
        bytes[1] = kind;
        bytes[4..6].copy_from_slice(&self.ports.control_interface.to_le_bytes());
        let length = match kind {
            NETWORK_CONNECTION => {
                bytes[2] = 1;
                8
            }
            _ => {
                bytes[6] = 8;
                bytes[8..12].copy_from_slice(&LINE_RATE.to_le_bytes());
                bytes[12..16].copy_from_slice(&LINE_RATE.to_le_bytes());
                16
            }
        };
        let at = self.area + layout::NOTIFY_DATA;
        dma.write(at, &bytes[..length]);
        dma.flush(at, length);
        let pointer = dma.device_address() + at as u64;
        self.notify.ring.push(dma, pointer, length as u32, NORMAL | IOC);
        self.notify.pending_update = true;
        self.notify.commit(hw);
    }

    /// An endpoint event for one of the three data endpoints.
    pub fn on_event<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D, ep: u8, status: u8) -> Result<(), Error> {
        match ep {
            _ if ep == self.ports.bulk_out => self.rx.completed(status),
            _ if ep == self.ports.bulk_in => self.tx.completed(status),
            _ if ep == self.ports.notify => {
                self.notify.completed(status);
                while self.notify.pop(dma).is_some() {}
                self.send_notification(hw, dma);
            }
            _ => {}
        }
        Ok(())
    }

    /// Gives back the buffers of frames the host has taken.
    pub fn reclaim_sent<D: DmaMemory>(&mut self, dma: &D) {
        while let Some(finished) = self.tx.pop(dma) {
            self.counters.send_errors += finished.failed as u64;
        }
    }

    /// Whether a frame of this length fits on the ring now.
    fn slots_for(length: usize) -> usize {
        if length % BULK_PACKET as usize == 0 { 2 } else { 1 }
    }

    pub fn can_send(&self, length: usize) -> bool {
        self.tx.active && !self.tx.halted && self.tx.ring.free() >= Self::slots_for(length)
    }

    /// Queues one frame. The caller has checked `can_send`, and calls `commit` once it has queued what it has.
    pub fn send<D: DmaMemory>(&mut self, dma: &D, frame: &[u8]) {
        let index = self.tx.ring.next_index();
        let buffer = self.send_buffer(index);
        let pointer = dma.device_address() + buffer as u64;
        dma.write(buffer, frame);
        dma.flush(buffer, frame.len());
        self.tx.ring.push(dma, pointer, frame.len() as u32, NORMAL | IOC);
        if frame.len() % BULK_PACKET as usize == 0 {
            self.tx.ring.push(dma, pointer, 0, NORMAL | IOC);
        }
        self.tx.pending_update = true;
        self.counters.sent += 1;
    }

    pub fn commit<B: Bus>(&mut self, hw: &mut Controller<B>) {
        self.rx.commit(hw);
        self.tx.commit(hw);
    }

    /// Takes the next finished receive buffer and offers it again. `Ok(None)` means none has finished; a frame that doesn't
    /// qualify is counted and leaves `out` empty, so the caller should call again. The caller stops calling when it has no
    /// room, which leaves buffers unoffered and makes the controller NAK the host.
    pub fn receive<D: DmaMemory>(&mut self, dma: &D, out: &mut alloc::vec::Vec<u8>) -> Option<()> {
        out.clear();
        // What finished before the interface closed goes with it, so netd sees no frame after the link goes down.
        if !self.rx.active {
            return None;
        }
        let finished = self.rx.pop(dma)?;
        let length = layout::FRAME_BUFFER - finished.remaining as usize;
        if self.serial {
            // Bytes, not frames: a full buffer just means more follow.
            if length != 0 && !finished.failed {
                let buffer = self.receive_buffer(finished.index);
                dma.invalidate(buffer, length);
                out.resize(length, 0);
                dma.read(buffer, out);
                self.counters.received += 1;
            } else if finished.failed {
                self.counters.receive_errors += 1;
            }
            self.offer_receive_buffer(dma);
            return Some(());
        }
        // A full buffer has no short packet to end it, so the frame goes on into the next.
        let filled = finished.remaining == 0;
        let piece = core::mem::replace(&mut self.discarding, filled);
        if !piece && !filled && !finished.failed && (SHORTEST_FRAME..=LONGEST_FRAME).contains(&length) {
            let buffer = self.receive_buffer(finished.index);
            dma.invalidate(buffer, length);
            out.resize(length, 0);
            dma.read(buffer, out);
            self.counters.received += 1;
        } else if length != 0 || finished.failed {
            self.counters.receive_errors += 1;
        }
        self.offer_receive_buffer(dma);
        Some(())
    }

    fn stream(&mut self, ep: u8) -> Option<&mut Stream> {
        match ep {
            _ if ep == self.ports.bulk_out && self.rx.active => Some(&mut self.rx),
            _ if ep == self.ports.bulk_in && self.tx.active => Some(&mut self.tx),
            _ if ep == self.ports.notify && self.notify.active => Some(&mut self.notify),
            _ => None,
        }
    }

    /// None if the endpoint isn't enabled in this configuration and setting.
    pub fn halted(&mut self, ep: u8) -> Option<bool> {
        self.stream(ep).map(|stream| stream.halted)
    }

    pub fn set_halt<B: Bus>(&mut self, hw: &mut Controller<B>, ep: u8) -> Result<bool, Error> {
        let Some(stream) = self.stream(ep) else { return Ok(false) };
        hw.set_stall(ep)?;
        stream.halted = true;
        Ok(true)
    }

    /// A host's Clear Feature(Halt), which it may send to an endpoint that isn't halted just to reset the toggle.
    pub fn clear_halt<B: Bus, D: DmaMemory>(&mut self, hw: &mut Controller<B>, dma: &D, ep: u8) -> Result<bool, Error> {
        let Some(stream) = self.stream(ep) else { return Ok(false) };
        let lost = stream.ring.busy();
        stream.restart(hw, dma)?;
        match ep {
            _ if ep == self.ports.bulk_out => {
                self.discarding = false;
                while self.rx.ring.free() > 0 {
                    self.offer_receive_buffer(dma);
                }
                self.rx.commit(hw);
            }
            _ if ep == self.ports.bulk_in => self.counters.send_errors += lost as u64,
            _ => self.send_notification(hw, dma),
        }
        Ok(true)
    }
}

impl Default for Ecm {
    fn default() -> Ecm {
        Ecm::new(false, 0)
    }
}
