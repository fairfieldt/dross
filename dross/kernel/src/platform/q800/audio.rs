//! QEMU Quadra 800 Apple Sound Chip (ASC/EASC) board grant.
//!
//! QEMU's q800 machine instantiates its built-in Apple Sound Chip as `apple-sound-chip` at
//! `IO_BASE + 0x14000` (`0x5001_4000`) and maps 8 KiB: FIFO A at `+0x000`, FIFO B at `+0x400`,
//! control registers at `+0x800`, and the EASC extended registers at `+0xf00`/`+0xf20`. The
//! `q800-audio` service owns this window and programs the chip; the kernel only delegates the
//! two page-aligned pages so a restart receives the same device grant. There is no DMA or
//! interrupt grant here: the chip streams through its FIFOs and the driver polls their status.
use crate::memory::Memory;

/// Physical base of the ASC/EASC register and FIFO window on QEMU's q800.
pub const BASE: u64 = 0x5001_4000;
/// QEMU's ASC `ASC_SIZE` (8 KiB, two 4 KiB pages).
pub const SIZE: u64 = 0x2000;

/// Whether users may map this physical range as device memory (`Memory::device`).
pub fn range_allowed(physical: u64, length: u64) -> bool {
    let Some(end) = physical.checked_add(length) else { return false };
    length != 0 && physical >= BASE && end <= BASE + SIZE
}

/// The chip's two device pages as a Memory object; q800/mod.rs wraps it in the bootstrap grant.
pub fn memory() -> Memory {
    Memory::device(BASE, SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_asc_window_is_delegated() {
        assert!(range_allowed(BASE, 1));
        assert!(range_allowed(BASE, SIZE));
        assert!(range_allowed(BASE + 0xf00, 0x40));
        assert!(!range_allowed(BASE - 1, SIZE));
        assert!(!range_allowed(BASE, SIZE + 1));
        assert!(!range_allowed(BASE, 0));
        assert!(!range_allowed(0x5000_c000, 0x1000), "the SCC stays its own grant");
        assert!(!range_allowed(u64::MAX, 2));
    }
}
