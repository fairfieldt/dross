// SPDX-License-Identifier: GPL-2.0-only
//! OnePlus 6 Bluetooth UART: GENI serial engine 6 of QUP wrapper 0 (engine
//! 0x898000+0x4000, wrapper 0x8c0000+0x6000), pins GPIO45 CTS, 46 RTS, 47 TX,
//! 48 RX in function qup6. Plan: phone/plans/bluetooth.md.
//!
//! Power profile 8 (qcom_platform::bt::BtPower): the engine's controller votes
//! (MX/CX/XO, the QUP buses, GPLL0, GCC 0x5200c bits 6, 7 and 16; the touch and
//! speaker words), then L7A 1800 mV, L17A 1304 mV and L25A 3104 mV in HPM and
//! rfclka2 on, the words wlan.rs votes for Wi-Fi. No off-vote.
//!
//! Admission reads only the handed FDT: the stock UART node with ABL's DTBO
//! entry 5 applied (status "ok"), its wrapper, GCC and TLMM, the stock pin
//! states it names, and `/vendor/bt_wcn3990`. No MMIO is read until a held
//! profile 8 lease shows the branches running.
//!
//! Stage 3 (plan sections 6 and 7). Every call runs under the caller's held
//! lease and the power registry lock, and is a bounded step:
//! - UART_ATTACH, once per boot: the stage 2 read-only inventory, taken twice
//!   and compared (SE6 clock, engine status words, wrapper version, DFS banks,
//!   GPIO45-48), printed; refused unless both snapshots match, the engine runs
//!   UART firmware with no command active, FIFO mode and DMA off, and DFS is
//!   off (clock path (c), the one stage 2 measured). Then GPIO45-48 to qup6 with
//!   stock's pulls at 2 mA, read back, and the engine attached in FIFO mode
//!   (qcom_geni::uart::Port::attach), receive running (started with
//!   UART_PARAM_RFR_OPEN, as R11 and v6.12's SE DMA path), polled, no interrupt.
//! - UART_LINE: one fixed line state, written with the read stopped and started
//!   again after (R11 set_termios), so RTS follows the new state; the RCG
//!   changes with the read stopped too, and the RX FIFO's bytes and error
//!   status survive the change.
//!   Boot2400NoFlow and Init115200* run the SE6 RCG at 7.3728 MHz (dividers
//!   96 and 2), Run3200000Flow at 102.4 MHz (divider 1), 32 clocks per bit;
//!   the RCG is written only when the rate
//!   changes (qcom_platform::bt::program_rate), with no transmit command
//!   running. Turning loopback off first ends an unfinished transmit, so
//!   loopback bytes never reach the pins.
//! - UART_SEND: at most one TX FIFO of bytes (32 words) as one transmit
//!   command, only when the previous one has finished; never waits for the
//!   line. Reports transmitter idle, TX FIFO empty, the RX and CTS levels the
//!   engine sees, and the pad levels of GPIO45-48 (TLMM "in", read only), so
//!   the RTS and TX pins the chip sees can be checked too. With flush 1 it
//!   first ends an unfinished transmit (Linux's write flush).
//! - UART_RECV: drains what the RX FIFO holds, once; or the error counters.
//!
//! Every refusal prints one line naming the call and the reason.
//!
//! Registers written, all here: GPIO45-48 CTL bits 8:0; the SE6 RCG CMD, CFG,
//! M, N and D (0x117754-0x117764); the engine 6 UART words uart.rs programs
//! (ENGINE_WRITES). The profile's votes are written by qcom_power.
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, io};
use qcom_geni::uart::{self, Inventory, LineState, Oversampling, Port, TxState};
use qcom_platform::{
    self as common, Block, Registers,
    bt::{BtPower, Rcg, UART_102M4, UART_7M3728},
    cmd_db::Database,
    geni::{ClockObservation, Engine, PerformanceBank},
    rpmh::Rsc,
};
use spin::Mutex;

