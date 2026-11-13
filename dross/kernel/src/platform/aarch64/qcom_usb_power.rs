// SPDX-License-Identifier: GPL-2.0-only
//! Fixed USB device-mode power profile (7): the RPMh votes and GCC sequence of `qcom_platform::usb` for the DWC3 at 0x0a600000
//! and its QUSB2 PHY at 0x088e2000, after which `dwc3d` owns the controller, wrapper and PHY pages. Nothing here reads a
//! controller or PHY register: GCC is always on, they are not.
//!
//! Admission is metadata only, from the exact stock nodes (results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb
//! `ssusb@a600000`, its `dwc3@a600000` child and `qusb@88e2000`). The PHY's `qcom,qusb-phy-init-seq` must be one of the
//! sequences read in the stock trees: the base tree's (mainline's tuning), the OnePlus enchilada overlay's
//! (results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts:5189, the phone's DTBO entry 5 by SHA-256 in
//! results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json) or the OnePlus fajita overlay's (entry-21.dts:5302,
//! project 18801, the merged result in nine of the ten fajita entries; EVT1's entry 08 overrides it with bias 0x16 and is
//! refused). The one this boot's tree holds is published to the driver, so the PHY gets what the handed tree says. The fajita
//! overlay also names a gpio87 `usb_oe` pin state, which the stock driver changes only around its external pulldown
//! (phy-msm-qusb-v2.c at OnePlus 1f584f0f); nothing here touches it, so it stays as ABL's fastboot left it.
use super::qcom_power::OperationGuard;
use alloc::string::String;
use dross_abi::Error;
use qcom_platform::{self as common, Registers, cmd_db::Database, rpmh::Rsc, usb};
use spin::Mutex;

/// (value, offset) pairs, as the tree's cells hold them.
const BASE_SEQUENCE: [u32; 36] = [
    0x23, 0x210, 0x03, 0x04, 0x7c, 0x18c, 0x80, 0x2c, 0x0a, 0x184, 0x19, 0xb4, 0x40, 0x194, 0x20, 0x198, 0x21, 0x214, 0x08,
    0x220, 0x58, 0x224, 0x45, 0x240, 0x29, 0x244, 0xca, 0x248, 0x04, 0x24c, 0x03, 0x250, 0x00, 0x23c, 0x22, 0x210,
];
const OVERLAY_SEQUENCE: [u32; 36] = [
    0x23, 0x210, 0x03, 0x04, 0x7c, 0x18c, 0x80, 0x2c, 0x0a, 0x184, 0x19, 0xb4, 0x40, 0x194, 0x19, 0x198, 0x21, 0x214, 0x07,
    0x220, 0x58, 0x224, 0x46, 0x240, 0x2b, 0x244, 0xca, 0x248, 0x04, 0x24c, 0x03, 0x250, 0x00, 0x23c, 0x22, 0x210,
];
/// The enchilada overlay's but for BIAS_CTRL_2 (0x198) 0x12 and PORT_TUNE1 (0x240) 0x47.
const FAJITA_SEQUENCE: [u32; 36] = [
    0x23, 0x210, 0x03, 0x04, 0x7c, 0x18c, 0x80, 0x2c, 0x0a, 0x184, 0x19, 0xb4, 0x40, 0x194, 0x12, 0x198, 0x21, 0x214, 0x07,
    0x220, 0x58, 0x224, 0x47, 0x240, 0x2b, 0x244, 0xca, 0x248, 0x04, 0x24c, 0x03, 0x250, 0x00, 0x23c, 0x22, 0x210,
];
/// Writable windows the driver maps: the core, the wrapper's page and the PHY's page.
pub(super) const CORE: (u64, u64) = (0x0a600000, 0xd000);
pub(super) const QSCRATCH: (u64, u64) = (0x0a6f8000, 0x1000);
pub(super) const PHY: (u64, u64) = (0x088e2000, 0x1000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tuning {
    Base,
    Overlay,
    FajitaOverlay,
}
static ADMITTED: Mutex<Option<Tuning>> = Mutex::new(None);
/// The image's `/chosen` `dross,usb-session-ms`, if it asks for a USB session.
static SESSION_MS: Mutex<Option<u32>> = Mutex::new(None);
const DSTS: u64 = 0x0a60_c70c;

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == values.len() * 4 && p.value.chunks_exact(4).zip(values).all(|(a, b)| a == b.to_be_bytes())
    })
}
fn text(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == value)
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn first_reg(n: &fdt::node::FdtNode<'_, '_>, base: u64, size: usize) -> bool {
    n.reg().and_then(|mut r| r.next()).is_some_and(|r| r.starting_address as u64 == base && r.size == Some(size))
}
fn phandle(n: &fdt::node::FdtNode<'_, '_>) -> Option<u32> {
    n.property("phandle").and_then(|p| p.as_usize()).and_then(|v| u32::try_from(v).ok()).filter(|&v| v != 0)
}

