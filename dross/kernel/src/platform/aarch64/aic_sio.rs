// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed masked SIO fault-level view, independent of AP routing and DAIF.
//! Linux 067c5c24 irq-apple-aic.c:132-153 describes HW_STATE after the four
//! software/mask bitmaps. This observes a level, not a history of short pulses.
use dross_abi::io;
#[derive(Clone, Copy)]
pub(crate) struct SioFaultSource { address: u64 }
impl SioFaultSource {
    pub(crate) fn new(base: u64, bytes: u64, maximum: u32, sources: u32) -> Option<Self> {
        if maximum == 0 || maximum > 4096 || maximum % 32 != 0 || sources > maximum || sources <= 769 {
            return None;
        }
        let offset = 0x2000 + 4 * maximum as u64 + 4 * (maximum as u64 / 8) + 4 * (769 / 32);
        if offset + 4 > bytes { return None; }
        Some(Self { address: base.checked_add(offset)? })
    }
    pub(crate) fn asserted(&self) -> bool {
        io::device_fence();
        let level = io::read32(self.address) & (1 << (769 % 32)) != 0;
        io::device_fence();
        level
    }
}
