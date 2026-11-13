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
//!
//! UART_ATTACH at stage 2 is a read-only inventory, taken twice and compared:
//! the SE6 clock (votes, halts, RCG CMD/CFG/M/N/D, DFS control 0x17768 and the
//! eight DFS banks, clk-rcg2.c:52-57), thirteen engine status words, the
//! wrapper version (0x8c0004) and the CTL/IO words of GPIO45-48. It prints the
//! decoded values and which clock path of the plan (section 6) they select.
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, io};
use qcom_geni::uart::{self, Inventory, Oversampling};
use qcom_platform::{
    self as common, Block, Registers,
    cmd_db::Database,
    geni::{ClockObservation, ControllerPower, Engine, PerformanceBank, State},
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

// ---- Stage 2: read-only inventory (UART_ATTACH) ----

/// Engine words read (geni-se.h:78-118): status 0x40, M/S clock 0x48/0x4c,
/// FIFO interface 0x64, firmware 0x68, clock select 0x7c, DMA mode 0x258,
/// line inputs 0x908, FIFO parameters 0xe24/0xe28 (the plan's ten), plus the
/// GSI event enable 0xe18 and TX/RX FIFO status 0x800/0x804 that
/// uart::inventory and check_handoff need. All are status words with no read
/// side effect; the FIFO data windows (0x700, 0x780) are never read.
const ENGINE_READS: [u32; 13] = [0x40, 0x48, 0x4c, 0x64, 0x68, 0x7c, 0x258, 0x800, 0x804, 0x908, 0xe18, 0xe24, 0xe28];
/// Wrapper QUP_HW_VER (qcom-geni-se.c QUP_HW_VER_REG).
const WRAPPER_VERSION: u64 = 4;
/// Stock CTL bits 8:0 (pull 1:0, function 5:2, drive 8:6; R11
/// pinctrl-sdm845-v2.c PINGROUP): qup6 is function 1 on GPIO45-48
/// (:1492-1495) and 2 mA is drive 0; CTS and RX no pull, RTS pull-down, TX
/// pull-up, as the admitted stock pin states say.
const STOCK_CTL: [u32; 4] = [1 << 2, 1 << 2 | 1, 1 << 2 | 3, 1 << 2];
const ROLES: [&str; 4] = ["CTS", "RTS", "TX", "RX"];
/// Verdict word bits: 7:0 the clock path letter ('a', 'b', 'c' or '-'),
/// bit 8 pins differ from stock, bit 9 check_handoff accepted the engine,
/// bit 10 PASS. Mirrored in phone/btcheck.
pub(crate) const PINS_DIFFER: u64 = 1 << 8;
pub(crate) const HANDOFF_OK: u64 = 1 << 9;
pub(crate) const PASS: u64 = 1 << 10;
static ATTACHED: AtomicBool = AtomicBool::new(false);

/// Engine 6 window for uart::inventory: the listed reads only, never a write.
struct EngineReads(u64);
impl qcom_geni::Registers for EngineReads {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if !ENGINE_READS.contains(&o) {
            return Err(qcom_geni::Error::Mapping);
        }
        Ok(io::read32(self.0 + u64::from(o)))
    }
    fn write32(&mut self, _: u32, _: u32) -> qcom_geni::Result<()> {
        Err(qcom_geni::Error::Mapping)
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn pause(&mut self) {}
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    clock: ClockObservation,
    engine: Inventory,
    wrapper: u32,
    banks: [PerformanceBank; 8],
    pins: [[u32; 2]; 4],
}
/// The SE6 clock first: votes set, halts running, root on, twice the same.
/// Only then the engine, the wrapper, the DFS banks and the pins.
fn snapshot(gcc: &impl Registers) -> Result<Snapshot, &'static str> {
    let first = common::geni::observe_clock(gcc, Engine::Uart6).map_err(|_| "GCC read")?;
    let second = common::geni::observe_clock(gcc, Engine::Uart6).map_err(|_| "GCC read")?;
    if common::geni::stable_controller(&first, &second).is_err() {
        crate::println!(
            "bt-uart: SE6 clock not running: 5200c={:08x} halts {:08x} {:08x} {:08x} cmd={:08x}",
            second.votes,
            second.branches[0],
            second.branches[1],
            second.branches[2],
            second.command
        );
        return Err("SE6 clock not running");
    }
    let engine = uart::inventory(&EngineReads(crate::mem::map_mmio(SE, SE_BYTES))).map_err(|_| "engine read")?;
    let wrapper = io::read32(crate::mem::map_mmio(WRAPPER, WRAPPER_BYTES) + WRAPPER_VERSION);
    let root = Engine::Uart6.root();
    let mut banks = [PerformanceBank { configuration: 0, m: 0, n: 0 }; 8];
    for (level, bank) in banks.iter_mut().enumerate() {
        let [c, m, n] = common::geni::performance_offsets(level as u32).map_err(|_| "bank offset")?;
        let read = |o| gcc.read(Block::Gcc, root + o).map_err(|_| "GCC read");
        *bank = PerformanceBank { configuration: read(c)?, m: read(m)?, n: read(n)? };
    }
    let pins = PINS.map(|(_, page)| {
        let at = crate::mem::map_mmio(page, 4096);
        [io::read32(at), io::read32(at + 4)]
    });
    Ok(Snapshot { clock: first, engine, wrapper, banks, pins })
}

