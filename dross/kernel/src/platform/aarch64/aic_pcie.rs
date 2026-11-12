// SPDX-License-Identifier: GPL-2.0-or-later
//! Nondestructive levels for the reserved PCIe sources, including masked SVC.
//! Aurora fc0a0695 irq-apple-aic.c HW_STATE layout; source hash archived in
//! results/apple-m2/20261110-preflight/wifi-cold-native-bridge/aic-reference.json.
//! Same bounded layout as aic_sio.rs. No arm, ACK or mask write API.
#[derive(Clone, Copy)]
pub(crate) struct PcieFaultSources {
    address: u64,
}
impl PcieFaultSources {
    pub(crate) fn new(base: u64, bytes: u64, maximum: u32, sources: u32) -> Option<Self> {
        if base & 3 != 0
            || maximum == 0
            || maximum > 4096
            || maximum % 32 != 0
            || sources > maximum
            || sources <= 824
        {
            return None;
        }
        let offset = 0x2000 + 4 * maximum as u64 + 4 * (maximum as u64 / 8) + 4 * (781 / 32);
        if offset + 8 > bytes {
            return None;
        }
        base.checked_add(offset + 8)?;
        Some(Self {
            address: base.checked_add(offset)?,
        })
    }
    pub(crate) fn asserted(&self) -> Option<u32> {
        dross_abi::io::device_fence();
        let first = dross_abi::io::read32(self.address) & 0xfe006000;
        let second = dross_abi::io::read32(self.address + 4) & 0x01ffffff;
        dross_abi::io::device_fence();
        if first != 0 {
            Some(768 + first.trailing_zeros())
        } else if second != 0 {
            Some(800 + second.trailing_zeros())
        } else {
            None
        }
    }
}