const SE: u64 = 0x898000;
const SE_BYTES: u64 = 0x4000;
const WRAPPER: u64 = 0x8c0000;
const WRAPPER_BYTES: u64 = 0x6000;
/// GCC page with the wrapper 0 branches, the SE6 RCG and its DFS banks; only
/// the RCG's CMD/CFG/M/N/D are ever written (Se6Rcg).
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
fn geni_error(e: qcom_geni::Error) -> Error {
    use qcom_geni::Error as G;
    match e {
        G::Busy | G::Poisoned => Error::Busy,
        G::Timeout => Error::TimedOut,
        G::BadRequest => Error::InvalidArgs,
        G::Unsupported | G::Mapping => Error::NotSupported,
        G::Malformed | G::Nack | G::Arbitration | G::Bus | G::Incomplete | G::DeviceReset => Error::OutOfRange,
    }
}
/// Profile 8's receipt: built only from acknowledged votes and two identical
/// running observations; kept until reset.
pub(super) struct BtHeld {
    power: BtPower,
    clock: ClockObservation,
}
impl BtHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == common::bt::State::Held && self.clock.controller_running() {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
}
/// Under the sole coordinator and a live finite guard (the caller's).
pub(super) fn acquire(io: &mut impl Registers, rsc: &mut Rsc, db: &Database<'_>) -> Result<BtHeld, Error> {
    if ADMITTED.lock().is_none() {
        return Err(Error::NotSupported);
    }
    let mut power = BtPower::prepare(db).map_err(common_error)?;
    let held = power.hold(io, rsc);
    let acks = power.acks();
    let clock = held.map_err(|e| {
        crate::println!("qcom-bt-uart: votes refused {e:?}; RPMh acks rails {}/9, rfclka2 {}/1", acks.rails, acks.clock);
        common_error(e)
    })?;
    crate::println!(
        "qcom-bt-uart: votes {:08x} halts {:08x} {:08x} {:08x}; L7A 1800, L17A 1304, L25A 3104 mV HPM; rfclka2 voted; RPMh acks rails {}/9, rfclka2 {}/1",
        clock.votes,
        clock.branches[0],
        clock.branches[1],
        clock.branches[2],
        acks.rails,
        acks.clock
    );
    Ok(BtHeld { power, clock })
}

// ---- Read-only inventory (stage 2, the first half of UART_ATTACH) ----

/// Engine words read (geni-se.h:78-118): status 0x40, M/S clock 0x48/0x4c,
/// FIFO interface 0x64, firmware 0x68, clock select 0x7c, DMA mode 0x258,
/// line inputs 0x908, FIFO parameters 0xe24/0xe28 (the plan's ten), plus the
/// GSI event enable 0xe18 and TX/RX FIFO status 0x800/0x804 that
/// uart::inventory and check_handoff need. All are status words with no read
/// side effect; the FIFO data windows (0x700, 0x780) are never read here.
const ENGINE_READS: [u32; 13] = [0x40, 0x48, 0x4c, 0x64, 0x68, 0x7c, 0x258, 0x800, 0x804, 0x908, 0xe18, 0xe24, 0xe28];
/// Wrapper QUP_HW_VER (qcom-geni-se.c QUP_HW_VER_REG).
const WRAPPER_VERSION: u64 = 4;
/// CTL bits 8:0 (pull 1:0, function 5:2, drive 8:6; R11 pinctrl-sdm845-v2.c
/// PINGROUP :32-73): qup6 is function 1 on GPIO45-48 (:1492-1495, and v6.12
/// pinctrl-sdm845.c:1161-1164), 2 mA is drive 0 (R11 pinctrl-msm.c:332,
/// arg / 2 - 1); pulls from R11 sdm845-pinctrl.dtsi qupv3_se6_4uart_pins
/// (:2273-2311), which the admitted stock tree names: CTS and RX no pull (0),
/// RTS pull-down (1), TX pull-up (3) (R11 pinctrl-msm.c:215-218).
const STOCK_CTL: [u32; 4] = [1 << 2, 1 << 2 | 1, 1 << 2 | 3, 1 << 2];
const CTL_FIELDS: u32 = 0x1ff;
const ROLES: [&str; 4] = ["CTS", "RTS", "TX", "RX"];
/// UART_ATTACH result word bits: 7:0 the clock path letter ('a', 'b', 'c' or
/// '-'), bit 8 pins differed from stock at hand-off, bit 9 check_handoff
/// accepted the engine, bit 10 the inventory passed, bit 11 the pins are in
/// qup6 and the engine is attached. Mirrored in phone/btcheck.
pub(crate) const PINS_DIFFER: u64 = 1 << 8;
pub(crate) const HANDOFF_OK: u64 = 1 << 9;
pub(crate) const PASS: u64 = 1 << 10;
pub(crate) const ATTACHED_PORT: u64 = 1 << 11;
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

