//! Physical memory in 4 KiB frames, one bit each (set: in use). 64 GiB takes 2 MiB of bitmap.
//!
//! Allocation is first fit from a moving hint, with any power-of-two alignment and an optional address
//! ceiling, so the same allocator serves page tables, 2 MiB DMA buffers and the below-4 GiB pages the AP
//! trampoline needs. Linear scans are fine for a machine that allocates its big buffers once.
#![no_std]

pub const FRAME: u64 = 4096;

pub struct Frames<'a> {
    bits: &'a mut [u64],
    frames: u64,
    free: u64,
    hint: u64,
    range_hint: u64,
    /// A bounded interval proved to contain no free frame; invalidated by overlapping frees.
    empty_range: (u64, u64),
}

impl<'a> Frames<'a> {
    /// Words of bitmap needed to cover physical memory below `limit`.
    pub const fn words_for(limit: u64) -> usize {
        (limit.div_ceil(FRAME)).div_ceil(64) as usize
    }

    /// Everything starts in use; `release` the usable ranges.
    pub fn new(bits: &'a mut [u64]) -> Self {
        bits.fill(!0);
        let frames = bits.len() as u64 * 64;
        Frames {
            bits,
            frames,
            free: 0,
            hint: 0,
            range_hint: 0,
            empty_range: (0, 0),
        }
    }

    pub fn free_frames(&self) -> u64 {
        self.free
    }

    fn is_used(&self, f: u64) -> bool {
        self.bits[(f / 64) as usize] & (1 << (f % 64)) != 0
    }

    fn set(&mut self, f: u64, used: bool) {
        let w = &mut self.bits[(f / 64) as usize];
        let m = 1u64 << (f % 64);
        if used { *w |= m } else { *w &= !m }
    }

    /// Sets frames [first, last) to `used`, a word at a time where it can; returns how many changed.
    fn fill(&mut self, first: u64, last: u64, used: bool) -> u64 {
        let mut changed = 0;
        let mut f = first;
        while f < last {
            let w = (f / 64) as usize;
            let lo = f % 64;
            let hi = (last - (f - lo)).min(64);
            let mask = if hi - lo == 64 {
                !0
            } else {
                ((1u64 << (hi - lo)) - 1) << lo
            };
            let old = self.bits[w];
            self.bits[w] = if used { old | mask } else { old & !mask };
            changed += ((old ^ self.bits[w]) & mask).count_ones() as u64;
            f += hi - lo;
        }
        changed
    }

    /// Marks [start, end) free; partial frames at the edges stay in use. Frames past the bitmap are ignored.
    pub fn release(&mut self, start: u64, end: u64) {
        let first = start.div_ceil(FRAME);
        let last = (end / FRAME).min(self.frames);
        if first < last {
            self.free += self.fill(first, last, false);
            self.invalidate_empty(first, last);
        }
    }

    fn invalidate_empty(&mut self, first: u64, last: u64) {
        if first < self.empty_range.1 && self.empty_range.0 < last {
            self.empty_range = (0, 0);
        }
    }

    /// Marks [start, end) in use, whole frames covering it.
    pub fn reserve(&mut self, start: u64, end: u64) {
        let first = start / FRAME;
        let last = end.div_ceil(FRAME).min(self.frames);
        if first < last {
            self.free -= self.fill(first, last, true);
        }
    }

    /// `count` contiguous frames aligned to `align` bytes (a power of two, at least 4096), ending at or below
    /// `ceiling` (exclusive; `u64::MAX` for none). Returns the physical address.
    pub fn alloc(&mut self, count: u64, align: u64, ceiling: u64) -> Option<u64> {
        self.alloc_between(count, align, 0, ceiling)
    }

