// SPDX-License-Identifier: GPL-2.0-or-later
//! Nondestructive levels for the reserved PCIe sources, including masked SVC.
//! Aurora fc0a0695 irq-apple-aic.c HW_STATE layout; source hash archived in
//! results/apple-m2/20261110-preflight/wifi-cold-native-bridge/aic-reference.json.
//! Same bounded layout as aic_sio.rs. No arm, ACK or mask write API.
#[derive(Clone, Copy)]
pub(crate) struct PcieFaultSources {
    address: u64,
    /// The first source of the first HW_STATE word read, and which bits of the two words are the PCIe group's.
    first: u32,
    masks: [u32; 2],
}
impl PcieFaultSources {
    /// `reserved`: the PCIe group's sources (port, DART, MSI vectors, from the tree); they must fall within two
    /// adjacent HW_STATE words and below `sources`.
    pub(crate) fn new(
        base: u64,
        bytes: u64,
        maximum: u32,
        sources: u32,
        reserved: impl Iterator<Item = u32> + Clone,
    ) -> Option<Self> {
        let high = reserved.clone().max()?;
        let first = reserved.clone().min()? / 32 * 32;
        if base & 3 != 0
            || maximum == 0
            || maximum > 4096
            || maximum % 32 != 0
            || sources > maximum
            || sources <= high
            || high - first >= 64
        {
            return None;
        }
        let mut masks = [0; 2];
        for source in reserved {
            masks[((source - first) / 32) as usize] |= 1 << ((source - first) % 32);
        }
        let offset = 0x2000 + 4 * maximum as u64 + 4 * (maximum as u64 / 8) + 4 * (first as u64 / 32);
        if offset + 8 > bytes {
            return None;
        }
        base.checked_add(offset + 8)?;
        Some(Self {
            address: base.checked_add(offset)?,
            first,
            masks,
        })
    }
    pub(crate) fn asserted(&self) -> Option<u32> {
        dross_abi::io::device_fence();
        let first = dross_abi::io::read32(self.address) & self.masks[0];
        let second = dross_abi::io::read32(self.address + 4) & self.masks[1];
        dross_abi::io::device_fence();
        if first != 0 {
            Some(self.first + first.trailing_zeros())
        } else if second != 0 {
            Some(self.first + 32 + second.trailing_zeros())
        } else {
            None
        }
    }
}