/// Print the inventory; returns the verdict word (bits 10:0).
fn report(s: &Snapshot, matched: bool) -> u64 {
    let e = &s.engine;
    crate::println!(
        "bt-uart: fw={:08x} protocol={} fifo-if={} dma={} gsi={:x} status={:08x} txw={} rx={:08x}",
        e.fw_revision,
        e.protocol(),
        if e.fifo_disabled { "off" } else { "on" },
        if e.dma_mode { "on" } else { "off" },
        e.gsi_events,
        e.status,
        e.tx_words,
        e.rx_status
    );
    let oversampling = Oversampling::from_wrapper_version(s.wrapper);
    crate::println!(
        "bt-uart: fifo tx {}x{} rx {}x{} bit; wrapper {:08x}: {} clocks per bit; ios={:x}",
        e.tx_depth(),
        e.tx_width(),
        e.rx_depth(),
        e.rx_width(),
        s.wrapper,
        oversampling.clocks(),
        e.ios
    );
    let c = &s.clock;
    let dfs = c.dfs & 1 != 0;
    let root = PerformanceBank { configuration: c.configuration, m: c.m, n: c.n };
    match (dfs, root.rate_hz()) {
        (true, _) => crate::println!("bt-uart: RCG cfg={:08x} dfs={:08x}: DFS on, level {}, engine bank {}", c.configuration, c.dfs, c.dfs >> 1 & 15, e.clock_bank()),
        (false, Some(hz)) => crate::println!("bt-uart: RCG cmd={:08x} cfg={:08x} dfs={:08x}: DFS off, {} MHz", c.command, c.configuration, c.dfs, Mhz(hz)),
        (false, None) => crate::println!("bt-uart: RCG cmd={:08x} cfg={:08x} dfs={:08x}: DFS off, rate unknown", c.command, c.configuration, c.dfs),
    }
    // The banks matter only under DFS.
    if dfs {
        for (level, b) in s.banks.iter().enumerate() {
            match b.rate_hz() {
                Some(hz) => crate::println!("bt-uart: bank{level} {:08x} {:x} {:x}: {} MHz", b.configuration, b.m, b.n, Mhz(hz)),
                None => crate::println!("bt-uart: bank{level} {:08x} {:x} {:x}: ?", b.configuration, b.m, b.n),
            }
        }
    }
    let differ = s.pins.iter().zip(STOCK_CTL).any(|([ctl, _], stock)| ctl & CTL_FIELDS != stock);
    let handoff = uart::check_handoff(e);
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
    let pass = matched && e.protocol() == uart::PROTOCOL_UART;
    crate::println!(
        "bt-uart: attach check {:?}; path ({}); pins {}; snapshots {}; inventory {}",
        handoff,
        path as char,
        if differ { "not stock" } else { "stock" },
        if matched { "match" } else { "DIFFER" },
        if pass { "PASS" } else { "FAIL" }
    );
    u64::from(path)
        | if differ { PINS_DIFFER } else { 0 }
        | if handoff.is_ok() { HANDOFF_OK } else { 0 }
        | if pass { PASS } else { 0 }
}

// ---- Stage 3 writes: pins, SE6 rate, engine 6 ----

