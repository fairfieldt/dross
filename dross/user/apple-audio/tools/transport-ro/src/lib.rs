// SPDX-License-Identifier: GPL-2.0-only
//! Private RO observations, never device readiness or transport authority.
#![no_std]
extern crate alloc;
#[path = "../../../../../kernel/src/platform/aarch64/pmgr_inventory.rs"]
mod power_inventory;
mod pmgr {
    pub(super) fn validate_inventory(tree: &fdt::Fdt<'_>) -> Result<(), &'static str> {
        super::power_inventory::validate(tree)
    }
}
#[path = "../../../../../kernel/src/platform/aarch64/audio_transport_inventory.rs"]
pub mod inventory;
#[cfg(feature = "native")]
pub mod native;
pub mod read;
pub mod snapshot;
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