/// Exact stock metadata only; reads no register. Ok(tuning) also records it for `phy_sequence`.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<Tuning, Error> {
    let wrapper = tree
        .all_nodes()
        .find(|n| compatible(n, "qcom,dwc-usb3-msm") && cells(n, "reg", &[0x0a600000, 0xf8c00, 0x088ee000, 0x400]))
        .ok_or(Error::NotSupported)?;
    let smmu = tree
        .all_nodes()
        .find(|n| compatible(n, "qcom,qsmmu-v500") && first_reg(n, 0x15000000, 0x80000))
        .ok_or(Error::NotSupported)?;
    let core = wrapper.children().find(|n| compatible(n, "snps,dwc3")).ok_or(Error::NotSupported)?;
    let phy = tree
        .all_nodes()
        .find(|n| compatible(n, "qcom,qusb2phy-v2") && first_reg(n, 0x088e2000, 0x400))
        .ok_or(Error::NotSupported)?;
    let phy_handle = phandle(&phy).ok_or(Error::NotSupported)?;
    if !cells(&wrapper, "iommus", &[phandle(&smmu).ok_or(Error::NotSupported)?, 0x740, 0])
        || !cells(&core, "reg", &[0x0a600000, 0xcd00])
        || !cells(&core, "interrupts", &[0, 0x85, 0])
        || !text(&core, "maximum-speed", b"high-speed\0")
        || !core.property("usb-phy").is_some_and(|p| p.value.get(..4) == Some(&phy_handle.to_be_bytes()))
    {
        return Err(Error::NotSupported);
    }
    let tuning = if cells(&phy, "qcom,qusb-phy-init-seq", &OVERLAY_SEQUENCE) {
        Tuning::Overlay
    } else if cells(&phy, "qcom,qusb-phy-init-seq", &FAJITA_SEQUENCE) {
        Tuning::FajitaOverlay
    } else if cells(&phy, "qcom,qusb-phy-init-seq", &BASE_SEQUENCE) {
        Tuning::Base
    } else {
        crate::println!("qcom-usb: PHY init sequence is neither stock tree's; refused");
        return Err(Error::NotSupported);
    };
    let mut admitted = ADMITTED.lock();
    if admitted.is_some() {
        return Err(Error::Busy);
    }
    *admitted = Some(tuning);
    *SESSION_MS.lock() = tree
        .find_node("/chosen")
        .and_then(|c| c.property("dross,usb-session-ms"))
        .and_then(|p| <[u8; 4]>::try_from(p.value).ok())
        .map(u32::from_be_bytes);
    Ok(tuning)
}

pub(super) fn admitted() -> bool {
    ADMITTED.lock().is_some()
}

/// `VALUE@OFFSET,...` in hex, the driver's `qcom-usb-phy-seq`.
pub(super) fn phy_sequence() -> Option<String> {
    let sequence = match (*ADMITTED.lock())? {
        Tuning::Base => &BASE_SEQUENCE,
        Tuning::Overlay => &OVERLAY_SEQUENCE,
        Tuning::FajitaOverlay => &FAJITA_SEQUENCE,
    };
    let mut out = String::new();
    for pair in sequence.chunks_exact(2) {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&alloc::format!("{:02x}@{:x}", pair[0], pair[1]));
    }
    Some(out)
}