/// GPIO45-48 to qup6 with stock's pulls at 2 mA, as R11 msm_pinmux_set_mux
/// (pinctrl-msm.c:145-176) and msm_config_group_set (:287-373) leave them:
/// CTL bits 8:0 replaced, OE (bit 9) and the rest kept, no IO or interrupt
/// register touched. A pin already in that state is not written. Each CTL is
/// read back; one line is printed.
fn route_pins() -> Result<(), Error> {
    let mut seen = [(0u32, 0u32); 4];
    for (i, &(_, page)) in PINS.iter().enumerate() {
        let at = crate::mem::map_mmio(page, 4096);
        let before = io::read32(at);
        let want = before & !CTL_FIELDS | STOCK_CTL[i];
        if before != want {
            io::write32(at, want);
        }
        seen[i] = (before, io::read32(at));
    }
    crate::println!(
        "bt-uart: pins qup6: 45 CTS {:x}->{:x}, 46 RTS {:x}->{:x}, 47 TX {:x}->{:x}, 48 RX {:x}->{:x}",
        seen[0].0,
        seen[0].1,
        seen[1].0,
        seen[1].1,
        seen[2].0,
        seen[2].1,
        seen[3].0,
        seen[3].1
    );
    for (i, (before, after)) in seen.into_iter().enumerate() {
        if after & 0x3ff != (before & !CTL_FIELDS | STOCK_CTL[i]) & 0x3ff {
            crate::println!("bt-uart: GPIO{} {} did not take qup6", PINS[i].0, ROLES[i]);
            return Err(Error::Busy);
        }
    }
    Ok(())
}

