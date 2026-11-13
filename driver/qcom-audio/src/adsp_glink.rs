// SPDX-License-Identifier: GPL-2.0-only
//! LPASS GLINK SMEM edge to the ADSP (SMEM host 0 / remote 2 partition).
//!
//! Linux v6.12 qcom_glink_smem.c: the host allocates the 32-byte descriptor
//! (item 478) and its 16 KiB TX FIFO (479), zeroes only its own TX head and RX
//! tail, and finds the remote's FIFO (480) when it appears. Descriptor words:
//! TX tail, TX head, RX tail, RX head; the remote owns TX tail and RX head.
//! R11 glink_smem_native_xprt.c uses the same items and a 16 KiB TX FIFO and
//! looks the RX FIFO up as a cached, then an uncached, item. The stock DT
//! doorbell is 0x1799000c bit 8 (`qcom,irq-mask` 0x100); the RX interrupt is
//! SPI 156. Pure: the platform supplies volatile SMEM access and the doorbell.
use crate::{Error, Result};
use alloc::vec::Vec;

pub const DESCRIPTOR_ITEM: u16 = 478;
pub const TX_ITEM: u16 = 479;
pub const RX_ITEM: u16 = 480;
pub const DESCRIPTOR_BYTES: usize = 32;
pub const TX_BYTES: usize = 16 * 1024;
pub const IPC_MASK: u32 = 1 << 8;
/// Linux FIFO_FULL_RESERVE + TX_BLOCKED_CMD_RESERVE: a full FIFO keeps 8 bytes
/// free, and 8 more stay for the READ_NOTIF command.
const TX_RESERVE: usize = 16;
const NOTIFY_RESERVE: usize = 8;
const RX_MIN: usize = 64;
const RX_MAX: usize = 64 * 1024;

