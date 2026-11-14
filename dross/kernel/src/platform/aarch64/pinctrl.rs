// SPDX-License-Identifier: GPL-2.0-only
//! One trusted page-granularity owner. Only its fixed GPIO166 code may mutate
//! the bank; the private protocol never exports arbitrary pin/level access.
#[path = "pinctrl_inventory.rs"]
mod inventory;
use super::pmgr;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::rights;
static EXPORTED: AtomicBool = AtomicBool::new(false);
pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    }) {
        return;
    }
    let state = match inventory::validate(fdt) {
        Ok(v) => v,
        Err(reason) => {
            crate::println!("pinctrl: reset owner unavailable: {reason}");
            return;
        }
    };
    if crate::mem::overlaps_ram(inventory::BASE, inventory::VIEW_BYTES)
        || EXPORTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    super::devices::delegate_mmio_window(inventory::BASE, inventory::VIEW_BYTES);
    let text_body = format!(
        "chip 33042\nboard apple,j413\nprofile {}\nbase {}\nsize {}\npin {}\nactive-low 1\nnpins 213\npwren-binding {}\npwren-authority none\n@mmio\n",
        inventory::PROFILE,
        inventory::BASE,
        inventory::VIEW_BYTES,
        inventory::PIN,
        state.pwren_binding as u8
    );
    let grant = Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base: inventory::BASE,
            size: inventory::VIEW_BYTES,
        })),
        // DUPLICATE: init gives each start of apple-pinctrl its own copy (DRIVER-RESTART.md).
        rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
    );
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(text_body.into_bytes(), alloc::vec![grant]))
        .unwrap_or_else(|_| panic!("pinctrl bootstrap descriptor"));
    text.push_str("@hardware/apple-pinctrl\n");
    handles.push(Entry::new(Object::Channel(consumer)));
}