    /// Like `alloc`, within [floor, ceiling). An unsuccessful search
    /// leaves the bitmap and allocation cursors unchanged.
    pub fn alloc_from(&mut self, count: u64, align: u64, floor: u64, ceiling: u64) -> Option<u64> {
        assert!(align.is_power_of_two() && align >= FRAME && count > 0);
        let range = (floor.div_ceil(FRAME), (ceiling / FRAME).min(self.frames));
        if self.empty_range == range {
            return None;
        }
        // Keep the bounded-range cursor separate: alternating DMA and high-RAM
        // requests should not restart each other's search from the range start.
        core::mem::swap(&mut self.hint, &mut self.range_hint);
        let result = self.alloc_between(count, align, floor, ceiling);
        core::mem::swap(&mut self.hint, &mut self.range_hint);
        // A failed unaligned/multi-frame request need not mean the interval is empty.
        // A failed one-frame search with base alignment does prove that, until a
        // release/free overlaps it. Ordinary low-page frees do not undo this fact.
        // results/continuing-work-20261107/pmm-exhausted-range-20261109/
        if result.is_none() && count == 1 && align == FRAME {
            self.empty_range = range;
        }
        result
    }

    fn alloc_between(&mut self, count: u64, align: u64, floor: u64, ceiling: u64) -> Option<u64> {
        assert!(align.is_power_of_two() && align >= FRAME && count > 0);
        let step = align / FRAME;
        let bottom = floor.div_ceil(FRAME);
        let top = (ceiling / FRAME).min(self.frames);
        // Two passes: from the hint within the range, then from its start.
        for from in [self.hint.max(bottom), bottom] {
            let mut f = from.next_multiple_of(step);
            while f + count <= top {
                match (f..f + count).find(|&g| self.is_used(g)) {
                    None => {
                        for g in f..f + count {
                            self.set(g, true);
                        }
                        self.free -= count;
                        self.hint = f + count;
                        return Some(f * FRAME);
                    }
                    Some(used) => f = (used + 1).next_multiple_of(step),
                }
            }
        }
        None
    }

