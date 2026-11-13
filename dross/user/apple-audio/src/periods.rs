// SPDX-License-Identifier: GPL-2.0-only
//! Fixed J413 capture-memory/FIFO accounting; no native adapter or authority.
//!
//! Descriptor/report words follow Linux apple-admac.c at 6ba0637d1ed9a2e3639dd3f
//! c9eca6cd0483a6434 and m1n1 hw/admac.py at cf37927d6bf47c502136e7d2c9e61f946
//! b0b8745. This finite batch never recycles backing, acknowledges interrupts,
//! starts/stops DMA, creates FeedbackStamp, or proves physical quiescence.

pub const CHANNEL: u8 = 11; // MCA PCM2 RXB, fixed J413 sense transport.
pub const PERIODS: usize = 4; // Hardware descriptor/report FIFO capacity.
pub const CHANNELS: usize = 8;
pub const FRAMES: usize = 4096;
pub const SAMPLE_BYTES: usize = 2;
pub const PERIOD_BYTES: u64 = (CHANNELS * FRAMES * SAMPLE_BYTES) as u64;
pub const BACKING_BYTES: u64 = PERIOD_BYTES * PERIODS as u64;
pub const GRANULE: u64 = 16_384;
pub const NOTIFY: u32 = 1 << 16; // REPEAT (bit17) is never set.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Epoch,
    Shape,
    Alignment,
    Aperture,
    Exhausted,
    Busy,
    Io,
    Ring,
    NoSubmission,
}

