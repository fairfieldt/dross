//! The Quadra 800's built-in NCR53C9x/FAS100A ESP SCSI controller, as a single user driver grant.
//!
//! QEMU's q800 machine maps the ESP register bank at `0x5001_0000` (16 bytes per register) and its
//! pseudo-DMA port at `0x5001_0100`, both in one 4 KiB page. The controller has no bus-mastering
//! DMA here: the driver copies each byte through the PDMA port in software. The kernel therefore
//! delegates only this page and no physical-memory or interrupt resource. The driver polls status.
pub const BASE: u64 = 0x5001_0000;
pub const BYTES: u64 = 0x1000;

/// Whether `physical..physical + length` lies inside the delegated ESP page.
pub fn allows(physical: u64, length: u64) -> bool {
    length != 0
        && physical >= BASE
        && physical
            .checked_add(length)
            .is_some_and(|end| end <= BASE + BYTES)
}
