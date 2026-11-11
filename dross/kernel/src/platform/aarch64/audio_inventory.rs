// SPDX-License-Identifier: GPL-2.0-only
//! Fixed J413 I2C bindings, not discovery or authorization of speaker output.
//! Linux 6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434 t8112{,-j413}.dts{,i}.
use fdt::{Fdt, node::FdtNode};

pub(super) const I2C_BASES: [u64; 2] = [0x235014000, 0x23501c000];
pub(super) const PINCTRL_BASE: u64 = 0x23c100000;
pub(super) const VIEW_BYTES: u64 = 4096;
pub(super) const PROFILE: &str = "j413-sn012776-inventory-v1";

fn compatible(node: &FdtNode<'_, '_>, name: &str) -> bool {
    node.compatible()
        .is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok")
}
fn cell(node: &FdtNode<'_, '_>, name: &str) -> Option<u32> {
    let p = node.property(name)?;
    (p.value.len() == 4).then(|| u32::from_be_bytes(p.value.try_into().unwrap()))
}
fn exact_reg(node: &FdtNode<'_, '_>, base: u64, size: usize) -> bool {
    let Some(mut regs) = node.reg() else {
        return false;
    };
    regs.next()
        .is_some_and(|r| r.starting_address as u64 == base && r.size == Some(size))
        && regs.next().is_none()
}

pub(super) fn validate(fdt: &Fdt<'_>) -> Result<(), &'static str> {
    let root = fdt.find_node("/").ok_or("missing root")?;
    if !compatible(&root, "apple,j413") || !compatible(&root, "apple,t8112") {
        return Err("requires J413/T8112");
    }
    // Reuse the sole PMGR owner's exact parent-closure validation. This module
    // neither exports PMGR registers nor creates a second power mechanism.
    super::pmgr::validate_inventory(fdt)?;
    let power = fdt
        .all_nodes()
        .find(|n| {
            compatible(n, "apple,t8112-pmgr") && exact_reg(n, bootinfo::apple_pmgr::BASE, 0x14000)
        })
        .ok_or("missing validated PMGR")?;
    let mut pins = fdt.all_nodes().filter(|n| {
        compatible(n, "apple,t8112-pinctrl")
            && n.reg()
                .and_then(|mut r| r.next())
                .is_some_and(|r| r.starting_address as u64 == PINCTRL_BASE)
    });
    let pins = {
        let first = pins.next().ok_or("missing AP pin controller")?;
        if pins.next().is_some() {
            return Err("duplicate AP pin controller");
        }
        first
    };
    if !enabled(&pins)
        || !compatible(&pins, "apple,pinctrl")
        || !exact_reg(&pins, PINCTRL_BASE, 0x100000)
        || pins.property("gpio-controller").is_none()
        || cell(&pins, "#gpio-cells") != Some(2)
        || cell(&pins, "apple,npins") != Some(213)
    {
        return Err("unexpected AP pin controller binding");
    }
    // GPIO is a separate, parentless source-defined domain. Read access does
    // not convey authority to turn it on, reset it or derive writable pins.
    let gpio_identity = cell(&pins, "power-domains").ok_or("missing GPIO power identity")?;
    let gpio = power
        .children()
        .find(|n| cell(n, "phandle") == Some(gpio_identity))
        .ok_or("missing GPIO power identity")?;
    if !enabled(&gpio)
        || !compatible(&gpio, "apple,t8112-pmgr-pwrstate")
        || !compatible(&gpio, "apple,pmgr-pwrstate")
        || gpio.property("label").and_then(|p| p.as_str()) != Some("gpio")
        || !exact_reg(&gpio, 0x120, 4)
        || cell(&gpio, "#power-domain-cells") != Some(0)
        || cell(&gpio, "#reset-cells") != Some(0)
        || gpio
            .property("power-domains")
            .is_some_and(|p| !p.value.is_empty())
    {
        return Err("unexpected GPIO power binding");
    }
    for (index, base) in I2C_BASES.into_iter().enumerate() {
        let mut nodes = fdt.all_nodes().filter(|n| {
            compatible(n, "apple,t8112-i2c")
                && n.reg()
                    .and_then(|mut r| r.next())
                    .is_some_and(|r| r.starting_address as u64 == base)
        });
        let node = nodes.next().ok_or("missing audio I2C controller")?;
        if nodes.next().is_some()
            || !enabled(&node)
            || !compatible(&node, "apple,i2c")
            || !exact_reg(&node, base, 0x4000)
            || cell(&node, "#address-cells") != Some(1)
            || cell(&node, "#size-cells") != Some(0)
            || node
                .property("clock-frequency")
                .is_some_and(|p| p.as_usize() != Some(100000))
        {
            return Err("unexpected audio I2C binding");
        }
        let clock = cell(&node, "clocks")
            .and_then(|p| fdt.find_phandle(p))
            .ok_or("missing I2C reference clock")?;
        if !enabled(&clock)
            || !compatible(&clock, "fixed-clock")
            || cell(&clock, "#clock-cells") != Some(0)
            || cell(&clock, "clock-frequency") != Some(24000000)
        {
            return Err("unexpected I2C reference clock");
        }
        let domain_identity = cell(&node, "power-domains").ok_or("missing I2C power identity")?;
        let domain = power
            .children()
            .find(|n| cell(n, "phandle") == Some(domain_identity))
            .ok_or("missing I2C power identity")?;
        let expected = &bootinfo::apple_pmgr::NODES[if index == 0 { 2 } else { 3 }];
        if !enabled(&domain)
            || domain.property("label").and_then(|p| p.as_str()) != Some(expected.label)
            || !exact_reg(&domain, expected.offset as u64, 4)
        {
            return Err("unexpected I2C power identity");
        }
        let group = cell(&node, "pinctrl-0").ok_or("missing I2C pin group")?;
        let mut groups = pins
            .children()
            .filter(|n| cell(n, "phandle") == Some(group));
        let group = groups.next().ok_or("I2C pin group outside AP controller")?;
        let expected = if index == 0 {
            [113u32 | (1 << 16), 112 | (1 << 16)]
        } else {
            [54u32 | (1 << 16), 53 | (1 << 16)]
        };
        let bytes: [u8; 8] = core::array::from_fn(|i| expected[i / 4].to_be_bytes()[i % 4]);
        if groups.next().is_some()
            || !enabled(&group)
            || node.property("pinctrl-names").map(|p| p.value) != Some(b"default\0".as_slice())
            || group.property("pinmux").map(|p| p.value) != Some(bytes.as_slice())
        {
            return Err("unexpected I2C pinmux tuples");
        }
    }
    Ok(())
}
