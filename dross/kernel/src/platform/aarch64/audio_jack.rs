// SPDX-License-Identifier: GPL-2.0-only
//! J413 headphone codec reset capsule: the first page of the always-on nub pin
//! controller, whose pin 12 holds the CS42L84 in reset while low (Asahi
//! j413.dts: `reset-gpios = <&pinctrl_nub 12 GPIO_ACTIVE_HIGH>`; the codec node
//! is not in the boot device tree, so the pin is pinned from that source). One
//! trusted owner, apple-audio, writes only that pin's register. Issued only when
//! the boot's init.conf names `@hardware/apple-audio-jack`.
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::rights;

pub const NAME: &[u8] = b"hardware/apple-audio-jack=";
const BASE: u64 = 0x23d1f0000;
const NODE_BYTES: usize = 0x4000;
const VIEW_BYTES: u64 = 4096;
const NPINS: u32 = 24;
const PIN: u32 = 12;
static EXPORTED: AtomicBool = AtomicBool::new(false);

fn requested() -> bool {
    super::boot::INIT_CONFIG
        .get()
        .is_some_and(|c| c.windows(NAME.len()).any(|w| w == NAME))
}

fn validate(fdt: &fdt::Fdt<'_>) -> Result<(), &'static str> {
    let root = fdt.find_node("/").ok_or("missing root")?;
    if !root
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "apple,j413") && c.all().any(|s| s == "apple,t8112"))
    {
        return Err("requires J413/T8112");
    }
    let mut nodes = fdt.all_nodes().filter(|n| {
        n.reg()
            .and_then(|mut r| r.next())
            .is_some_and(|r| r.starting_address as u64 == BASE)
    });
    let node = nodes.next().ok_or("missing nub pin controller")?;
    if nodes.next().is_some() {
        return Err("duplicate nub pin controller");
    }
    let compatible = node
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "apple,t8112-pinctrl"));
    let size = node.reg().and_then(|mut r| r.next()).and_then(|r| r.size);
    let npins = node
        .property("apple,npins")
        .filter(|p| p.value.len() == 4)
        .map(|p| u32::from_be_bytes(p.value.try_into().unwrap()));
    let enabled = node
        .property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok");
    if !compatible || size != Some(NODE_BYTES) || npins != Some(NPINS) || !enabled {
        return Err("unexpected nub pin controller");
    }
    Ok(())
}

pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !requested() {
        return;
    }
    if let Err(reason) = validate(fdt) {
        crate::println!("audio-jack: unavailable: {reason}");
        return;
    }
    if crate::mem::overlaps_ram(BASE, VIEW_BYTES)
        || EXPORTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    super::devices::delegate_mmio_window(BASE, VIEW_BYTES);
    let description = format!(
        "chip 33042\nboard apple,j413\nprofile j413-jack-reset-v1\nbase {BASE}\nsize {VIEW_BYTES}\npin {PIN}\nactive-high 1\n@nub\n"
    );
    let grant = Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base: BASE,
            size: VIEW_BYTES,
        })),
        // DUPLICATE: init may keep it for apple-audio's `service` line.
        rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE,
    );
    let (producer, consumer) = crate::ipc::ChannelEnd::pair();
    producer
        .write(crate::ipc::Message::new(description.into_bytes(), alloc::vec![grant]))
        .unwrap_or_else(|_| panic!("audio jack descriptor"));
    text.push_str("@hardware/apple-audio-jack\n");
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
    ));
}