/// The driver's windows: mapping any of them needs the USB lease, read or write, as a read with the clocks off can hang the bus.
/// Whether the host is driving the bus now, read by the kernel from DSTS (Linux core.h): the core running (DEVCTRLHLT
/// clear), the link on (USBLNKST, bits 21:18, 0 = ON at high speed) and the start-of-frame number (bits 16:3) different
/// 300 us later, which only a host's SOFs advance: one every 125 us. Only the USB lease holder asks, so the block is clocked.
pub(super) fn link_live() -> (bool, u32) {
    let at = crate::mem::map_mmio(DSTS & !0xfff, 4096) + (DSTS & 0xfff);
    let first = dross_abi::io::read32(at);
    crate::time::delay_us(300);
    let second = dross_abi::io::read32(at);
    let running = second & (1 << 22) == 0;
    let on = second >> 18 & 0xf == 0;
    let frames = (first >> 3 & 0x3fff) != (second >> 3 & 0x3fff);
    (running && on && frames, second)
}

pub(super) fn window(physical: u64, bytes: u64) -> bool {
    let end = physical.saturating_add(bytes);
    admitted() && [CORE, QSCRATCH, PHY].iter().any(|&(base, size)| physical < base + size && end > base)
}

fn common_error(error: common::Error) -> Error {
    match error {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        common::Error::Busy | common::Error::Poisoned => Error::Busy,
        common::Error::MalformedDb | common::Error::BadCommand => Error::InvalidArgs,
        _ => Error::NotSupported,
    }
}
fn verify_guard(guard: &dyn OperationGuard) -> Result<(), Error> {
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())
}

/// Only `acquire` makes this, after every vote was acknowledged and every GCC step read back.
pub(super) struct UsbHeld {
    acknowledged: u64,
}
impl UsbHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.acknowledged != usb::COMMANDS as u64 + 1 {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}

fn report(label: &str, words: &[u32; usb::REPORT.len()]) {
    // REPORT order: GDSCR CFG, BCR, master CMD CFG, mock CMD CFG, cfg_noc master aggre sleep mock, ahb2phy, TBU2 GDSC.
    let w = words;
    crate::println!(
        "qcom-usb: {label} gdsc {:08x} {:08x} bcr {:x} rcg {:08x} {:08x} {:08x} {:08x}",
        w[0], w[1], w[2], w[3], w[4], w[5], w[6]
    );
    crate::println!(
        "qcom-usb: {label} branches {:08x} {:08x} {:08x} {:08x} {:08x} phy-ahb {:08x} tbu2 {:08x}",
        w[7], w[8], w[9], w[10], w[11], w[12], w[13]
    );
}

pub(super) fn acquire<R: Registers>(io: &mut R, rsc: &mut Rsc, db: &Database<'_>, guard: &dyn OperationGuard) -> Result<UsbHeld, Error> {
    verify_guard(guard)?;
    if !admitted() {
        return Err(Error::NotSupported);
    }
    let mut plan = usb::UsbPower::prepare(db).map_err(common_error)?;
    if let Ok(before) = usb::observe(io) {
        report("before", &before);
    }
    let initial = rsc.completed();
    let observed = plan.hold(io, rsc).map_err(|e| {
        crate::println!("qcom-usb: power refused {e:?} after {} acknowledgements", rsc.completed() - initial);
        common_error(e)
    })?;
    verify_guard(guard)?;
    report("after", &observed.after);
    if let Some(ms) = *SESSION_MS.lock() {
        // Asked for once, here, with the value the image carries; the runtime refuses it above its 10 min cap.
        match super::qcom_watchdog_runtime::allow_usb_session(ms as u64 * 1_000_000) {
            Ok(()) => crate::println!("qcom-usb: session of {ms} ms allowed: pets only while host frames move"),
            Err(e) => crate::println!("qcom-usb: session of {ms} ms refused {e:?}"),
        }
    }
    Ok(UsbHeld { acknowledged: rsc.completed() - initial })
}
