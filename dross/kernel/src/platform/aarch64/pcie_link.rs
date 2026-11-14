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
        // DUPLICATE on every grant: init keeps the capsule's handles and gives each start of the
        // Wi-Fi owner its own copy, so a failed start does not use them up (DRIVER-RESTART.md).
        let access = if window.writable {
            rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER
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
            rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
        ));
    }
    // The Wi-Fi function's MSI: the first vector of msi-ranges <&aic 0 793 1 32>. It binds under the PCIe
    // fault scope, so a link fault masks it.
    description.push_str("@wifi-irq\nwifi-irq 793\n");
    grants.push(Entry::with_rights(
        Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: 793, size: 1 })),
        rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER,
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

/// The Bluetooth function (01:00.1) for its own driver process (`apple-bluetoothd`): its ECAM page writable (the
/// cold-link sequence keeps its own read-only view), room for its BARs above Wi-Fi's (bus c2000000 and c3000000),
/// and the loader's address and calibration (m1n1 dt_set_bluetooth) in a small memory object. The DART domain, the
/// root port and the chip's power stay with the link owner. Plain duplicable grants, so init can give them again
/// to a restarted driver.
fn bluetooth(tree: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    for (name, base, size, posted) in [
        ("cfg", 0x690101000u64, 0x1000u64, false),
        ("bar2", 0x6c2000000, 0x1000000, true),
        ("bar0", 0x6c3000000, 0x100000, true),
    ] {
        if posted {
            super::devices::delegate_posted_window(base, size);
        } else {
            super::devices::delegate_mmio_window(base, size);
        }
        text.push_str(&format!(
            "@resource/apple-bluetooth-{name}\napple-bluetooth-{name}-base {base}\napple-bluetooth-{name}-size {size}\n"
        ));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    }
    // "DBTDATA1", flags u32 (1: address present), address[6], 2 zero bytes, calibration length u32,
    // beamforming calibration length u32, then both blobs.
    let node = tree.find_node("/soc/pcie@690000000/pci@0,0/bluetooth@0,1");
    let property = |name: &str| node.as_ref().and_then(|n| n.property(name)).map(|p| p.value).filter(|v| !v.is_empty() && v.len() <= 6144);
    let address = property("local-bd-address").filter(|v| v.len() == 6);
    let (cal, bf) = (property("brcm,taurus-cal-blob").unwrap_or(&[]), property("brcm,taurus-bf-cal-blob").unwrap_or(&[]));
    let mut data = Vec::with_capacity(28 + cal.len() + bf.len());
    data.extend_from_slice(b"DBTDATA1");
    data.extend_from_slice(&(address.is_some() as u32).to_le_bytes());
    data.extend_from_slice(address.unwrap_or(&[0; 6]));
    data.extend_from_slice(&[0, 0]);
    data.extend_from_slice(&(cal.len() as u32).to_le_bytes());
    data.extend_from_slice(&(bf.len() as u32).to_le_bytes());
    data.extend_from_slice(cal);
    data.extend_from_slice(bf);
    match crate::memory::Memory::anonymous((data.len() as u64).next_multiple_of(4096), false, false)
        .and_then(|memory| memory.write(0, &data).map(|()| memory))
    {
        Ok(memory) => {
            text.push_str("@resource/apple-bluetooth-data\n");
            handles.push(Entry::new(Object::Memory(Arc::new(memory))));
        }
        Err(error) => crate::println!("apple-bluetooth: loader data unavailable: {error:?}"),
    }
}
