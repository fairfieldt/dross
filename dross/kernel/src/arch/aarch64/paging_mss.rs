// SPDX-License-Identifier: GPL-2.0-only
//! Fixed kernel-only MSS/SMEM NC windows. Not registered or callable until review.
//! Include as a child of paging.rs so private table installation stays local.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MssRange {
    Mba,
    Mpss,
    Smem,
}
impl MssRange {
    fn extent(self) -> (u64, u64) {
        match self {
            Self::Mba => (0x96600000, 0x200000),
            Self::Mpss => (0x8e000000, 0x7800000),
            Self::Smem => (0x86000000, 0x200000),
        }
    }
}
/// # Safety
/// Caller admitted the complete exact FDT no-map reservation and allocator
/// exclusion, owns the exclusive MSS lifecycle and accepted finite guard. This
/// only installs private NC/NX PTEs: it never touches target payloads or creates
/// data access/write authority. Actual MBA/MPSS secure ownership receipts and
/// SMEM lock/epoch custody remain mandatory at their later access methods.
/// No user Memory, physical allocation or initial HLOS proof is created here.
pub(crate) unsafe fn map_mss(range: MssRange) -> Result<u64, Error> {
    let (base, bytes) = range.extent();
    if !ready() {
        return Err(Error::InvalidArgs);
    }
    if !mem::firmware_ram(base, bytes)? {
        return Err(Error::AccessDenied);
    }
    let _lock = MMIO_LOCK.lock();
    // Validate all aliases/PTEs before publishing the first new writable mapping.
    for page in (base..base + bytes).step_by(4096) {
        let par: u64;
        unsafe {
            asm!("at s1e1r, {va}","isb","mrs {par}, par_el1",va=in(reg)mem::virt(page),par=out(reg)par)
        }
        if par & 1 == 0 {
            return Err(Error::AccessDenied);
        }
        let entry = leaf_slot(kernel_map_root(), DEVICE_MAP + page, || {
            mem::try_alloc_phys_zeroed(1)
        })?;
        let value = page | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN;
        unsafe {
            if *entry != 0 && *entry != value {
                return Err(Error::Busy);
            }
        }
    }
    for page in (base..base + bytes).step_by(4096) {
        let entry = leaf_slot(kernel_map_root(), DEVICE_MAP + page, || {
            mem::try_alloc_phys_zeroed(1)
        })?;
        unsafe { *entry = page | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN }
    }
    after_install(0, false);
    // Mapping never reads, clears or maintains firmware/shared payloads. Data
    // writes require the separate current HLOS/shared VMID and scope receipts.
    Ok(DEVICE_MAP + base)
}