/// The SE6 RCG's CMD, CFG, M, N and D (GCC 0x17754-0x17764), nothing else,
/// for qcom_platform::bt::program_rate and Rcg::read.
struct Se6Rcg;
impl Se6Rcg {
    fn at(b: Block, o: u32) -> common::Result<u64> {
        let root = Engine::Uart6.root();
        if b != Block::Gcc || o % 4 != 0 || !(root..=root + 16).contains(&o) {
            return Err(common::Error::Mapping);
        }
        Ok(crate::mem::map_mmio(GCC_QUP0, 4096) + u64::from(o - 0x17000))
    }
}
impl Registers for Se6Rcg {
    fn read(&self, b: Block, o: u32) -> common::Result<u32> {
        Ok(io::read32(Self::at(b, o)?))
    }
    fn write(&mut self, b: Block, o: u32, v: u32) -> common::Result<()> {
        io::write32(Self::at(b, o)?, v);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn pause(&mut self) {
        core::hint::spin_loop();
    }
}

/// Engine 6 words uart.rs writes (qcom_geni::uart::reg): FORCE_DEFAULT 0x20,
/// OUTPUT_CTRL 0x24, CGC_CTRL 0x28, M/S clock 0x48/0x4c, LOOPBACK 0x22c,
/// BYTE_GRAN 0x254, TX_TRANS_CFG 0x25c, TX_PACK0/1 0x260/0x264, TX_WORD_LEN
/// 0x268, TX_STOP_BIT_LEN 0x26c, TX_TRANS_LEN 0x270, RX_TRANS_CFG 0x280,
/// RX_PACK0/1 0x284/0x288, RX_WORD_LEN 0x28c, RX_STALE_CNT 0x294,
/// TX/RX_PARITY_CFG 0x2a4/0x2a8, MANUAL_RFR 0x2ac, M command/control
/// 0x600/0x604, M IRQ enable/clear 0x614/0x618, S command/control
/// 0x630/0x634, S IRQ enable/clear 0x644/0x648, TX FIFO 0x700, TX/RX/RFR
/// watermarks 0x80c/0x810/0x814, GSI events 0xe18, SE IRQ enable 0xe1c, DMA
/// general config 0xe30 (clock gating only). Never a DMA address or length.
/// The S command takes one value only, S_CMD_START_READ.
const ENGINE_WRITES: [u32; 36] = [
    0x20, 0x24, 0x28, 0x48, 0x4c, 0x22c, 0x254, 0x25c, 0x260, 0x264, 0x268, 0x26c, 0x270, 0x280, 0x284, 0x288, 0x28c,
    0x294, 0x2a4, 0x2a8, 0x2ac, 0x600, 0x604, 0x614, 0x618, 0x630, 0x634, 0x644, 0x648, 0x700, 0x80c, 0x810, 0x814,
    0xe18, 0xe1c, 0xe30,
];
/// Further words uart.rs reads once attached: CGC_CTRL, the transfer and
/// parity configs, the M/S IRQ status, enable and S command control, and the
/// RX FIFO (0x780, which pops a word); and SE_UART_IO_MACRO_CTRL (0x240), read
/// once at attach and printed, never written: v6.12 qcom_geni_serial.c:1161-1172
/// reads it and writes it only for a board with swapped RX/TX or CTS/RTS
/// (bits 15:4 = 0x464, bits 3:0 = 3), which neither the stock nor the
/// mainline tree asks for.
/// SE_GENI_S_CMD0: UART_START_READ with UART_PARAM_RFR_OPEN, 0x08000080 (R11
/// msm_geni_serial.c:1103-1110; v6.12 qcom_geni_serial.c:843), at attach and
/// after each line change.
const S_COMMAND: u32 = 0x630;
const S_CMD_START_READ: u32 = uart::START_READ;
const ENGINE_RUN_READS: [u32; 12] = [0x28, 0x240, 0x25c, 0x280, 0x2a4, 0x2a8, 0x610, 0x614, 0x634, 0x640, 0x644, 0x780];
const IO_MACRO_CTRL: u32 = 0x240;
/// IOS bit 0 RX level, bit 1 CTS level (SE_GENI_IOS).
const IOS: u32 = 0x908;
/// TLMM IO register of each pin page: bit 0 is the pad's input level whatever
/// the function (R11 pinctrl-sdm845-v2.c:52, :62 io_reg = ctl + 4, in_bit 0;
/// pinctrl-msm.c:435-445 msm_gpio_get). Read only.
const PAD_IO: u64 = 4;
/// Pad levels of GPIO45 CTS, 46 RTS, 47 TX, 48 RX as bits 0-3.
fn pads() -> u32 {
    PINS.iter().enumerate().fold(0, |w, (i, &(_, page))| w | (io::read32(crate::mem::map_mmio(page, 4096) + PAD_IO) & 1) << i)
}
const ENGINE_DMA_CFG: u32 = 0xe30;
/// Engine 6 for the attached port: the listed words only.
struct EngineIo(u64);
impl EngineIo {
    fn new() -> Self {
        Self(crate::mem::map_mmio(SE, SE_BYTES))
    }
}
impl qcom_geni::Registers for EngineIo {
    fn read32(&self, o: u32) -> qcom_geni::Result<u32> {
        if !ENGINE_READS.contains(&o) && !ENGINE_RUN_READS.contains(&o) && o != ENGINE_DMA_CFG {
            return Err(qcom_geni::Error::Mapping);
        }
        Ok(io::read32(self.0 + u64::from(o)))
    }
    fn write32(&mut self, o: u32, v: u32) -> qcom_geni::Result<()> {
        if !ENGINE_WRITES.contains(&o) || (o == S_COMMAND && v != S_CMD_START_READ) {
            return Err(qcom_geni::Error::Mapping);
        }
        io::write32(self.0 + u64::from(o), v);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    /// About 1 us, so a poll count is a bound in microseconds.
    fn pause(&mut self) {
        let until = crate::time::now_ns().saturating_add(1000);
        while crate::time::now_ns() < until {
            core::hint::spin_loop();
        }
    }
}
/// Bound on uart.rs's own waits (stopping a running read at attach and at each
/// line change, cancelling a failed transmit): 1000 polls, about 1 ms, each.
const POLLS: u32 = 1000;
/// Bytes UART_SEND copies in and UART_RECV hands out per call.
pub(crate) const SEND_MAX: usize = 256;
pub(crate) const RECV_MAX: usize = 256;

struct BtPort {
    port: Port<EngineIo>,
    oversampling: Oversampling,
    /// Bytes one transmit command may hold: the whole TX FIFO.
    fifo_bytes: usize,
    /// The rate the RCG was last programmed to and read back at.
    rate: Option<u32>,
    loopback: bool,
    /// An RCG write failed; the rate is unknown. Only RECV still works.
    broken: bool,
}
static PORT: Mutex<Option<BtPort>> = Mutex::new(None);

/// UART_ATTACH: once per boot, under this process's held profile 8 lease and
/// the power registry lock. Two read-only snapshots, compared and printed;
/// then, only for the measured hand-off (inventory PASS, an idle UART engine,
/// DFS off), the pins and the engine. Returns the result word.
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
    super::qcom_power::bt_operation(process, lease, |gcc| {
        let (a, b) = snapshot(gcc).and_then(|a| snapshot(gcc).map(|b| (a, b))).map_err(|why| {
            crate::println!("bt-uart: inventory FAIL: {why}");
            Error::Busy
        })?;
        let word = report(&a, a == b);
        if word & PASS == 0 || word & HANDOFF_OK == 0 || word & 0xff != u64::from(b'c') {
            crate::println!("bt-uart: attach refused: needs inventory PASS, an idle UART engine and path (c)");
            return Ok(word);
        }
        route_pins()?;
        let port = Port::attach(EngineIo::new(), POLLS).map_err(|e| {
            crate::println!("bt-uart: engine attach refused {e:?}");
            geni_error(e)
        })?;
        let oversampling = Oversampling::from_wrapper_version(a.wrapper);
        let fifo_bytes = usize::from(a.engine.tx_depth()) * 4;
        let io_macro = qcom_geni::Registers::read32(&EngineIo::new(), IO_MACRO_CTRL).map_err(geni_error)?;
        crate::println!(
            "bt-uart: engine 6 attached: FIFO mode, polled, read running (RFR open), RTS watermark {} words; io-macro {io_macro:x}; pins cts/rts/tx/rx {:04b}",
            a.engine.rx_depth() - 2,
            pads().reverse_bits() >> 28
        );
        *PORT.lock() = Some(BtPort { port, oversampling, fifo_bytes, rate: None, loopback: false, broken: false });
        Ok(word | ATTACHED_PORT)
    })
}

/// Prints why `call` refused, then returns `e`.
fn refused(call: &str, e: Error, why: core::fmt::Arguments<'_>) -> Error {
    crate::println!("bt-uart: {call} refused {e:?}: {why}");
    e
}
/// The engine state a refusal is about: transmit command, TX FIFO, CTS and
/// RX levels (SE_GENI_IOS), poisoned.
struct TxReport(Result<TxState, Error>, Result<u32, Error>, bool);
impl TxReport {
    fn read(p: &BtPort) -> Self {
        Self(p.port.tx_state().map_err(geni_error), ios(), p.port.poisoned())
    }
}
impl core::fmt::Display for TxReport {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            Ok(tx) => write!(
                f,
                "transmit {}, TX FIFO {}",
                if tx.idle { "idle" } else { "running" },
                if tx.fifo_empty { "empty" } else { "not empty" }
            )?,
            Err(e) => write!(f, "state unread {e:?}")?,
        }
        if let Ok(ios) = self.1 {
            write!(f, ", cts {} rx {}", ios >> 1 & 1, ios & 1)?;
        }
        if self.2 {
            write!(f, ", port poisoned")?;
        }
        Ok(())
    }
}
fn ios() -> Result<u32, Error> {
    qcom_geni::Registers::read32(&EngineIo::new(), IOS).map_err(geni_error)
}
/// Linux's write flush (qcom_geni_serial_flush_buffer): ends an unfinished
/// transmit command, cancel else abort, each bounded by POLLS. Prints a line
/// only when it ended one or could not.
fn flush(p: &mut BtPort, call: &str) -> Result<(), Error> {
    match p.port.flush_tx(POLLS) {
        Ok(false) => Ok(()),
        Ok(true) => {
            crate::println!("bt-uart: {call}: unfinished transmit cancelled; {}", TxReport::read(p));
            Ok(())
        }
        Err(e) => Err(refused(call, geni_error(e), format_args!("transmit not cancelled ({e:?}); {}", TxReport::read(p)))),
    }
}

