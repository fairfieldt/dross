// SPDX-License-Identifier: GPL-2.0-only
//! WCN3990 (WLAN): what the kernel keeps of Wi-Fi on the SDM845 phones (unified architecture §2.1, step 5.4). The
//! Wi-Fi service (user/qcom-wland) drives WLFW through the modem service's QRTR endpoint and runs the copy engines
//! and the station itself. The kernel admits the stock qcom,icnss node, and on the WLAN `SecureFirmware` resource
//! does the two things only it may: TrustZone's assignment of the MSA subregions WLFW returns, and the RPMh votes
//! for WLAN's rails and reference clock. Both go through the modem's session (qcom_secure_firmware), since WLAN's
//! firmware runs inside the modem's and the votes are part of the modem's power lease.
//!
//! Until the rails are on, the WLAN block hangs the bus: it can't be mapped (qcom_power::authorize_mmio) and its
//! SMMU domain can't be made (DMA_DOMAIN_CREATE).
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, secure_firmware as sf};
use qcom_mss::assign::{WLAN_MSA_BASE, WLAN_MSA_BYTES};
use wcn3990::snoc::regs;

/// The stock qcom,icnss node, its supplies and the WLAN block are admitted.
static ADMITTED: AtomicBool = AtomicBool::new(false);
/// WLAN's rails and reference clock are voted: held until reset.
static POWERED: AtomicBool = AtomicBool::new(false);

fn prop(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == value)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u32]) -> bool {
    n.property(name)
        .is_some_and(|p| p.value.len() == value.len() * 4 && p.value.chunks_exact(4).zip(value).all(|(a, b)| a == b.to_be_bytes()))
}

/// The stock R11 qcom,icnss node ABL hands over: WLAN membase, the twelve CE interrupts (SPI 414-425), Apps SMMU
/// stream 0x40/1, the four supplies the rail plan votes (qcom_platform::wlan) and the one no-map MSA reservation
/// (wlan_fw_region@0x8df00000) that WLFW's MSA_INFO offers. Metadata only; no MMIO.
pub(crate) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let node = tree.find_node("/soc/qcom,icnss@18800000").ok_or(Error::NotSupported)?;
    let irqs: Vec<u32> = (414..426).flat_map(|spi| [0, spi, 0]).collect();
    if !prop(&node, "compatible", b"qcom,icnss\0")
        || !cells(&node, "reg", &[regs::MEMBASE as u32, regs::MEMBASE_BYTES as u32, 0xa0000000, 0x10000000, 0xb0000000, 0x10000])
        || !cells(&node, "interrupts", &irqs)
        || !node.property("iommus").is_some_and(|p| p.value.len() == 12 && p.value[4..] == [0, 0, 0, 0x40, 0, 0, 0, 1])
        || !cells(&node, "qcom,wlan-msa-memory", &[0x100000])
    {
        return Err(Error::NotSupported);
    }
    for (supply, owner, rail, name) in [
        ("vdd-0.8-cx-mx-supply", "/soc/rpmh-regulator-ldoa5", "regulator-l5", "ldoa5"),
        ("vdd-1.8-xo-supply", "/soc/rpmh-regulator-ldoa7", "regulator-l7", "ldoa7"),
        ("vdd-1.3-rfa-supply", "/soc/rpmh-regulator-ldoa17", "regulator-l17", "ldoa17"),
        ("vdd-3.3-ch0-supply", "/soc/rpmh-regulator-ldoa25", "regulator-l25", "ldoa25"),
    ] {
        let id = node.property(supply).and_then(|p| p.as_usize()).filter(|v| *v <= u32::MAX as usize).ok_or(Error::NotSupported)?
            as u32;
        let owner = tree.find_node(owner).ok_or(Error::NotSupported)?;
        let mut resource = Vec::from(name.as_bytes());
        resource.push(0);
        if !prop(&owner, "qcom,resource-name", &resource)
            || !prop(&owner, "qcom,regulator-type", b"pmic4-ldo\0")
            || !owner.children().any(|c| c.name == rail && cells(&c, "phandle", &[id]))
        {
            return Err(Error::NotSupported);
        }
    }
    let reserved = tree.find_node("/reserved-memory").ok_or(Error::NotSupported)?;
    let msa = reserved
        .children()
        .filter(|n| {
            n.property("no-map").is_some()
                && n.reg().is_some_and(|mut r| {
                    r.next().is_some_and(|r| r.starting_address as u64 == WLAN_MSA_BASE && r.size == Some(WLAN_MSA_BYTES as usize))
                        && r.next().is_none()
                })
        })
        .count();
    if msa != 1 {
        return Err(Error::NotSupported);
    }
    if crate::mem::overlaps_ram(regs::MEMBASE, regs::MEMBASE_BYTES)
        || crate::mem::allocator_overlaps_releasable(regs::MEMBASE, regs::MEMBASE_BYTES)?
    {
        return Err(Error::AccessDenied);
    }
    ADMITTED.store(true, Ordering::Release);
    Ok(())
}

/// Whether [base, base+bytes) touches the WLAN block.
pub(crate) fn wlan_window(base: u64, bytes: u64) -> bool {
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    base < regs::MEMBASE + regs::MEMBASE_BYTES && end > regs::MEMBASE
}

/// Ok once WLAN's rails are on (the block may be mapped and its SMMU domain made); ShouldWait before; NotSupported
/// where the board's WLAN wasn't admitted.
pub(crate) fn wlan_ready() -> Result<(), Error> {
    if !ADMITTED.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    if POWERED.load(Ordering::Acquire) { Ok(()) } else { Err(Error::ShouldWait) }
}

/// SECURE_FIRMWARE on the WLAN resource (its base checked by the caller): `WLAN_POWER` or `WLAN_ASSIGN`.
pub(crate) fn operation(op: u64, a: [u64; 3]) -> Result<u64, Error> {
    if !ADMITTED.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    match op {
        sf::WLAN_POWER if a == [0; 3] => {
            if POWERED.load(Ordering::Acquire) {
                return Ok(0);
            }
            super::qcom_secure_firmware::wlan_rails()?;
            POWERED.store(true, Ordering::Release);
            crate::println!("wlan: rails and reference clock on");
            Ok(0)
        }
        sf::WLAN_ASSIGN if a[2] <= 1 => {
            super::qcom_secure_firmware::wlan_assign(a[0], a[1], a[2] == 1)?;
            Ok(0)
        }
        _ => Err(Error::InvalidArgs),
    }
}