/// Volatile SMEM access, offsets from the SMEM base. The platform limits reads
/// to the edge's items and writes to the two host descriptor words and the TX
/// FIFO; it never holds the SMEM hardware lock for these accesses (Linux does not).
pub trait Shared {
    fn read32(&mut self, offset: usize) -> Result<u32>;
    fn write32(&mut self, offset: usize, value: u32) -> Result<()>;
    /// Orders all earlier SMEM accesses before later ones (and before a kick).
    fn barrier(&mut self);
    /// Ring the LPASS GLINK doorbell once.
    fn kick(&mut self) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Indices {
    pub tx_tail: u32,
    pub tx_head: u32,
    pub rx_tail: u32,
    pub rx_head: u32,
}

pub struct Edge {
    descriptor: usize,
    tx: usize,
    rx: Option<(usize, usize)>,
    head: u32,
    tail: u32,
    active: bool,
    poisoned: bool,
}
impl Edge {
    pub fn new(descriptor: usize, tx: usize) -> Result<Self> {
        if descriptor & 7 != 0 || tx & 7 != 0 || descriptor.checked_add(DESCRIPTOR_BYTES).is_none() || tx.checked_add(TX_BYTES).is_none() {
            return Err(Error::Invalid);
        }
        if descriptor < tx + TX_BYTES && tx < descriptor + DESCRIPTOR_BYTES {
            return Err(Error::Invalid);
        }
        Ok(Self { descriptor, tx, rx: None, head: 0, tail: 0, active: false, poisoned: false })
    }
    pub fn descriptor(&self) -> usize {
        self.descriptor
    }
    pub fn tx(&self) -> usize {
        self.tx
    }
    pub fn rx(&self) -> Option<(usize, usize)> {
        self.rx
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    fn fail<T>(&mut self, error: Error) -> Result<T> {
        self.poisoned = true;
        Err(error)
    }
    /// Zero the host TX head and RX tail once (Linux `*rx_pipe->tail = 0;
    /// *tx_pipe->head = 0;`), keeping the remote's words, then read them back.
    pub fn activate(&mut self, io: &mut impl Shared) -> Result<Indices> {
        if self.active || self.poisoned {
            return Err(Error::Busy);
        }
        self.active = true;
        let result = (|| {
            io.write32(self.descriptor + 4, 0)?;
            io.write32(self.descriptor + 8, 0)?;
            io.barrier();
            self.indices(io)
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
    /// The remote's TX FIFO, once. A different item later is an error.
    pub fn attach_rx(&mut self, offset: usize, bytes: usize) -> Result<()> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if self.rx.is_some() {
            return if self.rx == Some((offset, bytes)) { Ok(()) } else { self.fail(Error::Malformed) };
        }
        let overlaps = |a: usize, n: usize| offset < a + n && a < offset + bytes;
        if offset & 7 != 0 || bytes & 7 != 0 || !(RX_MIN..=RX_MAX).contains(&bytes) || offset.checked_add(bytes).is_none()
            || overlaps(self.tx, TX_BYTES) || overlaps(self.descriptor, DESCRIPTOR_BYTES)
        {
            return self.fail(Error::Malformed);
        }
        self.rx = Some((offset, bytes));
        Ok(())
    }
    /// All four words, checked: aligned, inside their FIFOs, and the two host
    /// words still equal to what this edge last wrote.
    pub fn indices(&mut self, io: &mut impl Shared) -> Result<Indices> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if !self.active {
            return Err(Error::Busy);
        }
        let mut w = [0u32; 4];
        for (n, v) in w.iter_mut().enumerate() {
            *v = match io.read32(self.descriptor + n * 4) {
                Ok(v) => v,
                Err(e) => return self.fail(e),
            };
        }
        io.barrier();
        let i = Indices { tx_tail: w[0], tx_head: w[1], rx_tail: w[2], rx_head: w[3] };
        let rx_bytes = self.rx.map_or(RX_MAX, |(_, n)| n);
        if i.tx_head != self.head || i.rx_tail != self.tail {
            return self.fail(Error::Poisoned);
        }
        if (i.tx_tail as usize) >= TX_BYTES || (i.rx_head as usize) >= rx_bytes || (i.tx_tail | i.rx_head) & 7 != 0 {
            return self.fail(Error::Malformed);
        }
        Ok(i)
    }
    /// Bytes the remote has published and this edge not yet consumed.
    pub fn rx_available(&mut self, io: &mut impl Shared) -> Result<usize> {
        let i = self.indices(io)?;
        let Some((_, length)) = self.rx else { return Ok(0) };
        Ok((i.rx_head as usize + length - self.tail as usize) % length)
    }
    /// Copy `count` bytes starting `offset` bytes past the RX tail. Word
    /// granular: GLINK commands are 8-byte aligned and the FIFO length too.
    pub fn peek(&mut self, io: &mut impl Shared, offset: usize, count: usize) -> Result<Vec<u8>> {
        let available = self.rx_available(io)?;
        let Some((base, length)) = self.rx else { return Err(Error::Busy) };
        if offset & 3 != 0 || count & 3 != 0 || offset.checked_add(count).is_none_or(|n| n > available) {
            return Err(Error::Invalid);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(count).map_err(|_| Error::Busy)?;
        for n in (0..count).step_by(4) {
            let at = base + (self.tail as usize + offset + n) % length;
            match io.read32(at) {
                Ok(v) => out.extend_from_slice(&v.to_le_bytes()),
                Err(e) => return self.fail(e),
            }
        }
        // Finish reading the payload before a later tail release.
        io.barrier();
        Ok(out)
    }
    /// Release `count` consumed bytes to the remote (Linux rx_advance).
    pub fn consume(&mut self, io: &mut impl Shared, count: usize) -> Result<()> {
        let available = self.rx_available(io)?;
        let Some((_, length)) = self.rx else { return Err(Error::Busy) };
        if count == 0 || count & 7 != 0 || count > available {
            return Err(Error::Invalid);
        }
        let next = ((self.tail as usize + count) % length) as u32;
        io.barrier();
        if let Err(e) = io.write32(self.descriptor + 8, next) {
            return self.fail(e);
        }
        self.tail = next;
        io.barrier();
        Ok(())
    }
    /// Publish one whole command and ring the doorbell. Busy means nothing was
    /// written. Bytes stay published even if the kick then fails.
    pub fn write(&mut self, io: &mut impl Shared, frame: &[u8]) -> Result<()> {
        self.write_reserved(io, frame, TX_RESERVE)
    }
    /// READ_NOTIF into the slot kept for it, so a blocked writer is woken.
    pub fn read_notification(&mut self, io: &mut impl Shared) -> Result<()> {
        self.write_reserved(io, &[13, 0, 0, 0, 0, 0, 0, 0], NOTIFY_RESERVE)
    }
    fn write_reserved(&mut self, io: &mut impl Shared, frame: &[u8], reserve: usize) -> Result<()> {
        let i = self.indices(io)?;
        let padded = frame.len().checked_add(7).ok_or(Error::Invalid)? & !7;
        let used = (self.head as usize + TX_BYTES - i.tx_tail as usize) % TX_BYTES;
        if frame.is_empty() || padded > TX_BYTES - 8 {
            return Err(Error::Invalid);
        }
        if padded > TX_BYTES.saturating_sub(used + reserve) {
            return Err(Error::Busy);
        }
        let result = (|| {
            for n in (0..padded).step_by(4) {
                let mut word = [0u8; 4];
                for (k, b) in word.iter_mut().enumerate() {
                    *b = frame.get(n + k).copied().unwrap_or(0);
                }
                io.write32(self.tx + (self.head as usize + n) % TX_BYTES, u32::from_le_bytes(word))?;
            }
            // Linux: "Ensure ordering of fifo and head update".
            io.barrier();
            let next = ((self.head as usize + padded) % TX_BYTES) as u32;
            io.write32(self.descriptor + 4, next)?;
            self.head = next;
            io.barrier();
            io.kick()
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Ram {
        words: std::vec::Vec<u32>,
        kicks: u32,
        writes: std::vec::Vec<usize>,
    }
    impl Shared for Ram {
        fn read32(&mut self, o: usize) -> Result<u32> {
            self.words.get(o / 4).copied().ok_or(Error::Invalid)
        }
        fn write32(&mut self, o: usize, v: u32) -> Result<()> {
            self.writes.push(o);
            *self.words.get_mut(o / 4).ok_or(Error::Invalid)? = v;
            Ok(())
        }
        fn barrier(&mut self) {}
        fn kick(&mut self) -> Result<()> {
            self.kicks += 1;
            Ok(())
        }
    }
    const D: usize = 0x100;
    const TX: usize = 0x200;
    const RX: usize = 0x200 + TX_BYTES;
    fn ram() -> Ram {
        Ram { words: std::vec![0; (RX + TX_BYTES) / 4], kicks: 0, writes: std::vec::Vec::new() }
    }
    fn edge(m: &mut Ram) -> Edge {
        let mut e = Edge::new(D, TX).unwrap();
        e.activate(m).unwrap();
        e
    }
    #[test]
    fn activation_writes_only_host_words_and_keeps_peer_words() {
        let mut m = ram();
        m.words[D / 4] = 8;
        m.words[D / 4 + 1] = 0x40;
        m.words[D / 4 + 2] = 0x48;
        m.words[D / 4 + 3] = 16;
        let mut e = Edge::new(D, TX).unwrap();
        let i = e.activate(&mut m).unwrap();
        assert_eq!(i, Indices { tx_tail: 8, tx_head: 0, rx_tail: 0, rx_head: 16 });
        assert_eq!(m.writes, std::vec![D + 4, D + 8]);
        assert_eq!(e.activate(&mut m), Err(Error::Busy));
    }
    #[test]
    fn write_wraps_pads_publishes_head_then_kicks() {
        let mut m = ram();
        let mut e = edge(&mut m);
        m.words[D / 4] = TX_BYTES as u32 - 8;
        e.head = TX_BYTES as u32 - 8;
        m.words[D / 4 + 1] = e.head;
        e.write(&mut m, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]).unwrap();
        assert_eq!(e.head, 8);
        assert_eq!(m.words[D / 4 + 1], 8);
        assert_eq!(m.words[(TX + TX_BYTES - 8) / 4], 0x04030201);
        assert_eq!(m.words[TX / 4], 0x0c0b0a09);
        assert_eq!(m.words[TX / 4 + 1], 0);
        assert_eq!(m.kicks, 1);
        assert_eq!(*m.writes.last().unwrap(), D + 4);
    }
    #[test]
    fn full_fifo_is_busy_but_read_notification_uses_its_reserved_slot() {
        let mut m = ram();
        let mut e = edge(&mut m);
        // Used = TX_BYTES - 24: 8 more bytes would leave only 16, Linux's reserve.
        m.words[D / 4] = 24;
        assert_eq!(e.write(&mut m, &[0; 16]), Err(Error::Busy));
        e.write(&mut m, &[0; 8]).unwrap();
        assert_eq!(e.write(&mut m, &[0; 8]), Err(Error::Busy));
        e.read_notification(&mut m).unwrap();
        assert_eq!(e.read_notification(&mut m), Err(Error::Busy));
        assert_eq!(m.kicks, 2);
        assert!(!e.poisoned());
    }
    #[test]
    fn rx_peek_wraps_and_consume_releases_tail() {
        let mut m = ram();
        let mut e = edge(&mut m);
        assert_eq!(e.rx_available(&mut m), Ok(0));
        e.attach_rx(RX, 64).unwrap();
        e.attach_rx(RX, 64).unwrap();
        e.tail = 56;
        m.words[D / 4 + 2] = 56;
        m.words[D / 4 + 3] = 8;
        m.words[(RX + 56) / 4] = 0x11;
        m.words[(RX + 60) / 4] = 0x22;
        m.words[RX / 4] = 0x33;
        assert_eq!(e.rx_available(&mut m), Ok(16));
        let b = e.peek(&mut m, 0, 16).unwrap();
        assert_eq!((b[0], b[4], b[8]), (0x11, 0x22, 0x33));
        assert_eq!(e.peek(&mut m, 0, 24), Err(Error::Invalid));
        e.consume(&mut m, 16).unwrap();
        assert_eq!(m.words[D / 4 + 2], 8);
        assert_eq!(e.rx_available(&mut m), Ok(0));
    }
    #[test]
    fn foreign_host_word_bad_peer_index_or_other_rx_item_poison() {
        let mut m = ram();
        let mut e = edge(&mut m);
        m.words[D / 4 + 1] = 8;
        assert_eq!(e.indices(&mut m), Err(Error::Poisoned));
        assert!(e.poisoned());
        assert_eq!(e.write(&mut m, &[0; 8]), Err(Error::Poisoned));
        let mut m = ram();
        let mut e = edge(&mut m);
        m.words[D / 4] = 4;
        assert_eq!(e.indices(&mut m), Err(Error::Malformed));
        let mut m = ram();
        let mut e = edge(&mut m);
        e.attach_rx(RX, 64).unwrap();
        m.words[D / 4 + 3] = 64;
        assert_eq!(e.indices(&mut m), Err(Error::Malformed));
        let mut e = edge(&mut ram());
        e.attach_rx(RX, 64).unwrap();
        assert_eq!(e.attach_rx(RX + 8, 64), Err(Error::Malformed));
        for (at, n) in [(RX + 4, 64), (RX, 60), (RX, 32), (TX + 8, 64), (D - 8, 64)] {
            assert!(Edge::new(D, TX).unwrap().attach_rx(at, n).is_err(), "{at:#x} {n}");
        }
        assert!(Edge::new(D, D).is_err());
        assert!(Edge::new(D + 4, TX).is_err());
    }
}
