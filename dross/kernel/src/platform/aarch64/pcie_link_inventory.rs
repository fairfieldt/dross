// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact J413 cold-link authority; no inferred DMA or radio-success grant.
use super::pcie_inventory::layout;

pub const PROFILE: &str = "j413-pcie-cold-link-v5";
pub const VERSION: u64 = 5;
pub const PAGE: u64 = 4096;
pub const RC_BASE: u64 = 0x680000000;
pub const RC_BYTES: u64 = 0x100000;
// fc0a0695 pcie-apple.c: CORE_PHY_DEFAULT_BASE(0), used when no phy0 reg exists.
pub const PHY0_OFFSET: u64 = 0x84000;
pub const PHY0_BASE: u64 = RC_BASE + PHY0_OFFSET;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
    pub writable: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub windows: [Window; 8],
    pub power_domain_count: u8,
    pub pwren_binding: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ReadOnly(layout::Error),
    RcExtent,
    PhyGeometry,
    DartBinding,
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
    let phy_end = PHY0_BASE.checked_add(PAGE).ok_or(Error::PhyGeometry)?;
    let rc_end = RC_BASE.checked_add(RC_BYTES).ok_or(Error::RcExtent)?;
    if PHY0_BASE % PAGE != 0 || PHY0_BASE < RC_BASE || phy_end > rc_end {
        return Err(Error::PhyGeometry);
    }
    Ok(Inventory {
        windows: [
            Window {
                name: "port",
                base: layout::PORT0,
                writable: true,
            },
            Window {
                name: "phy",
                base: PHY0_BASE,
                writable: true,
            },
            Window {
                name: "root",
                base: layout::ROOT_PAGE,
                writable: true,
            },
            Window {
                name: "wifi",
                base: layout::WIFI_PAGE,
                writable: true,
            },
            Window {
                name: "bluetooth",
                base: layout::BT_PAGE,
                writable: false,
            },
            // Same strict DT ranges admission: bus c1000000 -> CPU6c1000000.
            // Only the first ChipCommon register page, never BAR2 or DMA.
            Window {
                name: "bar0",
                base: 0x6c1000000,
                writable: false,
            },
            // RO pages cover common registers, all256 TCR/TTBR slots. No
            // command, fault-ack, bypass or translation store is authorized.
            Window {
                name: "dart0",
                base: 0x681008000,
                writable: false,
            },
            Window {
                name: "dart1",
                base: 0x681009000,
                writable: false,
            },
        ],
        power_domain_count: old.power_domain_count,
        pwren_binding: old.pwren_binding,
    })
}
