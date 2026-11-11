// SPDX-License-Identifier: GPL-2.0-only
//! Fixed J413 AP GPIO166 active-low PCIe port00 reset binding. No MMIO.
use fdt::{Fdt, node::FdtNode};
pub(super) const BASE: u64 = 0x23c100000;
pub(super) const VIEW_BYTES: u64 = 4096;
pub(super) const PIN: u32 = 166;
pub(super) const PROFILE: &str = "j413-radio-reset166-v1";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Inventory {
    pub pwren_binding: bool,
}
fn compatible(n: &FdtNode<'_, '_>, v: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|x| x == v))
}
fn enabled(n: &FdtNode<'_, '_>) -> bool {
    n.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "ok" || s == "okay")
}
fn cells(n: &FdtNode<'_, '_>, key: &str, expected: &[u32]) -> bool {
    n.property(key).is_some_and(|p| {
        p.value.len() == expected.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(expected)
                .all(|(b, v)| u32::from_be_bytes(b.try_into().unwrap()) == *v)
    })
}
fn cell(n: &FdtNode<'_, '_>, key: &str) -> Option<u32> {
    let p = n.property(key)?;
    (p.value.len() == 4).then(|| u32::from_be_bytes(p.value.try_into().unwrap()))
}
fn reg(n: &FdtNode<'_, '_>, base: u64, size: usize) -> bool {
    let Some(mut r) = n.reg() else { return false };
    r.next()
        .is_some_and(|r| r.starting_address as u64 == base && r.size == Some(size))
        && r.next().is_none()
}
pub(super) fn validate(fdt: &Fdt<'_>) -> Result<Inventory, &'static str> {
    let root = fdt.find_node("/").ok_or("missing root")?;
    if !compatible(&root, "apple,j413") || !compatible(&root, "apple,t8112") {
        return Err("requires J413/T8112");
    }
    super::pmgr::validate_inventory(fdt)?;
    let mut matches = fdt
        .all_nodes()
        .filter(|n| compatible(n, "apple,t8112-pinctrl") && reg(n, BASE, 0x100000));
    let pins = matches.next().ok_or("missing AP bank")?;
    if matches.next().is_some()
        || !enabled(&pins)
        || !compatible(&pins, "apple,pinctrl")
        || !cells(&pins, "#gpio-cells", &[2])
        || !cells(&pins, "apple,npins", &[213])
        || pins.property("gpio-controller").is_none()
    {
        return Err("unexpected AP bank");
    }
    let identity = cell(&pins, "phandle")
        .filter(|v| *v != 0)
        .ok_or("missing AP identity")?;
    if !cells(&pins, "gpio-ranges", &[identity, 0, 0, 213]) {
        return Err("unexpected AP pin range");
    }
    let gpio_id = cell(&pins, "power-domains").ok_or("missing GPIO domain")?;
    let power = fdt
        .all_nodes()
        .find(|n| compatible(n, "apple,t8112-pmgr") && reg(n, bootinfo::apple_pmgr::BASE, 0x14000))
        .ok_or("missing validated PMGR")?;
    let gpio = power
        .children()
        .find(|n| cell(n, "phandle") == Some(gpio_id))
        .ok_or("GPIO outside PMGR")?;
    if !enabled(&gpio)
        || !compatible(&gpio, "apple,t8112-pmgr-pwrstate")
        || !compatible(&gpio, "apple,pmgr-pwrstate")
        || !reg(&gpio, 0x120, 4)
        || gpio.property("label").and_then(|p| p.as_str()) != Some("gpio")
        || !cells(&gpio, "#power-domain-cells", &[0])
        || !cells(&gpio, "#reset-cells", &[0])
        || gpio
            .property("power-domains")
            .is_some_and(|p| !p.value.is_empty())
    {
        return Err("unexpected GPIO domain");
    }
    let host = fdt
        .find_node("/soc/pcie@690000000")
        .ok_or("missing PCIe host")?;
    if !enabled(&host) || !compatible(&host, "apple,t8112-pcie") || !compatible(&host, "apple,pcie")
    {
        return Err("unexpected PCIe host");
    }
    let mut ports = host.children().filter(|n| n.name == "pci@0,0");
    let port = ports.next().ok_or("missing port00")?;
    if ports.next().is_some()
        || !enabled(&port)
        || !cells(&port, "reg", &[0, 0, 0, 0, 0])
        || !cells(&port, "reset-gpios", &[identity, PIN, 1])
    {
        return Err("requires one AP166 active-low port00 reset");
    }
    let pwren_binding = if let Some(p) = port.property("pwren-gpios") {
        if p.value.len() != 12 {
            return Err("unexpected PWREN tuple");
        }
        let handle = u32::from_be_bytes(p.value[..4].try_into().unwrap());
        if !cells(&port, "pwren-gpios", &[handle, 13, 0]) {
            return Err("unexpected PWREN tuple");
        }
        let smc = fdt
            .find_phandle(handle)
            .ok_or("missing SMC GPIO identity")?;
        if !enabled(&smc)
            || !compatible(&smc, "apple,smc-gpio")
            || !cells(&smc, "#gpio-cells", &[2])
        {
            return Err("unexpected SMC GPIO binding");
        }
        true
    } else {
        false
    };
    // Absence remains explicit. This owner never synthesizes a PWREN GPIO or
    // acquires authority over SMC GPIO13 or speaker shutdown AP88.
    Ok(Inventory { pwren_binding })
}
