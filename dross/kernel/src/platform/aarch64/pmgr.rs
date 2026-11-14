// SPDX-License-Identifier: MIT
//! One trusted userspace owner gets the PMGR state page. CPU-start registers,
//! other PMGR pages and off/reset operations are not part of this capsule.
#[path = "pmgr_inventory.rs"]
mod inventory;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use bootinfo::apple_pmgr::{BASE, PAGE_BYTES, TOPOLOGY};
use dross_abi::rights;

pub(super) fn validate_inventory(fdt: &fdt::Fdt<'_>) -> Result<(), &'static str> {
    inventory::validate(fdt)
}

pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    // Other platforms do not have this capsule; a mismatched Apple inventory
    // is left unavailable rather than aborting unrelated hardware bring-up.
    if !fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    }) {
        return;
    }
    if let Err(reason) = validate_inventory(fdt) {
        crate::println!("pmgr: inventory unavailable: {reason}");
        return;
    }
    if crate::mem::overlaps_ram(BASE, PAGE_BYTES) {
        return;
    }
    super::devices::delegate_mmio_window(BASE, PAGE_BYTES);
    let description =
        format!("chip 33042\n@mmio\nbase {BASE}\nsize {PAGE_BYTES}\ntopology {TOPOLOGY}\n");
    let Some(resource)=super::pmgr_owner::LEDGER.issue() else {return;};
    // DUPLICATE lets init keep the grant and give it to each run of the owner
    // service; only the live claimant (pmgr_owner) can write through it.
    let grant=Entry::with_rights(Object::Resource(resource),rights::READ|rights::WRITE|rights::TRANSFER|rights::DUPLICATE);
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), alloc::vec![grant]))
        .unwrap_or_else(|_| panic!("PMGR bootstrap descriptor"));
    text.push_str("@hardware/apple-pmgr\n");
    handles.push(Entry::new(Object::Channel(consumer)));
}