/// Hz as MHz with the fraction exact and trailing zeros dropped.
struct Mhz(u64);
impl core::fmt::Display for Mhz {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (whole, mut fraction, mut digits) = (self.0 / 1_000_000, self.0 % 1_000_000, 6);
        if fraction == 0 {
            return write!(f, "{whole}");
        }
        while fraction % 10 == 0 {
            fraction /= 10;
            digits -= 1;
        }
        write!(f, "{whole}.{fraction:0digits$}")
    }
}
fn pull(ctl: u32) -> &'static str {
    ["none", "down", "keeper", "up"][(ctl & 3) as usize]
}

/// Print the inventory; returns the verdict word.
fn report(s: &Snapshot, matched: bool) -> u64 {
    let e = &s.engine;
    crate::println!(
        "bt-uart: fw={:08x} protocol={} fifo-if={} dma={} gsi={:x}",
        e.fw_revision,
        e.protocol(),
        if e.fifo_disabled { "off" } else { "on" },
        if e.dma_mode { "on" } else { "off" },
        e.gsi_events
    );
    crate::println!(
        "bt-uart: status={:08x} txw={} rx={:08x} mclk={:08x} sclk={:08x} clksel={:x}",
        e.status,
        e.tx_words,
        e.rx_status,
        e.m_clock,
        e.s_clock,
        e.clock_select
    );
    crate::println!(
        "bt-uart: tx fifo {}x{} bit, rx fifo {}x{} bit, ios={:x} rx={} cts={}",
        e.tx_depth(),
        e.tx_width(),
        e.rx_depth(),
        e.rx_width(),
        e.ios,
        e.rx_high() as u8,
        e.cts_high() as u8
    );
    let oversampling = Oversampling::from_wrapper_version(s.wrapper);
    crate::println!("bt-uart: wrapper version {:08x}: {} clocks per bit", s.wrapper, oversampling.clocks());
    let c = &s.clock;
    let dfs = c.dfs & 1 != 0;
    let root = PerformanceBank { configuration: c.configuration, m: c.m, n: c.n };
    crate::println!(
        "bt-uart: RCG cmd={:08x} cfg={:08x} m={:x} n={:x} dfs={:08x}",
        c.command,
        c.configuration,
        c.m,
        c.n,
        c.dfs
    );
    match (dfs, root.rate_hz()) {
        (true, _) => crate::println!("bt-uart: DFS on, level {}, engine bank {}", c.dfs >> 1 & 15, e.clock_bank()),
        (false, Some(hz)) => crate::println!("bt-uart: DFS off, RCG {} MHz", Mhz(hz)),
        (false, None) => crate::println!("bt-uart: DFS off, RCG rate unknown"),
    }
    for (level, b) in s.banks.iter().enumerate() {
        match b.rate_hz() {
            Some(hz) => crate::println!("bt-uart: bank{level} {:08x} {:x} {:x}: {} MHz", b.configuration, b.m, b.n, Mhz(hz)),
            None => crate::println!("bt-uart: bank{level} {:08x} {:x} {:x}: ?", b.configuration, b.m, b.n),
        }
    }
    let mut differ = false;
    for (i, (&(gpio, _), [ctl, input])) in PINS.iter().zip(s.pins).enumerate() {
        let stock = ctl & 0x1ff == STOCK_CTL[i];
        differ |= !stock;
        crate::println!(
            "bt-uart: GPIO{gpio} {} ctl={ctl:x} f{} pull {} {}mA in={} {}",
            ROLES[i],
            ctl >> 2 & 15,
            pull(ctl),
            ((ctl >> 6 & 7) + 1) * 2,
            input & 1,
            if stock { "stock" } else { "NOT stock" }
        );
    }
    let handoff = uart::check_handoff(e);
    crate::println!("bt-uart: attach check {:?}", handoff);
    // Which start-up and run rates the clock already offers exactly.
    let rates: [Option<u64>; 8] = s.banks.map(|b| b.rate_hz());
    let reach = |baud| {
        dfs && rates
            .iter()
            .flatten()
            .any(|&hz| u32::try_from(hz).is_ok_and(|hz| uart::divider(hz, baud, oversampling).is_ok()))
    };
    let (start, run) = (reach(2400) && reach(115_200), reach(3_200_000));
    let path = match (dfs, start, run) {
        (false, ..) => b'c',
        (true, true, true) => b'a',
        (true, true, false) => b'b',
        (true, false, _) => b'-',
    };
    let why = match path {
        b'a' => "banks make 2400, 115200 and 3.2M",
        b'b' => "banks lack 3.2M, use a fallback",
        b'c' => "DFS off, kernel writes the RCG",
        _ => "banks lack a start-up rate, replan",
    };
    crate::println!(
        "bt-uart: verdict path ({}): {why}; pins {}",
        path as char,
        if differ { "need writing" } else { "as stock" }
    );
    crate::println!("bt-uart: snapshots {}", if matched { "match" } else { "DIFFER" });
    let pass = matched && e.protocol() == uart::PROTOCOL_UART;
    crate::println!("bt-uart: stage 2 {}", if pass { "PASS" } else { "FAIL" });
    u64::from(path)
        | if differ { PINS_DIFFER } else { 0 }
        | if handoff.is_ok() { HANDOFF_OK } else { 0 }
        | if pass { PASS } else { 0 }
}

/// UART_ATTACH, stage 2: once per boot, under this process's held profile 7
/// lease and the power registry lock. Two read-only snapshots, compared, then
/// the report. Writes nothing.
pub(crate) fn attach(
    process: &alloc::sync::Arc<crate::process::Process>,
    lease: &super::qcom_power::LeaseArc,
) -> Result<u64, Error> {
    if ADMITTED.lock().is_none() {
        return Err(Error::NotSupported);
    }
    if ATTACHED.swap(true, Ordering::AcqRel) {
        return Err(Error::Busy);
    }
    super::qcom_power::bt_read_only(process, lease, |gcc| {
        let (a, b) = snapshot(gcc).and_then(|a| snapshot(gcc).map(|b| (a, b))).map_err(|why| {
            crate::println!("bt-uart: stage 2 FAIL: {why}");
            Error::Busy
        })?;
        Ok(report(&a, a == b))
    })
}