    pub fn free(&mut self, addr: u64, count: u64) {
        let f = addr / FRAME;
        for g in f..f + count {
            assert!(self.is_used(g), "double free of frame {g:#x}");
            self.set(g, false);
        }
        self.free += count;
        self.invalidate_empty(f, f + count);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn empty_range_recovers_on_free_and_release() {
        const HIGH: u64 = 32 * FRAME;
        let mut bits = [0; Frames::words_for(64 * FRAME)];
        let mut f = Frames::new(&mut bits);
        f.release(FRAME, 5 * FRAME);
        f.release(HIGH, HIGH + 4 * FRAME);
        for n in 0..4 {
            assert_eq!(
                f.alloc_from(1, FRAME, HIGH, u64::MAX),
                Some(HIGH + n * FRAME)
            );
        }
        assert_eq!(f.alloc_from(1, FRAME, HIGH, u64::MAX), None);
        f.free(HIGH + FRAME, 1);
        assert_eq!(f.alloc_from(1, FRAME, HIGH, u64::MAX), Some(HIGH + FRAME));
        assert_eq!(f.alloc_from(1, FRAME, HIGH, u64::MAX), None);
        f.release(HIGH + 2 * FRAME, HIGH + 3 * FRAME);
        assert_eq!(
            f.alloc_from(1, FRAME, HIGH, u64::MAX),
            Some(HIGH + 2 * FRAME)
        );
        assert_eq!(f.free_frames(), 4);
    }

    #[test]
    fn fragmented_or_unaligned_failure_does_not_hide_available_frames() {
        const HIGH: u64 = 32 * FRAME;
        let mut bits = [0; Frames::words_for(64 * FRAME)];
        let mut f = Frames::new(&mut bits);
        f.release(HIGH + FRAME, HIGH + 2 * FRAME);
        f.release(HIGH + 3 * FRAME, HIGH + 4 * FRAME);
        assert_eq!(f.alloc_from(2, FRAME, HIGH, u64::MAX), None);
        assert_eq!(f.alloc_from(1, 2 * FRAME, HIGH, u64::MAX), None);
        assert_eq!(f.alloc_from(1, FRAME, HIGH, u64::MAX), Some(HIGH + FRAME));
        assert_eq!(
            f.alloc_from(1, FRAME, HIGH, u64::MAX),
            Some(HIGH + 3 * FRAME)
        );
    }

    #[test]
    fn empty_interval_does_not_hide_other_bounds_or_invalid_arguments() {
        const HIGH: u64 = 32 * FRAME;
        let mut bits = [0; Frames::words_for(64 * FRAME)];
        let mut f = Frames::new(&mut bits);
        assert_eq!(f.alloc_from(1, FRAME, HIGH, HIGH + 2 * FRAME), None);
        f.release(HIGH + 3 * FRAME, HIGH + 4 * FRAME);
        assert_eq!(
            f.alloc_from(1, FRAME, HIGH, HIGH + 4 * FRAME),
            Some(HIGH + 3 * FRAME)
        );
        assert_eq!(f.alloc_from(1, FRAME, HIGH, HIGH + 2 * FRAME), None);
        let bad = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            f.alloc_from(0, FRAME, HIGH, HIGH + 2 * FRAME)
        }));
        assert!(bad.is_err());
    }

    #[test]
    fn randomized_ranges_match_independent_boolean_first_fit() {
        const N: usize = 128;
        let mut bits = [0; Frames::words_for(N as u64 * FRAME)];
        let mut f = Frames::new(&mut bits);
        let mut used = [true; N];
        let mut low_hint = 0u64;
        let mut high_hint = 0u64;
        let mut random = 0x67dacc29e14f508bu64;
        let mut next = || {
            random = random
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            random
        };
        for _ in 0..10_000 {
            let op = next() % 5;
            let a = next() % (N as u64 + 1);
            let b = next() % (N as u64 + 1);
            let start = a.min(b) * FRAME + (next() % FRAME);
            let end = a.max(b) * FRAME + (next() % FRAME);
            match op {
                0 | 1 => {
                    let count = 1 + next() % 8;
                    let step = 1u64 << (next() % 4);
                    let (bottom, top, cursor) = if op == 0 {
                        (
                            start.div_ceil(FRAME),
                            (end / FRAME).min(N as u64),
                            &mut high_hint,
                        )
                    } else {
                        (0, (end / FRAME).min(N as u64), &mut low_hint)
                    };
                    let mut expected = None;
                    for from in [(*cursor).max(bottom), bottom] {
                        let mut at = from.next_multiple_of(step);
                        while at + count <= top {
                            if used[at as usize..(at + count) as usize].iter().all(|v| !v) {
                                expected = Some(at * FRAME);
                                break;
                            }
                            at += step;
                        }
                        if expected.is_some() {
                            break;
                        }
                    }
                    if let Some(addr) = expected {
                        let at = addr / FRAME;
                        used[at as usize..(at + count) as usize].fill(true);
                        *cursor = at + count;
                    }
                    let got = if op == 0 {
                        f.alloc_from(count, step * FRAME, start, end)
                    } else {
                        f.alloc(count, step * FRAME, end)
                    };
                    assert_eq!(got, expected);
                }
                2 => {
                    f.release(start, end);
                    let lo = start.div_ceil(FRAME) as usize;
                    let hi = ((end / FRAME) as usize).min(N);
                    if lo < hi {
                        used[lo..hi].fill(false);
                    }
                }
                3 => {
                    f.reserve(start, end);
                    let lo = (start / FRAME) as usize;
                    let hi = (end.div_ceil(FRAME) as usize).min(N);
                    if lo < hi {
                        used[lo..hi].fill(true);
                    }
                }
                _ => {
                    if let Some(at) = (a as usize..N)
                        .chain(0..a.min(N as u64) as usize)
                        .find(|&i| used[i])
                    {
                        f.free(at as u64 * FRAME, 1);
                        used[at] = false;
                    }
                }
            }
            assert_eq!(f.free_frames(), used.iter().filter(|v| !**v).count() as u64);
        }
    }

    #[test]
    fn high_range_keeps_low_frames_available_for_dma_and_can_fall_back() {
        const HIGH: u64 = 1 << 32;
        let mut bits = std::vec![0; Frames::words_for(HIGH + 4 * FRAME)];
        let mut frames = Frames::new(&mut bits);
        frames.release(FRAME, 5 * FRAME);
        frames.release(HIGH, HIGH + 4 * FRAME);
        assert_eq!(frames.alloc_from(3, FRAME, HIGH, u64::MAX), Some(HIGH));
        assert_eq!(frames.hint, 0);
        let high_hint = frames.range_hint;
        // Explicit DMA keeps its own cursor and leaves the high cursor alone.
        assert_eq!(frames.alloc(4, FRAME, HIGH), Some(FRAME));
        assert_eq!(frames.range_hint, high_hint);
        let low_hint = frames.hint;
        assert_eq!(
            frames.alloc_from(1, FRAME, HIGH, u64::MAX),
            Some(HIGH + 3 * FRAME)
        );
        assert_eq!(frames.hint, low_hint);
        let before = (frames.free, frames.hint, frames.range_hint);
        assert_eq!(frames.alloc_from(1, FRAME, HIGH, u64::MAX), None);
        assert_eq!((frames.free, frames.hint, frames.range_hint), before);
        frames.free(FRAME, 4);
        assert_eq!(
            frames
                .alloc_from(1, FRAME, HIGH, u64::MAX)
                .or_else(|| frames.alloc(1, FRAME, HIGH)),
            Some(FRAME)
        );
    }

    #[test]
    fn bounded_range_rounds_edges_and_preserves_alignment() {
        let mut bits = [0; Frames::words_for(16 * FRAME)];
        let mut frames = Frames::new(&mut bits);
        frames.release(0, 16 * FRAME);
        assert_eq!(
            frames.alloc_from(2, 4 * FRAME, FRAME + 1, 7 * FRAME),
            Some(4 * FRAME)
        );
        assert_eq!(frames.alloc_from(2, FRAME, 6 * FRAME, 7 * FRAME + 1), None);
        assert_eq!(frames.alloc_from(1, FRAME, 9 * FRAME, 8 * FRAME), None);
        assert_eq!(frames.free_frames(), 14);
    }

    #[test]
    fn alloc_align_ceiling_free() {
        let mut bits = [0u64; Frames::words_for(64 << 20)];
        let mut fr = Frames::new(&mut bits);
        assert_eq!(fr.free_frames(), 0);
        fr.release(0x1000, 0x9f000);
        fr.release(0x10_0000 + 1, 64 << 20); // the partial first frame stays used
        let free0 = fr.free_frames();
        assert_eq!(free0, 0x9e + (64 << 20) / FRAME - 0x101);
        // Below 1 MiB.
        let low = fr.alloc(1, FRAME, 0x10_0000).unwrap();
        assert!(low < 0x10_0000 && low >= 0x1000);
        // 2 MiB aligned.
        let big = fr.alloc(512, 2 << 20, u64::MAX).unwrap();
        assert_eq!(big % (2 << 20), 0);
        assert_eq!(fr.free_frames(), free0 - 513);
        fr.free(big, 512);
        fr.free(low, 1);
        assert_eq!(fr.free_frames(), free0);
        // Reserving a free range takes it out; reserving twice is harmless.
        fr.reserve(0x20_0000, 0x40_0000);
        fr.reserve(0x20_0000, 0x40_0000);
        assert_eq!(fr.free_frames(), free0 - 512);
        // Nothing that big.
        assert_eq!(fr.alloc(1 << 20, FRAME, u64::MAX), None);
        // Word-straddling ranges.
        fr.reserve(0x3f000, 0x41000 + 64 * FRAME);
        assert_eq!(fr.free_frames(), free0 - 512 - 66);
        fr.release(0x3f000, 0x41000 + 64 * FRAME);
        assert_eq!(fr.free_frames(), free0 - 512);
        // Exhaust and recover.
        let mut n = 0;
        while fr.alloc(1, FRAME, u64::MAX).is_some() {
            n += 1;
        }
        assert_eq!(n, free0 - 512);
        assert_eq!(fr.free_frames(), 0);
    }
}
