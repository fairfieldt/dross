// SPDX-License-Identifier: GPL-2.0-or-later
//! The native adapter's exact halfword MSE-only store, also run over CPU RAM.
/// # Safety
/// `address` must point to a writable, naturally aligned COMMAND halfword in
/// the caller's admitted root or Wi-Fi ECAM page. This stores exactly2, so it
/// does not replay the adjacent PCI_STATUS W1C halfword or enable BME.
pub(super) unsafe fn memory_enable(address: u64) {
    // SAFETY: the caller owns and validates the exact mapped COMMAND address.
    unsafe {
        core::arch::asm!("strh {value:w}, [{address}]", value = in(reg) 2u32, address = in(reg) address, options(nostack, preserves_flags));
    }
}