/// Addresses are a checked plan, not a DMA mapping, handle, or capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub iova: u64,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    spans: [Span; PERIODS],
}
impl Layout {
    /// Current dross DART aperture is below 4 GiB, without a zero-page mapping.
    pub fn new(base: u64, bytes: u64) -> Result<Self, Error> {
        if bytes != BACKING_BYTES {
            return Err(Error::Shape);
        }
        if base % GRANULE != 0 {
            return Err(Error::Alignment);
        }
        if base < GRANULE || base.checked_add(bytes).is_none_or(|end| end > 1u64 << 32) {
            return Err(Error::Aperture);
        }
        Ok(Self {
            spans: core::array::from_fn(|i| Span {
                iova: base + i as u64 * PERIOD_BYTES,
                bytes: PERIOD_BYTES,
            }),
        })
    }
    pub const fn spans(self) -> [Span; PERIODS] {
        self.spans
    }
    pub fn descriptor(self, index: usize) -> Option<[u32; 4]> {
        let span = self.spans.get(index)?;
        Some([
            span.iova as u32,
            (span.iova >> 32) as u32,
            PERIOD_BYTES as u32,
            NOTIFY,
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    pub occupied: u8,
}
impl Ring {
    /// Reads only the ring-state word, never the consuming FIFO port.
    /// Unknown bits, mid-word readout, overflow/underflow and ring ERR refuse
    /// further work. They are not cleared by this module.
    pub fn decode(raw: u32) -> Result<Self, Error> {
        const KNOWN: u32 = 0xffff_3733;
        if raw & !KNOWN != 0 || raw & (0xffff_0000 | 0x3000 | 0x400) != 0 {
            return Err(Error::Ring);
        }
        let write = raw & 3;
        let read = (raw >> 4) & 3;
        let flags = raw & 0x300;
        let occupied = if write == read {
            match flags {
                0x100 => 0,
                0x200 => 4,
                _ => return Err(Error::Ring),
            }
        } else {
            if flags != 0 {
                return Err(Error::Ring);
            }
            ((write + 4 - read) % 4) as u8
        };
        Ok(Self { occupied })
    }
}

/// A raw FIFO record. No flag is classified as success, and count is not a
/// sample clock. In particular this cannot be converted to FeedbackStamp here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub counter: u64,
    pub unknown: u32,
    pub flags: u32,
}
impl Report {
    pub const fn from_words(words: [u32; 4]) -> Self {
        Self {
            counter: words[0] as u64 | ((words[1] as u64) << 32),
            unknown: words[2],
            flags: words[3],
        }
    }
}

/// Only a reviewed sole-owner adapter may implement these methods for hardware.
/// There is no native implementation in this proposal. Every method must return
/// within its caller's deadline; bounded call count is not a latency proof.
pub trait Fifo {
    fn descriptor_ring(&mut self) -> Result<u32, ()>;
    fn write_descriptor_word(&mut self, value: u32) -> Result<(), ()>;
    fn report_ring(&mut self) -> Result<u32, ()>;
    fn read_report_word(&mut self) -> Result<u32, ()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Fresh,
    Publishing(u8),
    InFlight,
    Reading(u8),
    Reported,
    /// The owner copied this period out; the span may carry a new descriptor.
    Released,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retained {
    pub reason: Error,
    pub slot: usize,
    pub transferred_words: u8,
    pub raw_report_words: [u32; 4],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub epoch: u64, // Logical diagnostic identity; not sample/cutoff authority.
    pub ordinal: usize,
    pub span: Span,
    pub report: Report,
}

/// Ordered custody ring over four spans. Ordinals are monotonic; ordinal n
/// uses span n mod 4. A span is republished only after its previous period was
/// reported and then explicitly released, in order, by the owner that copied it
/// out. The real owner must retain allocation, domain, MMIO and PMGR handles
/// independently; no return value permits unmap or reclaim.
pub struct Batch {
    epoch: u64,
    layout: Layout,
    slots: [Slot; PERIODS],
    published: usize,
    reported: usize,
    released: usize,
    retained: Option<Retained>,
}
impl Batch {
    pub fn new(epoch: u64, layout: Layout) -> Result<Self, Error> {
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        Ok(Self {
            epoch,
            layout,
            slots: [Slot::Fresh; PERIODS],
            published: 0,
            reported: 0,
            released: 0,
            retained: None,
        })
    }
    pub const fn slots(&self) -> [Slot; PERIODS] {
        self.slots
    }
    pub const fn retained(&self) -> Option<Retained> {
        self.retained
    }
    pub const fn counts(&self) -> (usize, usize) {
        (self.published, self.reported)
    }
    fn retain<T>(
        &mut self,
        reason: Error,
        slot: usize,
        transferred_words: u8,
        raw_report_words: [u32; 4],
    ) -> Result<T, Error> {
        if self.retained.is_none() {
            self.retained = Some(Retained {
                reason,
                slot,
                transferred_words,
                raw_report_words,
            });
        }
        Err(self.retained.unwrap().reason)
    }
    fn healthy(&self) -> Result<(), Error> {
        self.retained.map_or(Ok(()), |fault| Err(fault.reason))
    }
    /// At most two state reads and four stores. The slot is retained before the
    /// first possibly-partial write. Busy before any store is safe to retry.
    pub fn publish_one(&mut self, io: &mut impl Fifo) -> Result<usize, Error> {
        self.healthy()?;
        let index = self.published % PERIODS;
        if !matches!(self.slots[index], Slot::Fresh | Slot::Released) {
            return Err(Error::Exhausted);
        }
        let ordinal = self.published;
        let ring = match io
            .descriptor_ring()
            .map_err(|_| Error::Io)
            .and_then(Ring::decode)
        {
            Ok(ring) => ring,
            Err(reason) => return self.retain(reason, index, 0, [0; 4]),
        };
        if ring.occupied == PERIODS as u8 {
            return Err(Error::Busy);
        }
        let words = self.layout.descriptor(index).unwrap();
        self.slots[index] = Slot::Publishing(0);
        for (part, word) in words.into_iter().enumerate() {
            if io.write_descriptor_word(word).is_err() {
                return self.retain(Error::Io, index, part as u8, [0; 4]);
            }
            self.slots[index] = Slot::Publishing(part as u8 + 1);
        }
        // A complete descriptor may already be executing, even if the final
        // observation fails. No rollback or compensating FIFO access exists.
        self.slots[index] = Slot::InFlight;
        self.published += 1;
        if let Err(reason) = io
            .descriptor_ring()
            .map_err(|_| Error::Io)
            .and_then(Ring::decode)
        {
            return self.retain(reason, index, 4, [0; 4]);
        }
        Ok(ordinal)
    }
    /// At most two state reads and four consuming reads. FIFO order associates
    /// the oldest report with the oldest descriptor; no descriptor ID/repeat or
    /// automatic reuse is admitted. A report is raw observation, not valid I/V.
    pub fn read_one(&mut self, io: &mut impl Fifo) -> Result<Option<Receipt>, Error> {
        self.healthy()?;
        let ordinal = self.reported;
        let index = ordinal % PERIODS;
        let ring = match io
            .report_ring()
            .map_err(|_| Error::Io)
            .and_then(Ring::decode)
        {
            Ok(ring) => ring,
            Err(reason) => return self.retain(reason, index, 0, [0; 4]),
        };
        if ring.occupied == 0 {
            return Ok(None);
        }
        if ring.occupied as usize > self.published - ordinal
            || ordinal >= self.published
            || self.slots[index] != Slot::InFlight
        {
            return self.retain(Error::NoSubmission, index, 0, [0; 4]);
        }
        self.slots[index] = Slot::Reading(0);
        let mut words = [0; 4];
        for part in 0..4 {
            match io.read_report_word() {
                Ok(word) => words[part] = word,
                Err(()) => return self.retain(Error::Io, index, part as u8, words),
            }
            self.slots[index] = Slot::Reading(part as u8 + 1);
        }
        // Do not publish even a raw receipt after a failed/partial/overflowing
        // boundary observation. Leave the read slot and all backing retained.
        if let Err(reason) = io
            .report_ring()
            .map_err(|_| Error::Io)
            .and_then(Ring::decode)
        {
            return self.retain(reason, index, 4, words);
        }
        self.slots[index] = Slot::Reported;
        self.reported += 1;
        Ok(Some(Receipt {
            epoch: self.epoch,
            ordinal,
            span: self.layout.spans[index],
            report: Report::from_words(words),
        }))
    }
    /// The owner has copied period `ordinal` out of its span: the oldest
    /// reported, unreleased period only. The span may then be republished.
    pub fn release(&mut self, ordinal: usize) -> Result<(), Error> {
        self.healthy()?;
        let index = ordinal % PERIODS;
        if ordinal != self.released || ordinal >= self.reported || self.slots[index] != Slot::Reported {
            return Err(Error::NoSubmission);
        }
        self.slots[index] = Slot::Released;
        self.released += 1;
        Ok(())
    }
    /// Owner loss, deadline, DART/IRQ/PMGR/clock uncertainty is sticky. The
    /// caller still performs its independent cutoff; this does not touch AP88.
    pub fn abandon(&mut self, reason: Error) {
        let _ = self.retain::<()>(reason, self.reported, 0, [0; 4]);
    }
}

#[cfg(test)]
#[path = "periods_tests.rs"]
mod tests;
