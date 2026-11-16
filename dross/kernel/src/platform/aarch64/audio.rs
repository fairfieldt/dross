// SPDX-License-Identifier: GPL-2.0-only
//! Read-only codec inventory inputs for one trusted native owner. This grants
//! no speaker output, writable pinctrl, DMA, MCA or independent power control.
#[path = "audio_inventory.rs"]
mod inventory;
use super::pmgr;
use crate::{
    ipc::{ChannelEnd, Message},
    memory::Memory,
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;

pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    }) {
        return;
    }
    if let Err(reason) = inventory::validate(fdt) {
        crate::println!("audio: inventory unavailable: {reason}");
        return;
    }
    if inventory::I2C_BASES
        .into_iter()
        .chain([inventory::PINCTRL_BASE])
        .any(|base| crate::mem::overlaps_ram(base, inventory::VIEW_BYTES))
    {
        return;
    }
    let mut description = format!(
        "chip 33042\nboard apple,j413\nprofile {}\nref-clock-hz 24000000\nbus-clock-hz 400000\ncodec-address-provenance pinned-j413-dts\n",
        inventory::PROFILE
    );
    let mut grants = Vec::new();
    for (name, base) in ["i2c1", "i2c3"].into_iter().zip(inventory::I2C_BASES) {
        super::devices::delegate_mmio_window(base, inventory::VIEW_BYTES);
        description.push_str(&format!(
            "@{name}\n{name}-base {base}\n{name}-size {}\n",
            inventory::VIEW_BYTES
        ));
        grants.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource {
                kind: Kind::Physical,
                base,
                size: inventory::VIEW_BYTES,
            })),
            // DUPLICATE: init replays this capsule to each run of apple-audio's service.
            rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
        ));
    }
    // Read-only Memory handle/view, deliberately not a Physical resource.
    // Memory::device itself is writable; this handle's READ|MAP|TRANSFER ceiling
    // restricts both direct maps and descendants to read-only access.
    super::devices::delegate_mmio_window(inventory::PINCTRL_BASE, inventory::VIEW_BYTES);
    description.push_str(&format!(
        "@pinctrl-ap\npinctrl-ap-base {}\npinctrl-ap-size {}\n",
        inventory::PINCTRL_BASE,
        inventory::VIEW_BYTES
    ));
    grants.push(Entry::with_rights(
        Object::Memory(Arc::new(Memory::device(
            inventory::PINCTRL_BASE,
            inventory::VIEW_BYTES,
        ))),
        rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
    ));
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("audio inventory bootstrap descriptor"));
    text.push_str("@hardware/apple-audio\n");
    handles.push(Entry::new(Object::Channel(consumer)));
}
