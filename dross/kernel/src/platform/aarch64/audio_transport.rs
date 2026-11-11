// SPDX-License-Identifier: GPL-2.0-only
//! Separate trusted RO reporter capsule; no Physical, IRQ or DMA authority.
#[path = "audio_transport_inventory.rs"]
mod inventory;
use super::pmgr;
use crate::{
    ipc::{ChannelEnd, Message},
    memory::Memory,
    object::{Entry, Object},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;
pub(super) fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Ok(windows) = inventory::inspect(tree, crate::mem::overlaps_ram) else {
        return;
    };
    let mut description = format!(
        "chip 33042\nboard apple,j413\nprofile {}\nversion 1\nnco-ref-hz {}\n",
        inventory::PROFILE,
        inventory::NCO_REF_HZ
    );
    let mut grants = Vec::new();
    for window in windows {
        super::devices::delegate_mmio_window(window.base, inventory::PAGE);
        description.push_str(&format!(
            "@{}\n{}-base {}\n{}-size {}\n",
            window.name,
            window.name,
            window.base,
            window.name,
            inventory::PAGE
        ));
        grants.push(Entry::with_rights(
            Object::Memory(Arc::new(Memory::device(window.base, inventory::PAGE))),
            inventory::RIGHTS,
        ));
    }
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("audio RO transport descriptor"));
    text.push_str("@hardware/apple-audio-transport-ro\n");
    handles.push(Entry::with_rights(Object::Channel(consumer), rights::ALL));
}
