// SPDX-License-Identifier: GPL-2.0-only
//! Separate exact J413 RO capsule. No power, clock, FIFO, IRQ or DMA action.
//! Current DT067c5c24 PMGR binding; latest6ba clock cautions only restrict reads.
//! Existing codec/PMGR gates and all existing descriptors remain unchanged.
use super::pmgr;
use fdt::{Fdt, node::FdtNode};
#[path = "audio_inventory.rs"]
mod codec_inventory;

pub const FDT_PROFILE: u32 = 0x067c0001;
pub const PROFILE: &str = "j413-audio-transport-ro-067c-v1";
pub const PAGE: u64 = 4096;
pub const RIGHTS: u32 =
    dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::TRANSFER;
pub const NCO_REF_HZ: u64 = 900_000_000; // DT's nominal/fabricated parent, not a clock measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
}
pub const WINDOWS: [Window; 20] = [
    Window {
        name: "pmgr",
        base: 0x23b700000,
    },
    Window {
        name: "gpio",
        base: 0x23c100000,
    },
    Window {
        name: "admac-global",
        base: 0x238200000,
    },
    Window {
        name: "admac-ch0",
        base: 0x238208000,
    },
    Window {
        name: "admac-ch8",
        base: 0x238209000,
    },
    Window {
        name: "admac-ch16",
        base: 0x23820a000,
    },
    Window {
        name: "dart0",
        base: 0x235004000,
    },
    Window {
        name: "dart1",
        base: 0x235005000,
    },
    Window {
        name: "nco0",
        base: 0x23b044000,
    },
    Window {
        name: "nco1",
        base: 0x23b048000,
    },
    Window {
        name: "nco2",
        base: 0x23b04c000,
    },
    Window {
        name: "mca0",
        base: 0x238400000,
    },
    Window {
        name: "mca1",
        base: 0x238404000,
    },
    Window {
        name: "mca2",
        base: 0x238408000,
    },
    Window {
        name: "switch0a",
        base: 0x238300000,
    },
    Window {
        name: "switch0b",
        base: 0x238304000,
    },
    Window {
        name: "switch1a",
        base: 0x238308000,
    },
    Window {
        name: "switch1b",
        base: 0x23830c000,
    },
    Window {
        name: "switch2a",
        base: 0x238310000,
    },
    Window {
        name: "switch2b",
        base: 0x238314000,
    },
];
// Topological order. This is read-only validation/observation, not a new PMGR schema.
pub const POWER: [(&str, u32, &[usize], bool); 15] = [
    ("gpio", 0x120, &[], false),
    ("sio_busif", 0x1b0, &[], false),
    ("sio", 0x1b8, &[1], false),
    ("spi_p", 0x208, &[2], false),
    ("uart_p", 0x210, &[2], false),
    ("audio_p", 0x218, &[2], false),
    ("dpa0", 0x2b0, &[5], false),
    ("sio_cpu", 0x1c0, &[2], false),
    ("sio_adma", 0x2a8, &[3, 5], false),
    ("mca0", 0x2c0, &[8, 5], false),
    ("mca1", 0x2c8, &[8, 5], false),
    ("mca2", 0x2d0, &[8, 5], false),
    ("mca3", 0x2d8, &[8, 5], false),
    ("mca4", 0x2e0, &[8, 5], false),
    ("mca5", 0x2e8, &[8, 5], false),
];
fn compatible(n: FdtNode<'_, '_>, value: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == value))
}
fn enabled(n: FdtNode<'_, '_>) -> bool {
    match n.property("status") {
        None => true,
        Some(property) => property.as_str().is_some_and(|s| s == "okay" || s == "ok"),
    }
}
fn cell(n: FdtNode<'_, '_>, key: &str) -> Option<u32> {
    Some(u32::from_be_bytes(n.property(key)?.value.try_into().ok()?))
}
fn cells(n: FdtNode<'_, '_>, key: &str, expected: &[u32]) -> bool {
    n.property(key).is_some_and(|p| {
        p.value.len() == expected.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(expected)
                .all(|(v, e)| u32::from_be_bytes(v.try_into().unwrap()) == *e)
    })
}
fn exact_regs(n: FdtNode<'_, '_>, expected: &[(u64, usize)]) -> bool {
    let Some(mut actual) = n.reg() else {
        return false;
    };
    expected.iter().all(|(base, size)| {
        actual
            .next()
            .is_some_and(|r| r.starting_address as u64 == *base && r.size == Some(*size))
    }) && actual.next().is_none()
}
fn identity(tree: &Fdt<'_>, n: FdtNode<'_, '_>) -> Result<u32, &'static str> {
    let id = cell(n, "phandle")
        .filter(|p| *p != 0)
        .ok_or("missing identity")?;
    if n.property("linux,phandle")
        .is_some_and(|_| cell(n, "linux,phandle") != Some(id))
        || tree
            .all_nodes()
            .filter(|other| {
                cell(*other, "phandle") == Some(id) || cell(*other, "linux,phandle") == Some(id)
            })
            .count()
            != 1
    {
        return Err("aliased identity");
    }
    Ok(id)
}
fn node<'a>(
    tree: &'a Fdt<'a>,
    base: u64,
    kinds: &[&str],
    regs: &[(u64, usize)],
) -> Result<FdtNode<'a, 'a>, &'static str> {
    let soc = tree.find_node("/soc").ok_or("missing soc")?;
    let mut nodes = soc.children().filter(|n| {
        n.reg()
            .and_then(|mut r| r.next())
            .is_some_and(|r| r.starting_address as u64 == base)
    });
    let n = nodes.next().ok_or("missing transport node")?;
    if nodes.next().is_some()
        || !enabled(n)
        || !kinds.iter().all(|s| compatible(n, s))
        || !exact_regs(n, regs)
    {
        return Err("transport geometry/status");
    }
    Ok(n)
}
/// Admission is coupled to all twenty fixed RO windows, never partial grants.
pub fn inspect<'a>(
    tree: &'a Fdt<'a>,
    overlaps_ram: impl Fn(u64, u64) -> bool,
) -> Result<[Window; 20], &'static str> {
    codec_inventory::validate(tree)?;
    // Recheck inherited statuses with this profile's strict present/absent
    // distinction; the existing codec/PMGR helpers remain byte-compatible.
    if !enabled(tree.find_node("/").ok_or("missing root")?) {
        return Err("root status");
    }
    node(
        tree,
        0x23c100000,
        &["apple,t8112-pinctrl", "apple,pinctrl"],
        &[(0x23c100000, 0x100000)],
    )?;
    for base in [0x235014000, 0x23501c000] {
        node(
            tree,
            base,
            &["apple,t8112-i2c", "apple,i2c"],
            &[(base, 0x4000)],
        )?;
    }
    let soc = tree.find_node("/soc").ok_or("missing soc")?;
    if !enabled(soc)
        || cell(soc, "#address-cells") != Some(2)
        || cell(soc, "#size-cells") != Some(2)
        || soc.property("ranges").is_none_or(|p| !p.value.is_empty())
    {
        return Err("soc translation");
    }
    let power = node(
        tree,
        0x23b700000,
        &["apple,t8112-pmgr", "apple,pmgr"],
        &[(0x23b700000, 0x14000)],
    )?;
    let mut ids = [0; 15];
    for (i, (label, offset, parents, external)) in POWER.iter().enumerate() {
        let mut matches = power
            .children()
            .filter(|n| n.property("label").and_then(|p| p.as_str()) == Some(*label));
        let n = matches.next().ok_or("missing audio power domain")?;
        if matches.next().is_some()
            || !enabled(n)
            || !compatible(n, "apple,t8112-pmgr-pwrstate")
            || !compatible(n, "apple,pmgr-pwrstate")
            || !exact_regs(n, &[(*offset as u64, 4)])
            || cell(n, "#power-domain-cells") != Some(0)
            || cell(n, "#reset-cells") != Some(0)
            || n.property("apple,always-on").is_some() != (i == 2)
            || n.property("apple,externally-clocked").is_some() != *external
        {
            return Err("audio power binding");
        }
        // The existing067c DTS never references DPA0, so dtc omits its
        // phandle. It still has exact validated label/reg/parent semantics.
        ids[i] = if i == 6 && n.property("phandle").is_none() {
            0
        } else {
            identity(tree, n)?
        };
        let expected: alloc::vec::Vec<u32> = parents.iter().map(|p| ids[*p]).collect();
        if parents.is_empty() {
            if n.property("power-domains")
                .is_some_and(|p| !p.value.is_empty())
            {
                return Err("unexpected root parent");
            }
        } else if !cells(n, "power-domains", &expected) {
            return Err("audio power parent");
        }
    }
    let aic = tree
        .all_nodes()
        .find(|n| compatible(*n, "apple,t8112-aic"))
        .ok_or("missing aic2")?;
    if !compatible(aic, "apple,aic2") || cell(aic, "#interrupt-cells") != Some(3) || !enabled(aic) {
        return Err("aic binding");
    }
    let aic_id = identity(tree, aic)?;
    let dart = node(
        tree,
        0x235004000,
        &["apple,t8110-dart"],
        &[(0x235004000, 0x4000)],
    )?;
    let dart_id = identity(tree, dart)?;
    if cell(dart, "#iommu-cells") != Some(1)
        || !cells(dart, "power-domains", &[ids[7]])
        || !cells(dart, "interrupt-parent", &[aic_id])
        || !cells(dart, "interrupts", &[0, 769, 4])
    {
        return Err("SIO DART binding");
    }
    let admac = node(
        tree,
        0x238200000,
        &["apple,t8112-admac", "apple,admac"],
        &[(0x238200000, 0x34000)],
    )?;
    let admac_id = identity(tree, admac)?;
    if cell(admac, "dma-channels") != Some(24)
        || cell(admac, "#dma-cells") != Some(1)
        || !cells(admac, "iommus", &[dart_id, 2])
        || !cells(admac, "power-domains", &[ids[8]])
        || !cells(admac, "resets", &[ids[5]])
        || !cells(admac, "interrupts-extended", &[0, aic_id, 0, 760, 4, 0, 0])
    {
        return Err("ADMAC binding");
    }
    let nco = node(
        tree,
        0x23b044000,
        &["apple,t8112-nco", "apple,nco"],
        &[(0x23b044000, 0x14000)],
    )?;
    let nco_id = identity(tree, nco)?;
    let clock_id = cell(nco, "clocks").ok_or("NCO parent")?;
    let clock = tree.find_phandle(clock_id).ok_or("NCO reference")?;
    if identity(tree, clock)? != clock_id
        || !compatible(clock, "fixed-clock")
        || !enabled(clock)
        || cell(clock, "#clock-cells") != Some(0)
        || cell(clock, "clock-frequency") != Some(NCO_REF_HZ as u32)
        || cell(nco, "#clock-cells") != Some(1)
    {
        return Err("NCO reference binding");
    }
    let mca = node(
        tree,
        0x238400000,
        &["apple,t8112-mca", "apple,mca"],
        &[(0x238400000, 0x18000), (0x238300000, 0x30000)],
    )?;
    let mut clocks = alloc::vec::Vec::new();
    for c in [0, 1, 2, 3, 4, 4] {
        clocks.extend([nco_id, c]);
    }
    let mut domains = alloc::vec![ids[5]];
    domains.extend_from_slice(&ids[9..15]);
    let mut dmas = alloc::vec::Vec::new();
    for ch in 0..24 {
        dmas.extend([admac_id, ch]);
    }
    let mut irqs = alloc::vec::Vec::new();
    for irq in 753..759 {
        irqs.extend([0, irq, 4]);
    }
    let names=b"tx0a\0rx0a\0tx0b\0rx0b\0tx1a\0rx1a\0tx1b\0rx1b\0tx2a\0rx2a\0tx2b\0rx2b\0tx3a\0rx3a\0tx3b\0rx3b\0tx4a\0rx4a\0tx4b\0rx4b\0tx5a\0rx5a\0tx5b\0rx5b\0";
    if cell(mca, "#sound-dai-cells") != Some(1)
        || !cells(mca, "resets", &[ids[5]])
        || !cells(mca, "power-domains", &domains)
        || !cells(mca, "clocks", &clocks)
        || !cells(mca, "dmas", &dmas)
        || mca.property("dma-names").map(|p| p.value) != Some(names.as_slice())
        || !cells(mca, "interrupt-parent", &[aic_id])
        || !cells(mca, "interrupts", &irqs)
    {
        return Err("MCA routing/power binding");
    }
    if WINDOWS
        .iter()
        .any(|w| w.base % PAGE != 0 || overlaps_ram(w.base, PAGE))
    {
        return Err("RO page overlaps RAM");
    }
    Ok(WINDOWS)
}
