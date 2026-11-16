//! One GLINK link's pair of SMEM FIFOs, as the link's owner reaches them through its SMEM window: the
//! descriptor (item 478: TX tail and head, RX tail and head), our TX FIFO (item 479) and the remote's RX FIFO
//! (item 480). Linux v6.12 `qcom_glink_smem.c`. This is the kernel's former `qcom_mss_smem::Glink` over a
//! [`Window`] instead of a kernel mapping, so it runs in the modem service.
//!
//! The kernel allocates 478 and 479 (it holds the SMEM hardware lock); the caller passes the items it got. 480 is
//! the modem's, found without the lock once the modem has allocated it. Every write publishes the head and rings
//! the doorbell; a failure in the middle leaves the edge `Uncertain` for good, as a half-published frame can't be
//! taken back. A new run of the owner resumes the edge with the indices the last run handed over
//! ([`FifoEdge::resume`]), and only if the descriptor still says the same.
use crate::{
    Error, Result,
    edge::Edge,
    glink_edge::{Descriptor, Indices},
    smem::{Item, Partition},
    smem_owner::Epoch,
    window::{self, Doorbell, Window},
};
use alloc::{vec, vec::Vec};

pub const FIFO_BYTES: u32 = 16384;
pub const DESCRIPTOR_ITEM: u16 = 478;
pub const TX_ITEM: u16 = 479;
pub const RX_ITEM: u16 = 480;
/// Kept free in the TX FIFO by data frames, so a READ_NOTIF (8 bytes) can always be written; Linux keeps the same.
const DATA_RESERVE: usize = 16;
const NOTIFY_RESERVE: usize = 8;
const READ_NOTIFY: [u8; 8] = [13, 0, 0, 0, 0, 0, 0, 0];

/// What a new run needs to take the edge over: where the items are and the two indices this side owns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resume {
    pub descriptor: Item,
    pub tx: Item,
    pub rx: Option<Item>,
    pub head: u32,
    pub tail: u32,
}

pub struct FifoEdge<W: Window, D: Doorbell> {
    window: W,
    doorbell: D,
    epoch: Epoch,
    part: Partition,
    desc: Item,
    tx: Item,
    rx: Option<Item>,
    head: u32,
    tail: u32,
    uncertain: bool,
    clock: fn() -> u64,
}

fn check(window: &impl Window, desc: Item, tx: Item) -> Result<()> {
    if desc.size != 32 || tx.size != FIFO_BYTES as usize || desc.cached || tx.cached {
        return Err(Error::Range);
    }
    if !window.writable(desc.offset..desc.offset + desc.size) || !window.writable(tx.offset..tx.offset + tx.size) {
        return Err(Error::Range);
    }
    Ok(())
}

impl<W: Window, D: Doorbell> FifoEdge<W, D> {
    /// Attach to a fresh link: set this side's two indices to zero, keeping the remote's. `epoch` must be the
    /// authenticated receipt of the remote's current run (`Epoch::authenticated_glink`).
    pub fn attach(
        window: W,
        doorbell: D,
        part: Partition,
        desc: Item,
        tx: Item,
        epoch: Epoch,
        clock: fn() -> u64,
    ) -> Result<Self> {
        check(&window, desc, tx)?;
        let mut edge = Self {
            window,
            doorbell,
            epoch,
            part,
            desc,
            tx,
            rx: None,
            head: 0,
            tail: 0,
            uncertain: true,
            clock,
        };
        let pointer = edge.window.pointer(desc.offset, 32, true)?;
        // SAFETY: the descriptor item is mapped writable for the life of the window (checked above), and the
        // caller holds the authenticated epoch.
        unsafe { Descriptor::new(pointer, 32, &(), &edge.epoch) }?.activate()?;
        edge.uncertain = false;
        edge.refresh_rx()?;
        Ok(edge)
    }

    /// Take the link over from an earlier run that handed over `resume`. Refused unless the descriptor still
    /// holds the indices that run published.
    pub fn resume(
        window: W,
        doorbell: D,
        part: Partition,
        resume: Resume,
        epoch: Epoch,
        clock: fn() -> u64,
    ) -> Result<Self> {
        check(&window, resume.descriptor, resume.tx)?;
        let mut edge = Self {
            window,
            doorbell,
            epoch,
            part,
            desc: resume.descriptor,
            tx: resume.tx,
            rx: resume.rx,
            head: resume.head,
            tail: resume.tail,
            uncertain: false,
            clock,
        };
        edge.indices()?;
        if edge.rx.is_some_and(|rx| rx.size != FIFO_BYTES as usize || !edge.window.readable(rx.offset..rx.offset + rx.size)) {
            return Err(Error::Range);
        }
        edge.refresh_rx()?;
        Ok(edge)
    }

