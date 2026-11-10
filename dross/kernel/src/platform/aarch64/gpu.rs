// SPDX-License-Identifier: GPL-2.0-or-later
//! Read-only AGX boot inputs. Region names and ABI follow m1n1 cf37927d src/kboot_gpu.c.
//! No register, power, DMA or writable UAT authority is delegated by this inventory path.
use crate::{
    memory::Memory,
    object::{Entry, Object},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use dross_abi::rights;
use fdt::{Fdt, node::FdtNode};

const NAMES: [&str; 6] = [
    "ttbs",
    "pagetables",
    "handoff",
    "hw-cal-a",
    "hw-cal-b",
    "globals",
];
const RESERVED: [&str; 6] = [
    "uat-ttbs",
    "uat-pagetables",
    "uat-handoff",
    "hw-cal-a",
    "hw-cal-b",
    "globals",
];
const GRANULE: u64 = 16384;

fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok")
}

fn regions(fdt: &Fdt<'_>, gpu: &FdtNode<'_, '_>) -> Result<[(u64, u64, u64); 6], &'static str> {
    if gpu.property("apple,firmware-abi").map(|p| p.value)
        != Some(&[0, 0, 0, 13, 0, 0, 0, 5, 0, 0, 0, 0])
    {
        return Err("requires firmware ABI 13.5.0");
    }
    let names = gpu
        .property("memory-region-names")
        .ok_or("missing region names")?
        .value;
    let mut names = names.split(|&b| b == 0);
    for expected in NAMES {
        if names.next() != Some(expected.as_bytes()) {
            return Err("unexpected region order");
        }
    }
    if names.next() != Some(&[][..]) || names.next().is_some() {
        return Err("unexpected region names");
    }
    let phandles = gpu
        .property("memory-region")
        .ok_or("missing regions")?
        .value;
    if phandles.len() != 24 {
        return Err("requires six regions");
    }
    let parent = fdt
        .find_node("/reserved-memory")
        .ok_or("missing reservations")?;
    let mut result = [(0, 0, 0); 6];
    for (index, phandle) in phandles.chunks_exact(4).enumerate() {
        let phandle = u32::from_be_bytes(phandle.try_into().unwrap());
        let node = parent
            .children()
            .find(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(phandle as usize))
            .ok_or("GPU region is not reserved")?;
        if !enabled(&node) || node.name != RESERVED[index] || node.property("no-map").is_some() {
            return Err("GPU region is not mapped firmware RAM");
        }
        let mut regs = node.reg().ok_or("missing reserved extent")?;
        let reg = regs.next().ok_or("empty reserved extent")?;
        if regs.next().is_some() {
            return Err("multiple reserved extents");
        }
        let base = reg.starting_address as u64;
        let size = reg.size.ok_or("missing reserved length")? as u64;
        let end = base.checked_add(size).ok_or("reserved extent overflow")?;
        if size == 0 || size > 1 << 20 || (base | size) % GRANULE != 0 || end > 1 << 40 {
            return Err("invalid reserved extent");
        }
        // m1n1 adds these cacheable reservations to the RAM map. Match those
        // existing WB aliases, and never adopt an allocator-owned/unreserved range.
        if !super::memory::ram_nodes(fdt)
            .flat_map(|n| n.reg().into_iter().flatten())
            .any(|r| {
                let start = r.starting_address as u64;
                r.size
                    .and_then(|s| start.checked_add(s as u64))
                    .is_some_and(|limit| base >= start && end <= limit)
            })
        {
            return Err("GPU reservation outside mapped RAM");
        }
        if result[..index]
            .iter()
            .any(|&(start, length, _)| base < start + length && end > start)
        {
            return Err("GPU reservations overlap");
        }
        let used = if index < 3 {
            size
        } else {
            gpu.property(&format!("debug,{}-size", NAMES[index]))
                .and_then(|p| p.as_usize())
                .map(|n| n as u64)
                .filter(|&n| n > 0 && n <= size)
                .ok_or("invalid calibration payload size")?
        };
        result[index] = (base, size, used);
    }
    Ok(result)
}

pub fn resources(fdt: &Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    }) {
        return;
    }
    let Some(gpu) = fdt.find_compatible(&["apple,agx-g14g"]).filter(enabled) else {
        return;
    };
    let regions = match regions(fdt, &gpu) {
        Ok(regions) => regions,
        Err(reason) => {
            crate::println!("agx: boot inventory unavailable: {reason}");
            return;
        }
    };
    text.push_str("apple-agx-chip 33042\napple-agx-firmware-major 13\napple-agx-firmware-minor 5\napple-agx-firmware-patch 0\n");
    for (name, (base, size, used)) in NAMES.into_iter().zip(regions) {
        text.push_str(&format!("@apple-agx/{name}\napple-agx-{name}-base {base}\napple-agx-{name}-size {size}\napple-agx-{name}-used {used}\n"));
        handles.push(Entry::with_rights(
            Object::Memory(Arc::new(Memory::firmware(base, size, false))),
            rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
        ));
    }
    crate::println!("agx: six read-only firmware regions available; no hardware control delegated");
}
