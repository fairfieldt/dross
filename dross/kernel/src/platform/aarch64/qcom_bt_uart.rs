// SPDX-License-Identifier: GPL-2.0-only
//! OnePlus 6 Bluetooth UART: GENI serial engine 6 of QUP wrapper 0 (engine
//! 0x898000+0x4000, wrapper 0x8c0000+0x6000), pins GPIO45 CTS, 46 RTS, 47 TX,
//! 48 RX in function qup6. Plan: phone/plans/bluetooth.md.
//!
//! Power profile 7 holds only the controller votes (geni::ControllerPower with
//! Engine::Uart6: MX/CX/XO, the QUP buses, GPLL0, GCC 0x5200c bits 6, 7 and
//! 16), the words the touch and speaker profiles already send. No rail, pin,
//! rate generator, DFS or engine register is written by this file.
//!
//! Admission reads only the handed FDT: the stock UART node with ABL's DTBO
//! entry 5 applied (status "ok"), its wrapper, GCC and TLMM, the stock pin
//! states it names, and `/vendor/bt_wcn3990`. No MMIO is read until a held
//! profile 7 lease shows the branches running.
use dross_abi::Error;
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{ClockObservation, ControllerPower, Engine, State},
    rpmh::Rsc,
};
use spin::Mutex;

const SE: u64 = 0x898000;
const SE_BYTES: u64 = 0x4000;
const WRAPPER: u64 = 0x8c0000;
const WRAPPER_BYTES: u64 = 0x6000;
/// GCC page with the wrapper 0 branches and the SE6 RCG and DFS banks (read only).
const GCC_QUP0: u64 = 0x117000;
/// R11 pinctrl-sdm845-v2.c:1492-1495: EAST tile 0x100000, TLMM 0x3400000 +
/// tile + 0x1000 x gpio (same rule as v6.12 pinctrl-sdm845.c:1161-1164).
pub(super) const PINS: [(u32, u64); 4] = [(45, 0x352d000), (46, 0x352e000), (47, 0x352f000), (48, 0x3530000)];

struct Admitted(());
static ADMITTED: Mutex<Option<Admitted>> = Mutex::new(None);

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name)
        .is_some_and(|p| p.value.len() == v.len() * 4 && p.value.chunks_exact(4).zip(v).all(|(a, b)| a == b.to_be_bytes()))
}
fn bytes(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == v)
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(n: &fdt::node::FdtNode<'_, '_>) -> bool {
    matches!(n.property("status").and_then(|p| p.as_str()), None | Some("ok" | "okay"))
}
fn phandle(tree: &fdt::Fdt<'_>, n: &fdt::node::FdtNode<'_, '_>) -> Option<u32> {
    let id = n.property("phandle").and_then(|p| p.as_usize()).filter(|v| *v != 0 && *v <= u32::MAX as usize)? as u32;
    (tree.all_nodes().filter(|n| cells(n, "phandle", &[id])).count() == 1).then_some(id)
}
/// One stock pin state node (mux + config), as the overlaid tree names it.
fn pin_state(n: &fdt::node::FdtNode<'_, '_>, pins: &[u8], bias: &str) -> bool {
    let (Some(mux), Some(cfg)) = (n.children().find(|c| c.name == "mux"), n.children().find(|c| c.name == "config")) else {
        return false;
    };
    bytes(&mux, "pins", pins)
        && bytes(&mux, "function", b"qup6\0")
        && bytes(&cfg, "pins", pins)
        && cells(&cfg, "drive-strength", &[2])
        && cfg.property(bias).is_some()
}

