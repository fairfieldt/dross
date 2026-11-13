// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact native OTP shadow load, also executable over ordinary CPU RAM.
/// # Safety
/// `address` must be an admitted naturally aligned halfword inside the mapped
/// READ-only BAR0 page, at a source-qualified GCI OTP shadow offset.
pub(super) unsafe fn read(address: u64) -> u16 {
    let value: u32;
    // SAFETY: the caller supplies only the validated mapped shadow address.
    unsafe {
        core::arch::asm!("ldrh {value:w}, [{address}]",value=out(reg)value,address=in(reg)address,options(nostack,preserves_flags,readonly));
    }
    value as u16
}
