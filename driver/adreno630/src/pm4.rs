// SPDX-License-Identifier: GPL-2.0-only
//! A6xx type-7 packets (Linux v6.12 adreno_gpu.h / adreno_pm4.xml).
//! Command sources and destinations must belong to the trusted driver owner.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Extent,
    Alignment,
    TooLarge,
    Destination,
    Output,
}

pub(crate) fn packet(op: u8, count: usize) -> Result<u32, Error> {
    if op > 0x7f || count > 0x3fff {
        return Err(Error::TooLarge);
    }
    // Type-7 fields carry odd parity over the count and opcode respectively.
    let parity = |n: u32| (n.count_ones() ^ 1) & 1;
    Ok(0x7000_0000 | count as u32 | (parity(count as u32) << 15) | ((op as u32) << 16) | (parity(op as u32) << 23))
}

/// A previously mapped owner buffer in the GPU's scoped SMMU domain. Creating
/// this value does not itself establish the mapping.
#[derive(Clone, Copy, Debug)]
pub struct Buffer {
    base: u64,
    bytes: u64,
}
impl Buffer {
    pub fn extent(self) -> (u64, u64) {
        (self.base, self.bytes)
    }
    pub fn new(base: u64, bytes: u64) -> Result<Self, Error> {
        if base & 3 != 0 || bytes & 3 != 0 {
            return Err(Error::Alignment);
        }
        if bytes == 0 || base.checked_add(bytes).is_none() {
            return Err(Error::Extent);
        }
        Ok(Self { base, bytes })
    }
    pub(crate) fn address(self, offset: u64, bytes: u64) -> Result<u64, Error> {
        if offset & 3 != 0 {
            return Err(Error::Alignment);
        }
        if bytes == 0 || offset.checked_add(bytes).is_none_or(|end| end > self.bytes) {
            return Err(Error::Destination);
        }
        Ok(self.base + offset)
    }
}

/// Build a command-processor memory write into an owned mapped destination.
/// This proves CP submission/fencing, not shader or raster acceleration.
pub fn write(dst: Buffer, offset: u64, values: &[u32], out: &mut [u32]) -> Result<usize, Error> {
    let count = values.len().checked_add(2).ok_or(Error::TooLarge)?;
    let header = packet(0x3d, count)?;
    let address = dst.address(offset, values.len() as u64 * 4)?;
    if out.len() < count + 1 {
        return Err(Error::Output);
    }
    out[0] = header;
    out[1] = address as u32;
    out[2] = (address >> 32) as u32;
    out[3..count + 1].copy_from_slice(values);
    Ok(count + 1)
}

/// Linux a6xx_submit's CP_INDIRECT_BUFFER_PFE envelope. The count is in
/// dwords, while the source extent and offset are bytes. This helper does not
/// establish executable DMA ownership or validate the command program.
pub fn indirect(src: Buffer, offset: u64, words: u32, out: &mut [u32]) -> Result<usize, Error> {
    let address = src.address(offset, u64::from(words) * 4)?;
    // Mesa26.1.6 adreno_pm4.xml defines CP_INDIRECT_BUFFER_2_IB_SIZE as20bits.
    if words >= 1 << 20 {
        return Err(Error::TooLarge);
    }
    if out.len() < 4 {
        return Err(Error::Output);
    }
    out[..4].copy_from_slice(&[packet(0x3f, 3)?, address as u32, (address >> 32) as u32, words]);
    Ok(4)
}

/// No GPU command must wait forever for an owner-supplied completion word.
/// `now_ns` and `read` must be actual device-visible reads in a native backend.
pub fn wait_fence(
    mut read: impl FnMut() -> u32,
    mut now_ns: impl FnMut() -> u64,
    expected: u32,
    timeout_ns: u64,
) -> bool {
    let start = now_ns();
    loop {
        if read() == expected {
            return true;
        }
        if now_ns().wrapping_sub(start) >= timeout_ns {
            return false;
        }
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn memwrite_contains_64_bit_iova_and_odd_parity() {
        let mut out = [0; 5];
        let n = write(Buffer::new(0x1_1234_0000, 4096).unwrap(), 8, &[0xdeadbeef, 0x1234], &mut out).unwrap();
        assert_eq!(n, 5);
        assert_eq!(&out[1..], &[0x12340008, 1, 0xdeadbeef, 0x1234]);
        let h = out[0];
        assert_eq!(h >> 28, 7);
        assert_eq!(((h & 0x3fff).count_ones() + ((h >> 15) & 1)) & 1, 1);
        assert_eq!((((h >> 16) & 0x7f).count_ones() + ((h >> 23) & 1)) & 1, 1);
    }
    #[test]
    fn reject_escape_and_overflow_before_changing_output() {
        let b = Buffer::new(0x1000, 4096).unwrap();
        let mut out = [0x55; 5];
        assert_eq!(write(b, 4092, &[1, 2], &mut out), Err(Error::Destination));
        assert_eq!(out, [0x55; 5]);
        assert!(Buffer::new(u64::MAX - 3, 8).is_err());
        assert_eq!(write(b, 1, &[1], &mut out), Err(Error::Alignment));
        assert_eq!(write(b, 0, &[], &mut out), Err(Error::Destination));
    }
    #[test]
    fn fence_timeout_and_timer_wrap() {
        let mut t = u64::MAX - 2;
        assert!(!wait_fence(
            || 0,
            || {
                t = t.wrapping_add(1);
                t
            },
            1,
            5
        ));
        assert!(wait_fence(|| 7, || 0, 7, 0));
    }
    #[test]
    fn indirect_checks_byte_extent_and_dword_count_without_partial_output() {
        let src = Buffer::new(0x1_12340000, 4096).unwrap();
        let mut out = [0x55; 4];
        assert_eq!(indirect(src, 4088, 3, &mut out), Err(Error::Destination));
        assert_eq!(out, [0x55; 4]);
        assert_eq!(indirect(src, 0, 0, &mut out), Err(Error::Destination));
        indirect(src, 4088, 2, &mut out).unwrap();
        assert_eq!(out, [packet(0x3f, 3).unwrap(), 0x12340ff8, 1, 2]);
        assert_eq!(indirect(Buffer::new(0x1000, 1 << 24).unwrap(), 0, 1 << 20, &mut out), Err(Error::TooLarge));
    }
}

/// Flush GPU caches, write a completion value, and request a timestamp IRQ.
/// Linux v6.12 a6xx_submit uses CACHE_FLUSH_TS=4 plus CP_EVENT_WRITE IRQ bit31.
pub fn fence(dst: Buffer, offset: u64, sequence: u32, out: &mut [u32]) -> Result<usize, Error> {
    let address = dst.address(offset, 4)?;
    if out.len() < 5 {
        return Err(Error::Output);
    }
    out[..5].copy_from_slice(&[packet(0x46, 4)?, 4 | (1 << 31), address as u32, (address >> 32) as u32, sequence]);
    Ok(5)
}