    /// What a new run needs, to hand over. The edge must not be `Uncertain`.
    pub fn handoff(&self) -> Result<Resume> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        Ok(Resume { descriptor: self.desc, tx: self.tx, rx: self.rx, head: self.head, tail: self.tail })
    }

    pub fn window(&self) -> &W {
        &self.window
    }

    fn descriptor(&self) -> Result<Descriptor<'_>> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        let pointer = self.window.pointer(self.desc.offset, 32, true)?;
        // SAFETY: as in `attach`; `head` and `tail` are what this side last published.
        unsafe { Descriptor::resume_active(pointer, 32, &(), &self.epoch, self.head, self.tail) }
    }

    pub fn indices(&mut self) -> Result<Indices> {
        let r = self.descriptor().and_then(|mut d| d.indices());
        if r.is_err() {
            self.uncertain = true;
        }
        r
    }

    /// Looks for the remote's FIFO (item 480) until it is there. Its place never moves within a boot.
    pub fn refresh_rx(&mut self) -> Result<bool> {
        if self.rx.is_none() {
            if let Some(rx) = window::item(&self.window, self.part, RX_ITEM)? {
                if rx.size != FIFO_BYTES as usize || rx.cached || !self.window.readable(rx.offset..rx.offset + rx.size) {
                    self.uncertain = true;
                    return Err(Error::Range);
                }
                self.rx = Some(rx);
            }
        }
        Ok(self.rx.is_some())
    }

    fn write_reserved(&mut self, bytes: &[u8], reserve: usize) -> Result<()> {
        let indices = self.indices()?;
        let used = (self.head + FIFO_BYTES - indices.tx_tail) % FIFO_BYTES;
        let padded = bytes.len().checked_add(7).ok_or(Error::Range)? & !7;
        if bytes.is_empty() || padded > (FIFO_BYTES as usize).saturating_sub(used as usize + reserve) {
            return Err(Error::Busy);
        }
        self.uncertain = true;
        for n in 0..padded {
            let at = self.tx.offset + (self.head as usize + n) % FIFO_BYTES as usize;
            self.window.write8(at, bytes.get(n).copied().unwrap_or(0))?;
        }
        self.window.barrier();
        let next = (self.head + padded as u32) % FIFO_BYTES;
        let pointer = self.window.pointer(self.desc.offset, 32, true)?;
        // SAFETY: as in `descriptor`, with the indices published before this write.
        unsafe { Descriptor::resume_active(pointer, 32, &(), &self.epoch, self.head, self.tail) }?.publish_tx_head(next)?;
        self.head = next;
        self.window.barrier();
        self.doorbell.ring()?;
        self.uncertain = false;
        Ok(())
    }
}

