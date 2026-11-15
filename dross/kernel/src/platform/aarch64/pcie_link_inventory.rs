// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact J413 cold-link authority; no inferred DMA or radio-success grant.
use super::pcie_inventory::layout;

pub const PROFILE: &str = "j413-pcie-cold-link-v6";
pub const VERSION: u64 = 6;
pub const PAGE: u64 = 4096;
pub const RC_BASE: u64 = 0x680000000;
pub const RC_BYTES: u64 = 0x100000;
// fc0a0695 pcie-apple.c: CORE_PHY_DEFAULT_BASE(0), used when no phy0 reg exists.
pub const PHY0_OFFSET: u64 = 0x84000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
    pub writable: bool,
}
/// Where the link owner places the BCM4387's BARs in the host bridge's memory range (bus offsets, as pcid's
/// cold path assigns them; registers.rs), and their sizes (the chip's, which the cold path's sizing audit checks).
pub const WIFI_BAR2: (u64, u64) = (0, 0x1000000);
pub const WIFI_BAR0: (u64, u64) = (0x1000000, 0x10000);
pub const BT_BAR2: (u64, u64) = (0x2000000, 0x1000000);
pub const BT_BAR0: (u64, u64) = (0x3000000, 0x100000);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub windows: [Window; 6],
    pub power_domain_count: u8,
    pub pwren_binding: bool,
    pub memory: layout::PciRange,
    pub geometry: layout::Geometry,
    /// The Wi-Fi function's MSI: the first vector of the tree's msi-ranges.
    pub wifi_msi: u32,
}
impl Inventory {
    /// The CPU window of a BAR placed at (bus offset, size) in the memory range.
    pub fn bar(&self, (offset, size): (u64, u64)) -> Option<(u64, u64)> {
        Some((self.memory.cpu_at(offset, size)?, size))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ReadOnly(layout::Error),
    RcExtent,
    PhyGeometry,
    DartBinding,
    Msi,
}

pub fn inspect(tree: &fdt::Fdt<'_>) -> Result<Inventory, Error> {
    let old = layout::inspect(tree).map_err(Error::ReadOnly)?;
    let host = tree
        .find_node("/soc/pcie@690000000")
        .ok_or(Error::RcExtent)?;
    // Recheck the actual RC reg extent, not just a numeric address from a
    // source expectation. The frozen inspector also checks all six reg names.
    let rc = host
        .reg()
        .and_then(|mut r| r.nth(1))
        .ok_or(Error::RcExtent)?;
    if rc.starting_address as u64 != RC_BASE || rc.size != Some(RC_BYTES as usize) {
        return Err(Error::RcExtent);
    }
    // The old layout binds this exact phandle to T8110 DART0/reg/IRQ. New
    // read-only DART grants additionally require an enabled block sharing GP.
    let mapping = host.property("iommu-map").ok_or(Error::DartBinding)?;
    let handle = u32::from_be_bytes(
        mapping
            .value
            .get(4..8)
            .ok_or(Error::DartBinding)?
            .try_into()
            .map_err(|_| Error::DartBinding)?,
    );
    let dart = tree.find_phandle(handle).ok_or(Error::DartBinding)?;
    let gp = host
        .property("power-domains")
        .and_then(|p| p.value.get(..4))
        .ok_or(Error::DartBinding)?;
    if !dart
        .property("status")
        .is_none_or(|p| matches!(p.as_str(), Some("okay" | "ok")))
        || dart.property("power-domains").map(|p| p.value) != Some(gp)
    {
        return Err(Error::DartBinding);
    }
    let bar0 = old.memory.cpu_at(WIFI_BAR0.0, PAGE).ok_or(Error::RcExtent)?;
    if old.msi_count == 0 {
        return Err(Error::Msi);
    }
    let rc = old.geometry.rc;
    let phy = rc.checked_add(PHY0_OFFSET).ok_or(Error::PhyGeometry)?;
    let phy_end = phy.checked_add(PAGE).ok_or(Error::PhyGeometry)?;
    let rc_end = rc.checked_add(RC_BYTES).ok_or(Error::RcExtent)?;
    if phy % PAGE != 0 || phy_end > rc_end {
        return Err(Error::PhyGeometry);
    }
    Ok(Inventory {
        windows: [
            Window {
                name: "port",
                base: old.windows[0].base,
                writable: true,
            },
            Window {
                name: "phy",
                base: phy,
                writable: true,
            },
            Window {
                name: "root",
                base: old.windows[1].base,
                writable: true,
            },
            Window {
                name: "wifi",
                base: old.windows[2].base,
                writable: true,
            },
            Window {
                name: "bluetooth",
                base: old.windows[3].base,
                writable: false,
            },
            // BAR0's first page through the tree's memory range (bus c1000000 -> CPU 6c1000000 on J413).
            // Only the first ChipCommon register page, never BAR2 or DMA.
            Window {
                name: "bar0",
                base: bar0,
                writable: false,
            },
        ],
        power_domain_count: old.power_domain_count,
        pwren_binding: old.pwren_binding,
        memory: old.memory,
        geometry: old.geometry,
        wifi_msi: old.msi_first,
    })
}
