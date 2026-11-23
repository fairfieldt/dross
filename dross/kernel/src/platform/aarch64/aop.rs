// SPDX-License-Identifier: GPL-2.0-or-later
//! J413 always-on processor capsule: the AOP's ASC, mailbox and bootargs SRAM,
//! the AOP-side ADMAC the internal microphones stream through, and one
//! translated DMA group on the AOP DART (stream 0 the coprocessor, stream 10
//! its ADMAC, sharing a table). Issued for the J413 AOP boot profile.
//! Addresses: Asahi Linux t8112.dtsi (aop, aop_mbox, aop_dart, aop_admac).
//! None of this is shared with the SIO audio path (speakers, jack).
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;

const WINDOWS: [(&str, u64, u64); 4] = [
    ("asc", 0x2_4a40_0000, 0x4000),
    ("mailbox", 0x2_4a40_8000, 0x4000),
    ("nub", 0x2_4ac0_0000, 0x1e_0000),
    ("admac", 0x2_4a98_0000, 0x3_4000),
];
const CPU_CONTROL: u64 = 0x2_4a40_0044;
const DART: u64 = 0x2_4a80_8000;
const DART_IRQ: u32 = 338;
const STREAMS: [u32; 2] = [0, 10];

fn inspect(tree: &fdt::Fdt<'_>) -> Result<(), &'static str> {
    let soc = tree.find_node("/soc").ok_or("missing soc")?;
    if soc.property("ranges").is_none_or(|p| !p.value.is_empty())
        || soc.property("#address-cells").map(|p| p.value) != Some(&[0, 0, 0, 2])
        || soc.property("#size-cells").map(|p| p.value) != Some(&[0, 0, 0, 2])
        || soc.property("status").is_some_and(|p| !matches!(p.as_str(), Some("ok" | "okay")))
    {
        return Err("unexpected SoC mapping");
    }
    // The supported hallow DT omits AOP devices. On J413 the profile supplies
    // that fixed inventory; reject a tree that describes another use of it.
    for (_, base, size) in WINDOWS.into_iter().chain([("dart", DART, 0x4000)]) {
        if crate::mem::overlaps_ram(base, size) {
            return Err("AOP registers overlap RAM");
        }
        if soc.children().filter_map(|n| n.reg()).flatten().any(|r| {
            let start = r.starting_address as u64;
            start < base + size && start.saturating_add(r.size.unwrap_or(1) as u64) > base
        }) {
            return Err("AOP registers overlap the SoC inventory");
        }
    }
    Ok(())
}

pub(super) fn resources(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if let Err(reason) = inspect(tree) {
        crate::println!("aop: unavailable: {reason}");
        return;
    }
    // What iBoot left: the owner refuses a running AOP, and the domain a DART with other streams enabled.
    let dart = crate::mem::map_mmio(DART, 0x4000);
    crate::println!(
        "aop: CPU control {:#x}, DART streams enabled {:#x}, locked {}",
        dross_abi::io::read32(crate::mem::map_mmio(CPU_CONTROL, 4)),
        dross_abi::io::read32(dart + 0xc00),
        dross_abi::io::read32(dart + 0x200) & 1,
    );
    let streams = STREAMS.iter().map(|&sid| (DART, sid)).collect();
    let group = match crate::iommu::register_asc_streams(CPU_CONTROL, streams, DART_IRQ) {
        Ok(group) => group,
        Err(error) => {
            crate::println!("aop: DART unavailable: {error:?}");
            return;
        }
    };
    let mut description = String::from("chip 33042\nboard apple,j413\nprofile j413-aop-v1\n");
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
    description.push_str(&format!("@dma\ndma {group}\ngranule 16384\n"));
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::SocDma,
        base: group,
        size: 1,
    }))));
    let (producer, consumer) = crate::ipc::ChannelEnd::pair();
    producer
        .write(crate::ipc::Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("AOP descriptor"));
    text.push_str("@hardware/apple-aop\n");
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        // DUPLICATE: init reads the capsule once and gives each run of the owner, a restartable service, its grants.
        rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE,
    ));
    crate::println!("aop: J413 AOP capsule issued");
}
