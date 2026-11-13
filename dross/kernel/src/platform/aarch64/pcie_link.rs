// SPDX-License-Identifier: GPL-2.0-or-later
//! Bootstrap scope for one trusted Wi-Fi/Bluetooth cold-link sequencer.
//! The trusted carrier uses root/Wi-Fi ECAM for fixed bus, measured BAR,
//! bridge-window, selector and MSE-only actions. Bluetooth and one fixed4KiB
//! BAR0 chip-register page stay read-only for the cold-link sequence; the
//! Wi-Fi driver receives separate whole-BAR0 and BAR2 windows. ECAM/port restrictions are code
//! restrictions within page-granular grants, not per-register kernel ACLs.
//! DART is exclusively kernel-owned; profile6 exports no DART page.
//! No IRQ, DMA, MSI or independent PMGR/GPIO/SMC owner.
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
    // Wi-Fi driver windows: the whole BAR0 register block and BAR2 device
    // memory at the fixed measured placement (bus c0000000 -> CPU 6c0000000).
    // Device DMA stays behind the kernel-owned DART domain.
    for (name, base, size) in [("bar0rw", 0x6c1000000u64, 0x10000u64), ("tcm", 0x6c0000000, 0x1000000)] {
        super::devices::delegate_posted_window(base, size);
        description.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size {size}\n"));
        grants.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size })),
            rights::READ | rights::WRITE | rights::TRANSFER,
        ));
    }
    // The Wi-Fi function's MSI: the first vector of msi-ranges <&aic 0 793 1 32>. It binds under the PCIe
    // fault scope, so a link fault masks it.
    description.push_str("@wifi-irq\nwifi-irq 793\n");
    grants.push(Entry::with_rights(
        Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: 793, size: 1 })),
        rights::READ | rights::WRITE | rights::TRANSFER,
    ));
    // The loader's per-device Wi-Fi data (m1n1 dt_set_wifi): MAC and
    // calibration for the firmware, hex-encoded.
    if let Some(node) = tree.find_node("/soc/pcie@690000000/pci@0,0/wifi@0,0") {
        for (property, name) in [("local-mac-address", "wifi-mac"), ("brcm,cal-blob", "wifi-cal")] {
            if let Some(value) = node.property(property).map(|p| p.value).filter(|v| !v.is_empty() && v.len() <= 8192) {
                description.push_str(name);
                description.push(' ');
                for b in value {
                    description.push_str(&format!("{b:02x}"));
                }
                description.push('\n');
            }
        }
    }
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("Apple PCIe link bootstrap descriptor"));
    text.push_str("@hardware/apple-pcie-link\n");
    handles.push(Entry::new(Object::Channel(consumer)));
    bluetooth(tree, text, handles);
}

/// The Bluetooth function (01:00.1) for its own driver process: its ECAM page writable (the cold-link
/// sequence keeps its own read-only view), room for its BARs above Wi-Fi's (bus c2000000 and
/// c3000000), and the loader's address and calibration (m1n1 dt_set_bluetooth). The DART domain, the
/// root port and the chip's power stay with the link owner.
fn bluetooth(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let mut description = String::new();
    let mut grants = Vec::new();
    for (name, base, size, posted) in [
        ("btcfg", 0x690101000u64, 0x1000u64, false),
        ("btbar2", 0x6c2000000, 0x1000000, true),
        ("btbar0", 0x6c3000000, 0x100000, true),
    ] {
        if posted {
            super::devices::delegate_posted_window(base, size);
        } else {
            super::devices::delegate_mmio_window(base, size);
        }
        description.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size {size}\n"));
        grants.push(Entry::with_rights(
            Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size })),
            rights::READ | rights::WRITE | rights::TRANSFER,
        ));
    }
    if let Some(node) = tree.find_node("/soc/pcie@690000000/pci@0,0/bluetooth@0,1") {
        for (property, name) in [
            ("local-bd-address", "bt-addr"),
            ("brcm,taurus-cal-blob", "bt-cal"),
            ("brcm,taurus-bf-cal-blob", "bt-bf-cal"),
        ] {
            if let Some(value) = node.property(property).map(|p| p.value).filter(|v| !v.is_empty() && v.len() <= 8192) {
                description.push_str(name);
                description.push(' ');
                for b in value {
                    description.push_str(&format!("{b:02x}"));
                }
                description.push('\n');
            }
        }
    }
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("Apple Bluetooth bootstrap descriptor"));
    text.push_str("@hardware/apple-bluetooth\n");
    handles.push(Entry::new(Object::Channel(consumer)));
}
