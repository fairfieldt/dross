// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact J413 FDT resource qualification. No MMIO, power, mailbox or DMA access.
use fdt::{Fdt, node::FdtNode};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Board,
    Node,
    Property,
    Link,
}
pub const PROFILE: u64 = 0x8112067c;
pub const PAGE: u64 = 4096;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
}
// No mailbox page: RECV0 consumes data. No doorbell/invalidation access in the read set.
pub const WINDOWS: [Window; 4] = [
    Window {
        name: "control",
        base: 0x27bcc0000,
    },
    Window {
        name: "boot",
        base: 0x27bcc1000,
    },
    Window {
        name: "asc",
        base: 0x277400000,
    },
    Window {
        name: "sart",
        base: 0x27bc50000,
    },
];
fn property<'a>(n: FdtNode<'_, 'a>, key: &str) -> Result<&'a [u8], Error> {
    let mut props = n.properties().filter(|p| p.name == key);
    let value = props.next().ok_or(Error::Property)?.value;
    if props.next().is_some() {
        return Err(Error::Property);
    }
    Ok(value)
}
fn cell(n: FdtNode<'_, '_>, key: &str) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(
        property(n, key)?.try_into().map_err(|_| Error::Property)?,
    ))
}
fn enabled(n: FdtNode<'_, '_>) -> bool {
    n.property("status").is_none()
        || property(n, "status").is_ok_and(|v| v == b"okay\0" || v == b"ok\0")
}
fn compatible(n: FdtNode<'_, '_>, kind: &str) -> bool {
    if property(n, "compatible").is_err() {
        return false;
    }
    n.compatible().is_some_and(|c| c.all().any(|v| v == kind))
}
fn node<'a>(t: &'a Fdt<'a>, path: &str, kinds: &[&str]) -> Result<FdtNode<'a, 'a>, Error> {
    let n = t.find_node(path).ok_or(Error::Node)?;
    if t.all_nodes()
        .filter(|other| other.name == if n.name.is_empty() { "/" } else { n.name })
        .count()
        != 1
        || !enabled(n)
        || !kinds.iter().all(|k| compatible(n, k))
    {
        return Err(Error::Node);
    }
    Ok(n)
}
fn bytes(n: FdtNode<'_, '_>, key: &str, expected: &[u8]) -> Result<(), Error> {
    if property(n, key)? != expected {
        return Err(Error::Property);
    }
    Ok(())
}
fn cells(n: FdtNode<'_, '_>, key: &str, expected: &[u32]) -> Result<(), Error> {
    let d = property(n, key)?;
    if d.len() != expected.len() * 4
        || !d
            .chunks_exact(4)
            .zip(expected)
            .all(|(b, v)| u32::from_be_bytes(b.try_into().unwrap()) == *v)
    {
        return Err(Error::Property);
    }
    Ok(())
}
fn id(t: &Fdt<'_>, n: FdtNode<'_, '_>) -> Result<u32, Error> {
    let id = cell(n, "phandle")?;
    if id == 0
        || id == u32::MAX
        || n.property("linux,phandle")
            .is_some_and(|_| cell(n, "linux,phandle") != Ok(id))
        || t.all_nodes()
            .filter(|other| {
                cell(*other, "phandle") == Ok(id) || cell(*other, "linux,phandle") == Ok(id)
            })
            .count()
            != 1
    {
        return Err(Error::Link);
    }
    Ok(id)
}
/// Validated final FDT topology only. Does not certify live power or grant access.
#[derive(Debug)]
pub struct Qualified {
    _private: (),
}
impl Qualified {
    pub fn windows(&self) -> &'static [Window; 4] {
        &WINDOWS
    }
}
pub fn inspect(t: &Fdt<'_>) -> Result<Qualified, Error> {
    node(t, "/", &["apple,j413", "apple,t8112", "apple,arm-platform"])?;
    let soc = node(t, "/soc", &["simple-bus"])?;
    cells(soc, "#address-cells", &[2])?;
    cells(soc, "#size-cells", &[2])?;
    bytes(soc, "ranges", &[])?;
    let nvme = node(
        t,
        "/soc/nvme@27bcc0000",
        &["apple,t8112-nvme-ans2", "apple,nvme-ans2"],
    )?;
    cells(
        nvme,
        "reg",
        &[2, 0x7bcc0000, 0, 0x40000, 2, 0x77400000, 0, 0x4000],
    )?;
    bytes(nvme, "reg-names", b"nvme\0ans\0")?;
    let sart = node(
        t,
        "/soc/sart@27bc50000",
        &["apple,t8112-sart", "apple,t6000-sart"],
    )?;
    cells(sart, "reg", &[2, 0x7bc50000, 0, 0x10000])?;
    let mbox = node(
        t,
        "/soc/mbox@277408000",
        &["apple,t8112-asc-mailbox", "apple,asc-mailbox-v4"],
    )?;
    cells(mbox, "reg", &[2, 0x77408000, 0, 0x4000])?;
    cells(mbox, "#mbox-cells", &[0])?;
    bytes(
        mbox,
        "interrupt-names",
        b"send-empty\0send-not-empty\0recv-empty\0recv-not-empty\0",
    )?;
    cells(nvme, "apple,sart", &[id(t, sart)?])?;
    cells(nvme, "mboxes", &[id(t, mbox)?])?;
    let aic = node(
        t,
        "/soc/interrupt-controller@23b0c0000",
        &["apple,t8112-aic", "apple,aic2"],
    )?;
    cells(aic, "#interrupt-cells", &[3])?;
    cells(nvme, "interrupt-parent", &[id(t, aic)?])?;
    cells(mbox, "interrupt-parent", &[id(t, aic)?])?;
    cells(nvme, "interrupts", &[0, 724, 4])?;
    cells(
        mbox,
        "interrupts",
        &[0, 717, 4, 0, 718, 4, 0, 719, 4, 0, 720, 4],
    )?;
    // Resolve provider identities and binding arity, not just equality of anonymous phandles.
    let pmgr = node(
        t,
        "/soc/power-management@23b700000",
        &["apple,t8112-pmgr", "apple,pmgr"],
    )?;
    cells(pmgr, "reg", &[2, 0x3b700000, 0, 0x14000])?;
    cells(pmgr, "#address-cells", &[1])?;
    cells(pmgr, "#size-cells", &[1])?;
    let mut ids = [0u32; 5];
    for (i, (label, offset, parents)) in [
        ("pcie_ref", 0x198, &[][..]),
        ("imx", 0x1a8, &[][..]),
        ("apcie", 0x348, &[1usize, 0][..]),
        ("ans", 0x428, &[1usize][..]),
        ("apcie_st", 0x450, &[2usize, 3][..]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut matches = pmgr
            .children()
            .filter(|n| n.property("label").and_then(|p| p.as_str()) == Some(label));
        let n = matches.next().ok_or(Error::Link)?;
        if matches.next().is_some()
            || !enabled(n)
            || !compatible(n, "apple,t8112-pmgr-pwrstate")
            || !compatible(n, "apple,pmgr-pwrstate")
        {
            return Err(Error::Link);
        }
        ids[i] = id(t, n)?;
        cells(n, "reg", &[offset, 4])?;
        cells(n, "#power-domain-cells", &[0])?;
        cells(n, "#reset-cells", &[0])?;
        let raw = n.property("power-domains").map(|p| p.value).unwrap_or(&[]);
        if raw.len() != parents.len() * 4
            || !raw
                .chunks_exact(4)
                .zip(parents)
                .all(|(v, p)| u32::from_be_bytes(v.try_into().unwrap()) == ids[*p])
        {
            return Err(Error::Link);
        }
    }
    cells(nvme, "power-domains", &[ids[3], ids[4]])?;
    bytes(nvme, "power-domain-names", b"ans\0apcie0\0")?;
    cells(nvme, "resets", &[ids[3]])?;
    cells(sart, "power-domains", &[ids[3]])?;
    cells(mbox, "power-domains", &[ids[3]])?;
    Ok(Qualified { _private: () })
}

/// Fresh loader handoff metadata is necessary, never sufficient authority.
/// The custodian must bind these tags/digests to the actual current kernel boot.
pub fn inspect_bound(t: &Fdt<'_>, boot: u64, adt: [u64; 4]) -> Result<Qualified, Error> {
    let q = inspect(t)?;
    let n = t.find_node("/chosen").ok_or(Error::Link)?;
    let epoch = property(n, "dross,ans-boot-epoch")?;
    if boot == 0 || epoch != boot.to_be_bytes() {
        return Err(Error::Link);
    }
    let raw = property(n, "dross,ans-adt-sha256")?;
    if raw.len() != 32
        || adt == [0; 4]
        || !raw
            .chunks_exact(8)
            .zip(adt)
            .all(|(b, v)| b == v.to_be_bytes())
    {
        return Err(Error::Link);
    }
    Ok(q)
}
