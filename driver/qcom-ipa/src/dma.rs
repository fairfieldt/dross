//! One DMA arena, carved by the driver.
//!
//! The IPA's rings, immediate-command payloads, the table buffer, the zero
//! buffer and the packet buffers all live in the apps SMMU domain. The service
//! hands this crate a single region: the device address (IOVA) of its base and
//! its mapped bytes. The IPA v3.5.1 GSI ring context registers hold only the low
//! 32 bits of a ring's address, so the arena base must be below 4 GiB; every
//! buffer keeps its full 64-bit IOVA for the command payloads and packet
//! addresses that Linux also treats as 64 bit.

use crate::{Error, Result};

/// The smallest arena this driver is designed for.
pub const ARENA_MIN: usize = 128 << 10;

/// The mapping granule: the platform maps DMA in 4 KiB pages, so the arena's
/// IOVA base and length are page multiples. It is also what makes the rings'
/// own alignment (up to a page) achievable.
pub const GRANULE: u64 = 4096;

/// Where a buffer lives: its IOVA and its offset and length in the arena.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Buffer {
    pub iova: u64,
    pub offset: usize,
    pub len: usize,
}

/// A bump allocator over the one bridged DMA region.
pub struct Arena<'a> {
    iova: u64,
    mem: &'a mut [u8],
    used: usize,
}

impl<'a> Arena<'a> {
    /// An arena over `mem`, whose device address is `iova`.
    ///
    /// Fails when the base cannot be a GSI ring address (4 GiB or above) or is
    /// not a page multiple, which the platform's DMA mapping requires and which
    /// the rings' own alignment depends on.
    pub fn new(iova: u64, mem: &'a mut [u8]) -> Result<Self> {
        if iova >> 32 != 0 || iova % GRANULE != 0 {
            return Err(Error::Range);
        }
        Ok(Self { iova, mem, used: 0 })
    }

    /// The arena base IOVA.
    pub const fn iova(&self) -> u64 {
        self.iova
    }

    /// Bytes not yet allocated.
    pub fn available(&self) -> usize {
        self.mem.len() - self.used
    }

    /// Allocate `len` zeroed bytes at an `align`-byte boundary.
    ///
    /// `align` must be a power of two, and no larger than a page: callers ask
    /// for the same alignment Linux's coherent DMA allocations give them.
    pub fn alloc(&mut self, len: usize, align: usize) -> Result<Buffer> {
        if align == 0 || !align.is_power_of_two() || len == 0 {
            return Err(Error::Range);
        }
        let start = (self.used + align - 1) & !(align - 1);
        let end = start.checked_add(len).ok_or(Error::Range)?;
        if end > self.mem.len() {
            return Err(Error::NoMemory);
        }
        self.mem[start..end].fill(0);
        self.used = end;
        Ok(Buffer { iova: self.iova + start as u64, offset: start, len })
    }

    /// The bytes of a buffer allocated from this arena.
    pub fn slice(&mut self, buf: Buffer) -> &mut [u8] {
        &mut self.mem[buf.offset..buf.offset + buf.len]
    }

    /// Read-only view of part of the arena, for decoding what the hardware
    /// wrote (a received aggregation, an event element).
    pub fn bytes(&self, offset: usize, len: usize) -> &[u8] {
        &self.mem[offset..offset + len]
    }
}
