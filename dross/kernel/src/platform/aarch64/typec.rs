// SPDX-License-Identifier: GPL-2.0-only
//! J413's Type-C PHYs and the I2C bus of their CD3217 port controllers.
//! Each DWC3 owner gets its own PHY's registers and the calibration m1n1 copied from Apple's device tree
//! (Linux drivers/phy/apple/atc.c reads the same properties); one owner gets the port controllers' bus.
//! DART registers sit between the PHY's windows and stay privileged.
use crate::{ipc::{ChannelEnd, Message}, object::{Entry, Object}, resource::{Kind, Resource}};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;
use fdt::node::FdtNode;

/// Register windows of a PHY that USB needs; `lpdptx` is DisplayPort's.
const WINDOWS: [&str; 4] = ["core", "axi2af", "usb2phy", "pipehandler"];
const TUNABLES: [&str; 7] = ["axi2af", "common-a", "common-b", "lane0-usb", "lane1-usb", "lane0-dp", "lane1-dp"];

fn compatible(node: &FdtNode<'_, '_>, name: &str) -> bool {
    node.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")
}
fn cell(node: &FdtNode<'_, '_>, name: &str) -> Option<u32> {
    Some(u32::from_be_bytes(node.property(name)?.value.get(..4)?.try_into().ok()?))
}
/// The high-speed endpoint of a controller or connector: `ports/port@0/endpoint`.
fn endpoint<'b, 'a>(node: FdtNode<'b, 'a>) -> Option<FdtNode<'b, 'a>> {
    let ports = node.children().find(|n| n.name == "ports")?;
    ports.children().find(|n| n.name == "port@0")?.children().find(|n| n.name == "endpoint")
}
fn grant(base: u64, size: u64) -> Entry {
    Entry::with_rights(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size })),
        // DUPLICATE: init gives a restarted service the same description again (DRIVER-RESTART.md).
        rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE)
}
fn publish(name: &str, body: String, grants: Vec<Entry>, text: &mut String, handles: &mut Vec<Entry>) {
    let (producer, consumer) = ChannelEnd::pair();
    if producer.write(Message::new(body.into_bytes(), grants)).is_err() {
        crate::println!("typec: {name} description does not fit");
        return;
    }
    text.push_str(&format!("@hardware/{name}\n"));
    handles.push(Entry::new(Object::Channel(consumer)));
}

/// `hardware/apple-usb-N-phy` for each controller `usb_resources` numbered N, and `hardware/apple-typec`.
pub(super) fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let controllers: Vec<_> = fdt.all_nodes().filter(|n| compatible(n, "apple,t8112-dwc3") && enabled(n)).collect();
    for (index, usb) in controllers.iter().enumerate() {
        let Some(phy) = cell(usb, "phys").and_then(|p| fdt.find_phandle(p)).filter(|n| compatible(n, "apple,t8103-atcphy")) else {
            crate::println!("typec: USB {index} has no Type-C PHY node");
            continue;
        };
        let Some(names) = phy.property("reg-names") else { continue; };
        let names: Vec<&str> = names.value.split(|&b| b == 0).filter_map(|s| core::str::from_utf8(s).ok()).collect();
        let regions: Vec<_> = phy.reg().into_iter().flatten().collect();
        let mut body = String::new();
        let mut grants = Vec::new();
        for window in WINDOWS {
            let Some(region) = names.iter().position(|n| *n == window).and_then(|i| regions.get(i)) else { break; };
            let (base, size) = (region.starting_address as u64, region.size.unwrap_or(0) as u64);
            if base % 4096 != 0 || size == 0 || size % 4096 != 0 || crate::mem::overlaps_ram(base, size) { break; }
            super::devices::delegate_mmio_window(base, size);
            body.push_str(&format!("{window}-base {base}\n{window}-size {size}\n@{window}\n"));
            grants.push(grant(base, size));
        }
        if grants.len() != WINDOWS.len() {
            crate::println!("typec: USB {index} PHY registers are not as expected");
            continue;
        }
        // Offset, mask and value triples. Without them the PHY only does USB 2.
        let mut calibrated = 0;
        for name in TUNABLES {
            let Some(value) = phy.property(&format!("apple,tunable-{name}")).map(|p| p.value).filter(|v| v.len() % 12 == 0) else { continue; };
            body.push_str(&format!("tunable-{name} "));
            for byte in value { body.push_str(&format!("{byte:02x}")); }
            body.push('\n');
            calibrated += 1;
        }
        crate::println!("typec: USB {index} PHY at {:#x}, {calibrated} of {} calibration tables", regions[0].starting_address as u64, TUNABLES.len());
        publish(&format!("apple-usb-{index}-phy"), body, grants, text, handles);
    }

    // The port controllers share one bus. Each is tied to its USB controller through the connector graph.
    let Some(bus) = fdt.all_nodes().find(|n| compatible(n, "apple,i2c") && enabled(n)
        && n.children().any(|c| compatible(&c, "apple,cd321x"))) else { return; };
    let Some(region) = bus.reg().and_then(|mut r| r.next()) else { return; };
    let (base, size) = (region.starting_address as u64, region.size.unwrap_or(0) as u64);
    if base % 4096 != 0 || size == 0 || size % 4096 != 0 || crate::mem::overlaps_ram(base, size) { return; }
    // The loader used this bus for the same controllers. Its registers only answer while its domain is on.
    let powered = cell(&bus, "power-domains").and_then(|domain| fdt.all_nodes().filter(|n| compatible(n, "apple,pmgr")).find_map(|pmgr| {
        let word = pmgr.children().find(|n| cell(n, "phandle") == Some(domain))?;
        Some(pmgr.reg()?.next()?.starting_address as u64 + word.reg()?.next()?.starting_address as u64)
    })).is_some_and(|word| dross_abi::io::read32(crate::mem::map_mmio(word, 4)) >> 4 & 15 == 15);
    if !powered {
        crate::println!("typec: the port controllers' bus is not powered; USB keeps the loader's cable state");
        return;
    }
    let mut body = format!("base {base}\nsize {size}\n@mmio\n");
    let mut ports = 0;
    for controller in bus.children().filter(|c| compatible(c, "apple,cd321x")) {
        let Some(address) = cell(&controller, "reg") else { continue; };
        let link = controller.children().find(|n| n.name == "connector").and_then(endpoint).and_then(|e| cell(&e, "phandle"));
        let Some(index) = link.and_then(|link| controllers.iter().position(|usb| endpoint(*usb).and_then(|e| cell(&e, "remote-endpoint")) == Some(link))) else { continue; };
        body.push_str(&format!("port-{index} {address}\n"));
        ports += 1;
    }
    if ports == 0 { return; }
    super::devices::delegate_mmio_window(base, size);
    crate::println!("typec: {ports} port controllers on the bus at {base:#x}");
    publish("apple-typec", body, alloc::vec![grant(base, size)], text, handles);
}