fn with_port<T>(
    process: &alloc::sync::Arc<crate::process::Process>,
    lease: &super::qcom_power::LeaseArc,
    call: &str,
    operation: impl FnOnce(&mut BtPort) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut reached = false;
    super::qcom_power::bt_operation(process, lease, |_| {
        reached = true;
        let mut slot = PORT.lock();
        let Some(p) = slot.as_mut() else {
            return Err(refused(call, Error::NotSupported, format_args!("engine not attached")));
        };
        operation(p)
    })
    .inspect_err(|e| {
        if !reached {
            crate::println!("bt-uart: {call} refused {e:?}: Bluetooth lease");
        }
    })
}

/// UART_LINE: state 0 Boot2400NoFlow, 1 Init115200NoFlow, 2 Init115200Flow,
/// 3 Run3200000Flow; loopback 0 or 1 (SE_UART_LOOPBACK_CFG, RX from TX and
/// CTS from RTS). In R11 set_termios's order (msm_geni_serial.c:1969-2068):
/// the read stopped (cancel, else abort, each bounded by POLLS; what the RX
/// FIFO held is kept for UART_RECV), the SE6 RCG programmed when the line
/// needs the other rate, the line words, and the read started again with
/// RFR_OPEN; a read that stops for neither poisons the port. The RCG line is
/// printed after the line change, so the console does not delay it. Refused while a transmit command runs, so a
/// change never cuts a byte; words a cancel left in the TX FIFO do not leave
/// without a command and do not refuse it. Turning loopback off first ends an unfinished
/// transmit (flush): those bytes were for the internal loop and must not
/// reach the pins. Returns the divider.
pub(crate) fn line(
    process: &alloc::sync::Arc<crate::process::Process>,
    lease: &super::qcom_power::LeaseArc,
    state: u64,
    loopback: u64,
) -> Result<u64, Error> {
    const CALL: &str = "UART_LINE";
    let line = match state {
        0 => LineState::Boot2400NoFlow,
        1 => LineState::Init115200NoFlow,
        2 => LineState::Init115200Flow,
        3 => LineState::Run3200000Flow,
        _ => return Err(refused(CALL, Error::InvalidArgs, format_args!("line state {state}"))),
    };
    if loopback > 1 {
        return Err(refused(CALL, Error::InvalidArgs, format_args!("loopback {loopback}")));
    }
    with_port(process, lease, CALL, |p| {
        if p.broken {
            return Err(refused(CALL, Error::Busy, format_args!("SE6 rate unknown after a refused RCG write")));
        }
        let row = if line == LineState::Run3200000Flow { UART_102M4 } else { UART_7M3728 };
        let divider = uart::divider(row.hz, line.baud(), p.oversampling)
            .map_err(|e| refused(CALL, geni_error(e), format_args!("no divider for {} baud ({e:?})", line.baud())))?;
        let unread = |e| refused(CALL, geni_error(e), format_args!("engine state unread"));
        let mut tx = p.port.tx_state().map_err(unread)?;
        if !tx.idle && p.loopback && loopback == 0 {
            flush(p, "UART_LINE loopback off")?;
            tx = p.port.tx_state().map_err(unread)?;
        }
        if !tx.idle {
            return Err(refused(CALL, Error::Busy, format_args!("{}", TxReport::read(p))));
        }
        let mut programmed = None;
        if p.rate != Some(row.hz) {
            if let Err(e) = p.port.stop_read(POLLS) {
                return Err(refused(CALL, geni_error(e), format_args!("read not stopped ({e:?}); {}", TxReport::read(p))));
            }
            p.rate = None;
            match common::bt::program_rate(&mut Se6Rcg, row) {
                Ok(r) => programmed = Some(r),
                Err(e) => {
                    p.broken = true;
                    crate::println!("bt-uart: RCG {} MHz refused {e:?}: {:x?}", Mhz(row.hz.into()), Rcg::read(&Se6Rcg));
                    return Err(common_error(e));
                }
            }
            p.rate = Some(row.hz);
        }
        if p.loopback != (loopback == 1) {
            if let Err(e) = p.port.set_loopback(loopback == 1) {
                return Err(refused(CALL, geni_error(e), format_args!("loopback {loopback} ({e:?}); {}", TxReport::read(p))));
            }
            p.loopback = loopback == 1;
        }
        let r = p.port.set_line(line, row.hz, p.oversampling, POLLS);
        if let Some(r) = programmed {
            crate::println!(
                "bt-uart: RCG {} MHz: cmd={:x} cfg={:x} m={:x} n={:x} d={:x}, root on",
                Mhz(row.hz.into()),
                r.command,
                r.configuration,
                r.m,
                r.n,
                r.d
            );
        }
        if let Err(e) = r {
            return Err(refused(CALL, geni_error(e), format_args!("line {state} ({e:?}); {}", TxReport::read(p))));
        }
        Ok(u64::from(divider))
    })
}

