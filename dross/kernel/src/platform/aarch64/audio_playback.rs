// SPDX-License-Identifier: GPL-2.0-only
//! J413 speaker playback capsule: writable ADMAC, MCA, MCA switch and NCO
//! windows, the ADMAC IRQ and a translated DMA group on SIO DART stream 2.
//! Issued only when the boot's init.conf names `@hardware/apple-audio-playback`;
//! it is then registered before the SID2 deny capsule, which needs the whole
//! SIO DART and is therefore not issued in the same boot. AP88 stays with the
//! audio cutoff capsules: this grants no amplifier shutdown control.
#[path = "audio_transport_inventory.rs"]
mod inventory;
// The included inventory resolves `super::pmgr`.
#[allow(unused_imports)]
use super::pmgr;
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;

/// Matched with or without the move marker (`@!`) init.conf uses for sole owners.
pub const NAME: &[u8] = b"hardware/apple-audio-playback=";
const WINDOWS: [(&str, u64, u64); 4] = [
    ("admac", 0x238200000, 0x34000),
    ("mca", 0x238400000, 0x18000),
    ("switch", 0x238300000, 0x30000),
    ("nco", 0x23b044000, 0x14000),
];
const ADMAC_IRQ: u32 = 760;
/// The inventory checks the device tree's dma-channels against this.
const ADMAC_CHANNELS: u32 = 24;
const SIO_DART: (u64, u32) = (0x235004000, 2);
const SIO_DART_IRQ: u32 = 769;
const SIO_ADMA_POWER: u64 = bootinfo::apple_pmgr::BASE + 0x2a8;

fn requested() -> bool {
    super::boot::INIT_CONFIG
        .get()
        .is_some_and(|c| c.windows(NAME.len()).any(|w| w == NAME))
}

pub(super) fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !requested() {
        return;
    }
    if let Err(reason) = inventory::inspect(tree, crate::mem::overlaps_ram) {
        crate::println!("audio-playback: unavailable: {reason:?}");
        return;
    }
    let group = match crate::iommu::register_admac(SIO_ADMA_POWER, WINDOWS[0].1, ADMAC_CHANNELS, SIO_DART, SIO_DART_IRQ) {
        Ok(group) => group,
        Err(error) => {
            crate::println!("audio-playback: SIO DART stream 2 unavailable: {error:?}");
            return;
        }
    };
    let mut description =
        String::from("chip 33042\nboard apple,j413\nprofile j413-speaker-playback-v1\n");
    let mut grants = Vec::new();
    for (name, base, size) in WINDOWS {
        super::devices::delegate_mmio_window(base, size);
        description.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size {size}\n"));
        grants.push(Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base,
            size,
        }))));
    }
    description.push_str(&format!("@irq\nirq {ADMAC_IRQ}\n@dma\ndma {group}\ngranule 16384\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Irq,
        base: ADMAC_IRQ as u64,
        size: 1,
    }))));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::SocDma,
        base: group,
        size: 1,
    }))));
    let (producer, consumer) = crate::ipc::ChannelEnd::pair();
    producer
        .write(crate::ipc::Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("audio playback descriptor"));
    text.push_str("@hardware/apple-audio-playback\n");
    // DUPLICATE: init may keep the capsule for a restartable `service` owner.
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
    ));
}