impl<W: Window, D: Doorbell> Edge for FifoEdge<W, D> {
    fn write(&mut self, frame: &[u8]) -> Result<()> {
        self.write_reserved(frame, DATA_RESERVE)
    }
    fn read_notification(&mut self) -> Result<()> {
        self.write_reserved(&READ_NOTIFY, NOTIFY_RESERVE)
    }
    fn available(&mut self) -> Result<usize> {
        let indices = self.indices()?;
        if self.rx.is_none() {
            return Ok(0);
        }
        Ok(((indices.rx_head + FIFO_BYTES - self.tail) % FIFO_BYTES) as usize)
    }
    fn peek(&mut self, offset: usize, count: usize) -> Result<Vec<u8>> {
        let indices = self.indices()?;
        let available = (indices.rx_head + FIFO_BYTES - self.tail) % FIFO_BYTES;
        if offset.checked_add(count).is_none_or(|n| n > available as usize) {
            return Err(Error::Length);
        }
        let rx = self.rx.ok_or(Error::Busy)?;
        let mut bytes = vec![0; count];
        for (n, b) in bytes.iter_mut().enumerate() {
            *b = self.window.read8(rx.offset + (self.tail as usize + offset + n) % FIFO_BYTES as usize)?;
        }
        self.window.barrier();
        Ok(bytes)
    }
    fn consume(&mut self, count: usize) -> Result<()> {
        let indices = self.indices()?;
        let available = (indices.rx_head + FIFO_BYTES - self.tail) % FIFO_BYTES;
        if count == 0 || count & 7 != 0 || count > available as usize {
            return Err(Error::Length);
        }
        let next = (self.tail + count as u32) % FIFO_BYTES;
        self.uncertain = true;
        self.window.barrier();
        let pointer = self.window.pointer(self.desc.offset, 32, true)?;
        // SAFETY: as in `descriptor`.
        unsafe { Descriptor::resume_active(pointer, 32, &(), &self.epoch, self.head, self.tail) }?.publish_rx_tail(next)?;
        self.tail = next;
        self.uncertain = false;
        Ok(())
    }
    fn kick(&mut self) -> Result<()> {
        self.indices()?;
        self.window.barrier();
        self.doorbell.ring()
    }
    fn now(&self) -> u64 {
        (self.clock)()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::fake::{Fake, PAIR};
    use core::cell::Cell;

    struct Bell<'a>(&'a Cell<u32>);
    impl Doorbell for Bell<'_> {
        fn ring(&mut self) -> Result<()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }
    const DESC: usize = PAIR + 48;
    const TX: usize = DESC + 32 + 16;
    const RX: usize = TX + 16384 + 16;
    fn items(f: &mut Fake) -> (Partition, Item, Item) {
        f.remote_item(PAIR + 32, DESCRIPTOR_ITEM, 32);
        f.remote_item(DESC + 32, TX_ITEM, 16384);
        let w = f.window();
        let part = window::partition(&w, 1).unwrap().unwrap();
        let desc = window::item(&w, part, DESCRIPTOR_ITEM).unwrap().unwrap();
        let tx = window::item(&w, part, TX_ITEM).unwrap().unwrap();
        assert_eq!((desc.offset, tx.offset), (DESC, TX));
        (part, desc, tx)
    }
    fn epoch() -> Epoch {
        // SAFETY: a test's stand-in for the platform receipt.
        unsafe { Epoch::authenticated_glink(1) }.unwrap()
    }

    #[test]
    fn writes_wrap_publish_the_head_and_ring() {
        let mut f = Fake::new();
        let (part, desc, tx) = items(&mut f);
        f.w32(DESC, 16368); // the modem has read up to here
        f.w32(DESC + 4, 99 * 8); // stale host head from an earlier boot: attach resets it
        let rings = Cell::new(0);
        let mut edge = FifoEdge::attach(f.window(), Bell(&rings), part, desc, tx, epoch(), || 0).unwrap();
        assert_eq!(f.r32(DESC + 4), 0);
        assert_eq!(edge.available().unwrap(), 0, "no RX FIFO yet");
        // Put this side's head where the remote's tail is, to wrap the next frame.
        edge.head = 16368;
        f.w32(DESC + 4, 16368);
        edge.write(&[0x5a; 24]).unwrap();
        assert_eq!(f.r32(DESC + 4), 8);
        assert_eq!(rings.get(), 1);
        assert_eq!(f.r32(TX + 16376), 0x5a5a_5a5a);
        assert_eq!(f.r32(TX), 0x5a5a_5a5a);
        assert_eq!(edge.handoff().unwrap().head, 8);
    }

    #[test]
    fn a_full_fifo_is_busy_and_keeps_room_for_read_notify() {
        let mut f = Fake::new();
        let (part, desc, tx) = items(&mut f);
        let rings = Cell::new(0);
        let mut edge = FifoEdge::attach(f.window(), Bell(&rings), part, desc, tx, epoch(), || 0).unwrap();
        edge.write(&[1; 16368]).unwrap();
        assert_eq!(edge.write(&[2; 8]), Err(Error::Busy), "16 bytes stay free");
        edge.read_notification().unwrap();
        assert_eq!(edge.read_notification(), Err(Error::Busy));
        assert!(edge.handoff().is_ok(), "busy publishes nothing and leaves the edge sound");
    }

    #[test]
    fn rx_is_found_once_the_modem_allocates_it_and_consume_publishes_the_tail() {
        let mut f = Fake::new();
        let (part, desc, tx) = items(&mut f);
        let rings = Cell::new(0);
        let mut edge = FifoEdge::attach(f.window(), Bell(&rings), part, desc, tx, epoch(), || 0).unwrap();
        assert!(!edge.refresh_rx().unwrap());
        f.remote_item(TX + 16384, RX_ITEM, 16384);
        assert!(edge.refresh_rx().unwrap());
        f.bytes(RX, &[7; 16]);
        f.w32(DESC + 12, 16); // the modem's head
        assert_eq!(edge.available().unwrap(), 16);
        assert_eq!(edge.peek(8, 8).unwrap(), vec![7; 8]);
        assert_eq!(edge.consume(12), Err(Error::Length));
        edge.consume(16).unwrap();
        assert_eq!(f.r32(DESC + 8), 16);
        assert_eq!(edge.available().unwrap(), 0);
    }

    #[test]
    fn resume_takes_the_handed_over_indices_only_if_the_descriptor_agrees() {
        let mut f = Fake::new();
        let (part, desc, tx) = items(&mut f);
        f.remote_item(TX + 16384, RX_ITEM, 16384);
        let rings = Cell::new(0);
        let mut edge = FifoEdge::attach(f.window(), Bell(&rings), part, desc, tx, epoch(), || 0).unwrap();
        edge.write(&[3; 40]).unwrap();
        let state = edge.handoff().unwrap();
        drop(edge);
        assert_eq!(state.head, 40);
        let mut again = FifoEdge::resume(f.window(), Bell(&rings), part, state, epoch(), || 0).unwrap();
        again.write(&[4; 8]).unwrap();
        assert_eq!(f.r32(DESC + 4), 48);
        let stale = Resume { head: 40, ..state };
        assert!(FifoEdge::resume(f.window(), Bell(&rings), part, stale, epoch(), || 0).is_err());
        f.w32(DESC + 4, 13); // a corrupt index
        assert!(FifoEdge::resume(f.window(), Bell(&rings), part, Resume { head: 48, ..state }, epoch(), || 0).is_err());
    }

    #[test]
    fn items_outside_the_writable_grant_are_refused() {
        let mut f = Fake::new();
        let (part, desc, _) = items(&mut f);
        let header = Item { offset: 0, size: 16384, cached: false };
        let rings = Cell::new(0);
        assert!(FifoEdge::attach(f.window(), Bell(&rings), part, desc, header, epoch(), || 0).is_err());
    }
}
