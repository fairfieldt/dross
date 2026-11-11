// SPDX-License-Identifier: MIT
//! Validate the exact fixed PMGR dependency closure before exporting its page.
use bootinfo::apple_pmgr::{BASE, NODES};
use fdt::{Fdt, node::FdtNode};

fn compatible(node: &FdtNode<'_, '_>, expected: &str) -> bool {
    node.compatible()
        .is_some_and(|c| c.all().any(|s| s == expected))
}
fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok")
}
fn cell(node: &FdtNode<'_, '_>, name: &str) -> Option<u32> {
    Some(u32::from_be_bytes(
        node.property(name)?.value.try_into().ok()?,
    ))
}

pub(super) fn validate(fdt: &Fdt<'_>) -> Result<(), &'static str> {
    let root = fdt.find_node("/").ok_or("missing root")?;
    if !compatible(&root, "apple,j413") || !compatible(&root, "apple,t8112") {
        return Err("requires J413/T8112");
    }
    let mut controllers = fdt.all_nodes().filter(|n| {
        compatible(n, "apple,t8112-pmgr")
            && n.reg()
                .and_then(|mut r| r.next())
                .is_some_and(|r| r.starting_address as u64 == BASE)
    });
    let controller = controllers.next().ok_or("missing PMGR")?;
    if controllers.next().is_some()
        || !enabled(&controller)
        || !compatible(&controller, "apple,pmgr")
        || cell(&controller, "#address-cells") != Some(1)
        || cell(&controller, "#size-cells") != Some(1)
        || controller.property("reg").map(|p| p.value.len()) != Some(16)
    {
        return Err("unexpected PMGR layout");
    }
    let mut regs = controller.reg().ok_or("missing PMGR extent")?;
    let reg = regs.next().ok_or("empty PMGR extent")?;
    if reg.size != Some(0x14000) || regs.next().is_some() {
        return Err("unexpected PMGR extent");
    }
    let mut phandles = [0u32; NODES.len()];
    for (i, expected) in NODES.iter().enumerate() {
        let mut matches = controller
            .children()
            .filter(|n| n.property("label").and_then(|p| p.as_str()) == Some(expected.label));
        let node = matches.next().ok_or("missing PMGR domain")?;
        if matches.next().is_some()
            || !enabled(&node)
            || !compatible(&node, "apple,t8112-pmgr-pwrstate")
            || !compatible(&node, "apple,pmgr-pwrstate")
            || cell(&node, "#power-domain-cells") != Some(0)
            || cell(&node, "#reset-cells") != Some(0)
            || node.property("reg").map(|p| p.value.len()) != Some(8)
            || node.property("apple,always-on").is_some() != expected.always_on
        {
            return Err("unexpected PMGR domain binding");
        }
        let mut regs = node.reg().ok_or("missing domain register")?;
        let reg = regs.next().ok_or("empty domain register")?;
        if reg.starting_address as u64 != expected.offset as u64
            || reg.size != Some(4)
            || regs.next().is_some()
        {
            return Err("unexpected domain register");
        }
        let phandle = cell(&node, "phandle").ok_or("missing domain identity")?;
        if phandle == 0 || phandles[..i].contains(&phandle) {
            return Err("duplicate domain identity");
        }
        phandles[i] = phandle;
        let parents = node
            .property("power-domains")
            .map(|p| p.value)
            .unwrap_or(&[]);
        if parents.len() != expected.parents.len() * 4 {
            return Err("unexpected parent count");
        }
        for (cell, &parent) in parents.chunks_exact(4).zip(expected.parents) {
            if u32::from_be_bytes(cell.try_into().unwrap()) != phandles[parent] {
                return Err("unexpected power parent");
            }
        }
    }
    Ok(())
}
