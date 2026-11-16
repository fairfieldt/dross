//! The caller's view of SMEM: the pages it was granted, mapped uncached, addressed by their SMEM offset; and
//! the doorbell that interrupts the remote processor.
//!
//! The modem service is granted SMEM's header page and table page read-only and its own partition (the APPS to
//! modem pair) writable. Nothing else of SMEM is mapped: some of it is fenced off by the XPU, and reading there
//! would fault. `Mapped` refuses every access outside the segments it was built from, so a parser that strays
//! gets `Range`, never a fault. Item lookup takes no lock, as Linux's `qcom_smem_get` takes none; allocation
//! takes the hardware lock and is the kernel's (`smem_owner`).
use crate::{
    Error, Result,
    smem::{Item, Partition, Smem},
};
use alloc::{vec, vec::Vec};
use core::ops::Range;

/// SMEM's size on SDM845, and the two ranges any lookup reads: the header (global entries, version) and the
/// partition table at the end.
pub const SMEM_BYTES: usize = 0x20_0000;
pub const HEADER: Range<usize> = 0..208;
pub const TABLE: Range<usize> = 0x1f_f000..SMEM_BYTES;

/// Aligned volatile access to SMEM by offset. Implementations check every offset against what is mapped.
pub trait Window {
    fn read32(&self, offset: usize) -> Result<u32>;
    fn write32(&mut self, offset: usize, value: u32) -> Result<()>;
    fn read8(&self, offset: usize) -> Result<u8>;
    fn write8(&mut self, offset: usize, value: u8) -> Result<()>;
    /// Orders what was written before what is written after, for the remote processor as well (`dsb sy`).
    fn barrier(&self);
    /// Whether `range` is mapped (readable), and whether it is writable.
    fn readable(&self, range: Range<usize>) -> bool;
    fn writable(&self, range: Range<usize>) -> bool;
    /// Where `offset..offset + len` is mapped, for the volatile views (`glink_edge`, `smp2p_volatile`) that take
    /// a pointer. Range unless it is all mapped, and writable when `write` is asked.
    fn pointer(&self, offset: usize, len: usize, write: bool) -> Result<*mut u8>;
}

/// Interrupts the remote processor on one bit of the APCS IPC register. The register is shared with the AOP
/// and the ADSP, so the kernel rings it (`QCOM_IPC` RING); a test counts the rings.
pub trait Doorbell {
    fn ring(&mut self) -> Result<()>;
}

/// One mapped piece of SMEM.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    /// SMEM offset of the first byte.
    pub offset: usize,
    pub len: usize,
    /// Where it is mapped in this process.
    pub at: *mut u8,
    pub writable: bool,
}

/// SMEM as a few mapped segments. A clone is another view of the same mappings (the SMP2P edge and the GLINK edge
/// each keep one); every access is volatile, so views don't cache anything.
#[derive(Clone)]
pub struct Mapped {
    segments: Vec<Segment>,
}

// SAFETY: the segments are uncached device-shared memory owned by the process for as long as it lives; access
// is volatile and per word or byte.
unsafe impl Send for Mapped {}

impl Mapped {
    /// # Safety
    /// Each segment's `at..at + len` is mapped for the life of this object (writable where it says so), and is
    /// the SMEM range `offset..offset + len`. Segments do not overlap.
    pub unsafe fn new(segments: &[Segment]) -> Result<Self> {
        for (n, s) in segments.iter().enumerate() {
            let end = s.offset.checked_add(s.len).ok_or(Error::Range)?;
            if s.len == 0 || end > SMEM_BYTES || s.at.is_null() || s.at as usize & 3 != 0 || s.offset & 3 != 0 {
                return Err(Error::Range);
            }
            if segments[..n].iter().any(|o| o.offset < end && s.offset < o.offset + o.len) {
                return Err(Error::Range);
            }
        }
        Ok(Self { segments: segments.to_vec() })
    }
    fn find(&self, offset: usize, len: usize, write: bool) -> Result<*mut u8> {
        let end = offset.checked_add(len).ok_or(Error::Range)?;
        let s = self
            .segments
            .iter()
            .find(|s| s.offset <= offset && end <= s.offset + s.len)
            .ok_or(Error::Range)?;
        if write && !s.writable {
            return Err(Error::Range);
        }
        // SAFETY: inside the segment, by the check above.
        Ok(unsafe { s.at.add(offset - s.offset) })
    }
}