/// The handed tree's stock nodes, or the first check that refused.
fn admit(tree: &fdt::Fdt<'_>) -> Result<Admitted, &'static str> {
    let root = tree.find_node("/").ok_or("no root")?;
    let se = tree.find_node("/soc/qcom,qup_uart@0x898000").ok_or("no qcom,qup_uart@0x898000")?;
    let wrap = tree.find_node("/soc/qcom,qupv3_0_geni_se@8c0000").ok_or("no wrapper 0 node")?;
    let gcc = tree.find_node("/soc/qcom,gcc@100000").ok_or("no GCC node")?;
    let tlmm = tree.find_node("/soc/pinctrl@03400000").ok_or("no TLMM node")?;
    let bt = tree.find_node("/vendor/bt_wcn3990").ok_or("no /vendor/bt_wcn3990")?;
    let (Some(gcc_id), Some(wrap_id), Some(tlmm_id)) = (phandle(tree, &gcc), phandle(tree, &wrap), phandle(tree, &tlmm)) else {
        return Err("provider phandles");
    };
    if !compatible(&root, "qcom,sdm845") || !cells(&root, "qcom,msm-id", &[0x141, 0x20001]) {
        return Err("root is not SDM845 v2.1");
    }
    if !compatible(&gcc, "qcom,gcc-sdm845-v2.1") || !cells(&gcc, "reg", &[0x100000, 0x1f0000]) {
        return Err("GCC node");
    }
    if !compatible(&wrap, "qcom,qupv3-geni-se") || !cells(&wrap, "reg", &[WRAPPER as u32, WRAPPER_BYTES as u32]) {
        return Err("wrapper 0 node");
    }
    if !compatible(&tlmm, "qcom,sdm845-pinctrl-v2") || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60]) {
        return Err("TLMM node");
    }
    // Stock overlaid tree (DTBO entry 5 fragment@38): status "ok".
    if !compatible(&se, "qcom,msm-geni-serial-hs")
        || !matches!(se.property("status").and_then(|p| p.as_str()), Some("ok" | "okay"))
        || !cells(&se, "reg", &[SE as u32, SE_BYTES as u32])
        || !bytes(&se, "clock-names", b"se-clk\0m-ahb\0s-ahb\0")
        || !cells(&se, "clocks", &[gcc_id, 0x58, gcc_id, 0x6c, gcc_id, 0x6d])
        || !cells(&se, "qcom,wrapper-core", &[wrap_id])
    {
        return Err("UART node not the stock enabled engine 6");
    }
    // GIC SPI 607 through the PDC, and the TLMM GPIO48 wake line.
    let irq = se.property("interrupts-extended").map(|p| p.value).unwrap_or(&[]);
    let words: alloc::vec::Vec<u32> = irq.chunks_exact(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).collect();
    if words.len() != 7 || words[1..4] != [0, 607, 0] || words[4..7] != [tlmm_id, 48, 0] {
        return Err("UART interrupts");
    }
    // Pin states: the three nodes stock pinctrl-0 names, read for their values.
    let named = se.property("pinctrl-0").map(|p| p.value).unwrap_or(&[]);
    let expected = [
        ("/soc/pinctrl@03400000/qupv3_se6_4uart_pins/qupv3_se6_ctsrx", &b"gpio45\0gpio48\0"[..], "bias-no-pull"),
        ("/soc/pinctrl@03400000/qupv3_se6_4uart_pins/qupv3_se6_rts", &b"gpio46\0"[..], "bias-pull-down"),
        ("/soc/pinctrl@03400000/qupv3_se6_4uart_pins/qupv3_se6_tx", &b"gpio47\0"[..], "bias-pull-up"),
    ];
    if named.len() != 12 {
        return Err("UART pinctrl-0");
    }
    for ((path, pins, bias), id) in expected.into_iter().zip(named.chunks_exact(4)) {
        let node = tree.find_node(path).ok_or("UART pin node")?;
        if phandle(tree, &node).map(u32::to_be_bytes).as_ref().map(|b| &b[..]) != Some(id) || !pin_state(&node, pins, bias) {
            return Err("UART pin states not stock");
        }
    }
    if !compatible(&bt, "qca,wcn3990") || !enabled(&bt) || bt.property("qca,bt-reset-gpio").is_some() {
        return Err("bt_wcn3990 node");
    }
    Ok(Admitted(()))
}
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let a = admit(tree).map_err(|why| {
        crate::println!("qcom-bt-uart: FDT refused: {why}");
        Error::NotSupported
    })?;
    for (p, n) in PINS.iter().map(|&(_, p)| (p, 4096)).chain([(SE, SE_BYTES), (WRAPPER, WRAPPER_BYTES)]) {
        if crate::mem::overlaps_ram(p, n) || crate::mem::allocator_overlaps_releasable(p, n)? {
            return Err(Error::AccessDenied);
        }
    }
    let mut s = ADMITTED.lock();
    if s.is_some() {
        return Err(Error::Busy);
    }
    *s = Some(a);
    Ok(())
}
/// No user mapping of the engine, the wrapper, the four pin pages or the GCC
/// page of its clocks once admitted.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if ADMITTED.lock().is_none() {
        return false;
    }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    PINS.iter()
        .map(|&(_, p)| (p, 4096))
        .chain([(SE, SE_BYTES), (WRAPPER, WRAPPER_BYTES), (GCC_QUP0, 4096)])
        .any(|(p, n)| base < p + n && end > p)
}

fn common_error(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        common::Error::Busy | common::Error::Poisoned => Error::Busy,
        _ => Error::NotSupported,
    }
}
/// Profile 7's receipt: built only from acknowledged votes and two identical
/// running observations; kept until reset.
pub(super) struct ClocksHeld {
    power: ControllerPower,
    clock: ClockObservation,
}
impl ClocksHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == State::ControllerHeld && self.clock.controller_running() {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
}
/// Under the sole coordinator and a live finite guard (the caller's).
pub(super) fn acquire(io: &mut impl Registers, rsc: &mut Rsc, db: &Database<'_>) -> Result<ClocksHeld, Error> {
    if ADMITTED.lock().is_none() {
        return Err(Error::NotSupported);
    }
    let mut power = ControllerPower::prepare(db, Engine::Uart6).map_err(common_error)?;
    let clock = power.hold(io, rsc).map_err(|e| {
        crate::println!("qcom-bt-uart: clock votes refused {e:?}");
        common_error(e)
    })?;
    crate::println!(
        "qcom-bt-uart: votes {:08x} halts {:08x} {:08x} {:08x}",
        clock.votes,
        clock.branches[0],
        clock.branches[1],
        clock.branches[2]
    );
    Ok(ClocksHeld { power, clock })
}
