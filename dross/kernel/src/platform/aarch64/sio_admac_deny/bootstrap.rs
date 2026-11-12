// SPDX-License-Identifier: GPL-2.0-only
//! Exact legacy067c J413 binding, only a fixed typed deny capability. The RO
//! inventory does not prove continuous power retention or permit any PMGR store.
use super::native;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{rights, sio_admac_deny as abi};
static ISSUED: AtomicBool = AtomicBool::new(false);
// Reuse the adopted exact twenty-window topology and all audio prerequisites.
use super::super::pmgr;
#[path = "../audio_transport_inventory.rs"]
mod inventory;
fn phandles_valid(tree: &fdt::Fdt<'_>) -> bool {
    let mut ids = Vec::new();
    for n in tree.all_nodes() {
        let Some(p) = n.property("phandle") else {
            if n.property("linux,phandle").is_some() {
                return false;
            }
            continue;
        };
        let Ok(bytes) = <&[u8; 4]>::try_from(p.value) else {
            return false;
        };
        let id = u32::from_be_bytes(*bytes);
        if id == 0
            || id == u32::MAX
            || ids.contains(&id)
            || n.property("linux,phandle")
                .is_some_and(|a| a.value != p.value)
            || ids.try_reserve(1).is_err()
        {
            return false;
        }
        ids.push(id);
    }
    true
}
pub(super) fn admitted(tree: &fdt::Fdt<'_>) -> bool {
    inventory::inspect(tree, crate::mem::overlaps_ram).is_ok()
        && phandles_valid(tree)
        && crate::iommu::sio_available()
        && !crate::mem::overlaps_ram(0x235004000, 0x4000)
}
pub(crate) fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !admitted(tree) || !crate::iommu::reserve_sio() {
        return;
    }
    if ISSUED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if !native::register() { return; }
    let grant = Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::SioAdmacDeny,
            base: abi::SCOPE,
            size: 1,
        })),
        rights::READ | rights::WRITE | rights::TRANSFER,
    );
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(
            b"chip 33042\nboard apple,j413\nprofile j413-sio-sid2-deny-v1\nversion 1\n@deny\n"
                .to_vec(),
            alloc::vec![grant],
        ))
        .unwrap_or_else(|_| panic!("SIO SID2 deny descriptor"));
    text.push_str("@hardware/apple-sio-admac-deny\n");
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        rights::READ | rights::WAIT | rights::TRANSFER,
    ));
}
