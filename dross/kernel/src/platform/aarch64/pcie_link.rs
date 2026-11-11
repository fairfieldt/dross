// SPDX-License-Identifier: GPL-2.0-or-later
//! Bootstrap scope for one trusted Wi-Fi/Bluetooth cold-link sequencer.
//! Root ECAM is writable for the fixed type-1 bus register at 0x18 only in the
//! trusted carrier. Wi-Fi ECAM permits fixed BAR0/BAR2 size/restore words at
//! 0x10/0x14/0x18/0x1c with COMMAND0; Bluetooth stays read-only. These are code
//! restrictions within page-granular grants, not per-register kernel ACLs.
//! No IRQ, DMA, DART, MSI or independent PMGR/GPIO/SMC owner.
use super::pcie_link_inventory as inventory;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;

pub(super) fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let inventory = match inventory::inspect(tree) {
        Ok(value) => value,
        Err(inventory::Error::ReadOnly(super::pcie_inventory::layout::Error::NotJ413)) => return,
        Err(error) => {
            crate::println!("apple-pcie-link: capsule unavailable: {error:?}");
            return;
        }
    };
    if inventory
        .windows
        .iter()
        .any(|w| crate::mem::overlaps_ram(w.base, inventory::PAGE))
    {
        crate::println!("apple-pcie-link: physical window overlaps RAM");
        return;
    }
    let mut description = format!(
        "chip 33042\nboard apple,j413\nprofile {}\nversion {}\nradio-power-provenance pinned-j413-source-smc13\nradio-power-dtb-binding {}\npower-domain-bindings {}\n",
        inventory::PROFILE,
        inventory::VERSION,
        inventory.pwren_binding as u8,
        inventory.power_domain_count,
    );
    let mut grants = Vec::new();
    for window in inventory.windows {
        super::devices::delegate_mmio_window(window.base, inventory::PAGE);
        description.push_str(&format!(
            "@{}\n{}-base {}\n{}-size {}\n",
            window.name,
            window.name,
            window.base,
            window.name,
            inventory::PAGE,
        ));
        let access = if window.writable {
            rights::READ | rights::WRITE | rights::TRANSFER
        } else {
            rights::READ | rights::DUPLICATE | rights::TRANSFER
        };
        grants.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base: window.base,
                size: inventory::PAGE,
            })),
            access,
        ));
    }
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("Apple PCIe link bootstrap descriptor"));
    text.push_str("@hardware/apple-pcie-link\n");
    handles.push(Entry::new(Object::Channel(consumer)));
}