impl Window for Mapped {
    fn read32(&self, offset: usize) -> Result<u32> {
        if offset & 3 != 0 {
            return Err(Error::Range);
        }
        let p = self.find(offset, 4, false)?;
        // SAFETY: mapped and aligned (constructor contract, checks above).
        Ok(u32::from_le(unsafe { p.cast::<u32>().read_volatile() }))
    }
    fn write32(&mut self, offset: usize, value: u32) -> Result<()> {
        if offset & 3 != 0 {
            return Err(Error::Range);
        }
        let p = self.find(offset, 4, true)?;
        // SAFETY: mapped writable and aligned.
        unsafe { p.cast::<u32>().write_volatile(value.to_le()) };
        Ok(())
    }
    fn read8(&self, offset: usize) -> Result<u8> {
        let p = self.find(offset, 1, false)?;
        // SAFETY: mapped.
        Ok(unsafe { p.read_volatile() })
    }
    fn write8(&mut self, offset: usize, value: u8) -> Result<()> {
        let p = self.find(offset, 1, true)?;
        // SAFETY: mapped writable.
        unsafe { p.write_volatile(value) };
        Ok(())
    }
    fn barrier(&self) {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: a barrier instruction; no memory is named.
        unsafe {
            core::arch::asm!("dsb sy", options(nostack, preserves_flags))
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
    fn readable(&self, range: Range<usize>) -> bool {
        self.find(range.start, range.end.saturating_sub(range.start), false).is_ok()
    }
    fn writable(&self, range: Range<usize>) -> bool {
        self.find(range.start, range.end.saturating_sub(range.start), true).is_ok()
    }
    fn pointer(&self, offset: usize, len: usize, write: bool) -> Result<*mut u8> {
        self.find(offset, len, write)
    }
}

/// Copies `ranges` of SMEM, word by word, into a buffer laid out as SMEM is, for the `smem` parsers.
fn copy(window: &impl Window, ranges: &[Range<usize>]) -> Result<Vec<u8>> {
    let mut data = vec![0u8; SMEM_BYTES];
    for r in ranges {
        if r.start & 3 != 0 || r.end & 3 != 0 || r.end > SMEM_BYTES {
            return Err(Error::Range);
        }
        for o in r.clone().step_by(4) {
            data[o..o + 4].copy_from_slice(&window.read32(o)?.to_le_bytes());
        }
    }
    Ok(data)
}

/// The partition SMEM's table gives for the pair of this processor (host 0) and `remote`.
pub fn partition(window: &impl Window, remote: u16) -> Result<Option<Partition>> {
    let data = copy(window, &[HEADER, TABLE])?;
    Smem::parse_sparse(&data, &[HEADER, TABLE])?.partition_geometry(remote)
}

/// Item `id` of a partition, read without the lock: its entries are only ever appended, and an entry's place
/// does not move within a boot, so a caller may keep what this returns. None while it isn't allocated.
pub fn item(window: &impl Window, part: Partition, id: u16) -> Result<Option<Item>> {
    let range = part.offset..part.offset.checked_add(part.size).ok_or(Error::Range)?;
    let data = copy(window, &[HEADER, range.clone(), TABLE])?;
    part.item_sparse(&data, &[HEADER, range, TABLE], id)
}

/// The modem's crash text (SMEM item 421), which Linux's `qcom_q6v5` prints after the fatal SMP2P bit, if it
/// is in the pair partition this window maps; at most `limit` bytes, up to its NUL. `Ok(None)` when it isn't
/// there (it may be in the global partition, which isn't mapped).
pub fn crash_reason(window: &impl Window, part: Partition, limit: usize) -> Result<Option<Vec<u8>>> {
    let Some(item) = item(window, part, 421)? else { return Ok(None) };
    let mut text = Vec::new();
    for o in item.offset..item.offset + item.size.min(limit) {
        let b = window.read8(o)?;
        if b == 0 {
            break;
        }
        text.push(b);
    }
    Ok(Some(text))
}

#[cfg(test)]
pub(crate) mod fake {
    //! SMEM in host memory, with the SDM845 modem pair partition laid out as the phone's SMEM has it.
    use super::*;
    use alloc::boxed::Box;

    pub const PAIR: usize = 0xb9000;
    pub const PAIR_BYTES: usize = 0x7c000;

    pub struct Fake {
        pub words: Box<[u32]>,
    }
    impl Fake {
        pub fn new() -> Self {
            let mut f = Self { words: vec![0u32; SMEM_BYTES / 4].into_boxed_slice() };
            f.w32(192, 1); // version entry
            f.w32(64 + 7 * 4, 12 << 16);
            let toc = TABLE.start;
            f.bytes(toc, b"$TOC");
            f.w32(toc + 4, 1);
            f.w32(toc + 8, 1);
            let e = toc + 32;
            f.w32(e, PAIR as u32);
            f.w32(e + 4, PAIR_BYTES as u32);
            f.w16(e + 12, 0);
            f.w16(e + 14, 1);
            f.w32(e + 16, 32);
            f.bytes(PAIR, b"$PRT");
            f.w16(PAIR + 6, 1);
            f.w32(PAIR + 8, PAIR_BYTES as u32);
            f.w32(PAIR + 12, 32);
            f.w32(PAIR + 16, PAIR_BYTES as u32);
            f
        }
        pub fn base(&mut self) -> *mut u8 {
            self.words.as_mut_ptr().cast()
        }
        pub fn bytes(&mut self, at: usize, b: &[u8]) {
            for (n, v) in b.iter().enumerate() {
                // SAFETY: inside the boxed slice.
                unsafe { self.base().add(at + n).write(*v) }
            }
        }
        pub fn w32(&mut self, at: usize, v: u32) {
            self.bytes(at, &v.to_le_bytes())
        }
        pub fn w16(&mut self, at: usize, v: u16) {
            self.bytes(at, &v.to_le_bytes())
        }
        pub fn r32(&self, at: usize) -> u32 {
            self.words[at / 4]
        }
        /// An uncached item in the pair partition, allocated by the remote (`$PRT` order: header, then items).
        pub fn remote_item(&mut self, at: usize, id: u16, size: usize) {
            // Uncached items grow up from the partition header; this lays one at `at` and moves the free pointer.
            let padded = (size + 7) & !7;
            self.w16(at, 0xa5a5);
            self.w16(at + 2, id);
            self.w32(at + 4, padded as u32);
            self.w16(at + 8, (padded - size) as u16);
            self.w32(PAIR + 12, (at + 16 + padded - PAIR) as u32);
        }
        /// The window the modem service is granted: header and table read-only, the pair writable.
        pub fn window(&mut self) -> Mapped {
            let base = self.base();
            // SAFETY: all three lie inside the boxed slice, which outlives the test's use.
            unsafe {
                Mapped::new(&[
                    Segment { offset: 0, len: 4096, at: base, writable: false },
                    Segment { offset: PAIR, len: PAIR_BYTES, at: base.add(PAIR), writable: true },
                    Segment { offset: TABLE.start, len: 4096, at: base.add(TABLE.start), writable: false },
                ])
            }
            .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fake::*, *};

    #[test]
    fn mapped_refuses_what_was_not_granted() {
        let mut f = Fake::new();
        let mut w = f.window();
        assert_eq!(w.read32(0x10000), Err(Error::Range), "a hole between grants");
        assert_eq!(w.write32(0, 1), Err(Error::Range), "the header is read-only");
        assert_eq!(w.read32(PAIR + 2), Err(Error::Range), "unaligned");
        assert_eq!(w.read32(PAIR + PAIR_BYTES - 2), Err(Error::Range));
        w.write32(PAIR + 0x100, 0x1234_5678).unwrap();
        assert_eq!(w.read32(PAIR + 0x100), Ok(0x1234_5678));
        assert!(w.writable(PAIR..PAIR + 16) && !w.writable(0..4) && w.readable(0..4));
        let base = f.base();
        // SAFETY: inside the fake.
        let overlap = unsafe {
            Mapped::new(&[
                Segment { offset: 0, len: 8192, at: base, writable: false },
                Segment { offset: 4096, len: 4096, at: base.add(4096), writable: false },
            ])
        };
        assert!(overlap.is_err());
    }

    #[test]
    fn lookup_reads_the_pair_without_the_lock_and_finds_remote_items() {
        let mut f = Fake::new();
        let w = f.window();
        let part = partition(&w, 1).unwrap().unwrap();
        assert_eq!((part.offset, part.size, part.host1), (PAIR, PAIR_BYTES, 1));
        assert_eq!(item(&w, part, 435).unwrap(), None, "not allocated yet");
        drop(w);
        f.remote_item(PAIR + 32, 435, 340);
        let w = f.window();
        let found = item(&w, part, 435).unwrap().unwrap();
        assert_eq!((found.offset, found.size), (PAIR + 48, 340));
        assert_eq!(partition(&w, 2), Err(Error::Missing), "no ADSP pair and no global partition in this table");
    }

    #[test]
    fn crash_reason_stops_at_the_nul_and_the_limit() {
        let mut f = Fake::new();
        f.remote_item(PAIR + 32, 421, 32);
        f.bytes(PAIR + 48, b"mss: fatal error\0garbage");
        let w = f.window();
        let part = partition(&w, 1).unwrap().unwrap();
        assert_eq!(crash_reason(&w, part, 160).unwrap().unwrap(), b"mss: fatal error");
        assert_eq!(crash_reason(&w, part, 3).unwrap().unwrap(), b"mss");
    }
}