/// UART_SEND result: bits 31:0 bytes taken, bit 32 no transmit command
/// active, bit 33 TX FIFO empty, bit 34 RX level, bit 35 CTS level (both as
/// the engine sees them, SE_GENI_IOS), bits 39:36 the pad levels of GPIO45
/// CTS, 46 RTS, 47 TX and 48 RX (TLMM in, read after the send).
fn send_word(taken: usize, tx: TxState, ios: u32, pads: u32) -> u64 {
    taken as u64
        | u64::from(tx.idle) << 32
        | u64::from(tx.fifo_empty) << 33
        | u64::from(ios & 1) << 34
        | u64::from(ios >> 1 & 1) << 35
        | u64::from(pads & 15) << 36
}
/// UART_SEND: with `flush_first`, Linux's write flush first (an unfinished
/// transmit command cancelled, else aborted, each bounded by POLLS). Then,
/// when no transmit command runs, one new command for at most a TX FIFO of
/// `bytes` (all written into the FIFO at once, so nothing waits for the
/// line; words a cancel left are started over, as Linux start_tx_fifo);
/// otherwise, or for no bytes, only the state. Bounded by POLLS only on a
/// cancel.
pub(crate) fn send(
    process: &alloc::sync::Arc<crate::process::Process>,
    lease: &super::qcom_power::LeaseArc,
    bytes: &[u8],
    flush_first: bool,
) -> Result<u64, Error> {
    const CALL: &str = "UART_SEND";
    with_port(process, lease, CALL, |p| {
        if p.broken {
            return Err(refused(CALL, Error::Busy, format_args!("SE6 rate unknown after a refused RCG write")));
        }
        if flush_first {
            flush(p, "UART_SEND flush")?;
        }
        let level = || ios().map_err(|e| refused(CALL, e, format_args!("line levels unread")));
        let tx = p.port.tx_state().map_err(|e| refused(CALL, geni_error(e), format_args!("engine state unread")))?;
        if bytes.is_empty() || !tx.idle {
            return Ok(send_word(0, tx, level()?, pads()));
        }
        if !tx.fifo_empty {
            crate::println!("bt-uart: send starts over TX words a cancel left");
        }
        let n = bytes.len().min(p.fifo_bytes);
        let tx = match p.port.send(&bytes[..n], POLLS) {
            Ok(tx) => tx,
            Err(e) => return Err(refused(CALL, geni_error(e), format_args!("send of {n} ({e:?}); {}", TxReport::read(p)))),
        };
        Ok(send_word(n, tx, level()?, pads()))
    })
}
/// UART_RECV with an empty buffer: bits 15:0 overrun, 31:16 framing (S_GP_IRQ_1),
/// 47:32 break, 55:48 parity, 62:56 cancelled transmits, each saturating, and
/// bit 63 the port is poisoned.
fn counters_word(p: &BtPort) -> u64 {
    let c = p.port.counters();
    let sat = |v: u32, bits: u32| u64::from(v.min((1 << bits) - 1));
    sat(c.overrun, 16)
        | sat(c.framing, 16) << 16
        | sat(c.brk, 16) << 32
        | sat(c.parity, 8) << 48
        | sat(c.tx_cancelled, 7) << 56
        | u64::from(p.port.poisoned()) << 63
}
/// UART_RECV: one drain of the RX FIFO into `out` (at most RECV_MAX bytes),
/// no waiting; or, for an empty `out`, the error counters.
pub(crate) fn recv(
    process: &alloc::sync::Arc<crate::process::Process>,
    lease: &super::qcom_power::LeaseArc,
    out: &mut [u8],
) -> Result<u64, Error> {
    const CALL: &str = "UART_RECV";
    with_port(process, lease, CALL, |p| {
        if out.is_empty() {
            return Ok(counters_word(p));
        }
        match p.port.receive(out, 0) {
            Ok(n) => Ok(n as u64),
            Err(e) => Err(refused(CALL, geni_error(e), format_args!("receive ({e:?}); {}", TxReport::read(p)))),
        }
    })
}
