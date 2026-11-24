// SPDX-License-Identifier: GPL-2.0-only
//! Pack-gauge power profile (9) and the 6T's gauge grants: mechanism only. The driver is userland's `qcom-gauged`.
//!
//! The profile holds what qcom_platform::geni::ControllerPower votes for `Engine::Gauge10`, in its order: MX, CX and XO,
//! the five QUP buses, then GPLL0, the QUP wrapper 1 AHB clocks and the SE10 clock. No rail: the TI BQ27411 is powered
//! by the pack itself. Before any vote it checks that SE10's DFS bank 0 runs from the 19.2 MHz crystal, the rate the
//! driver's standard-mode I2C timing assumes; nothing here writes a rate, a pin or a serial-engine register.
//!
//! The grants, published only when the handed tree has the stock fajita gauge wiring and selects the external gauge
//! (`register`):
//! - `resource/qcom-gauge-se`: I2C10's registers, `SE`. Mapping them, read or write, needs the gauge lease: a read
//!   with the clocks off can hang the bus (as touch's, qcom_power::authorize_mmio).
//! - `hardware/qcom-tlmm-gpio55` and `-gpio56`, one page each, read and write: the bus pins (SCL, SDA), function
//!   `qup10`. The driver sets their mux; nothing else on the board uses them.
//!
//! The bus also carries the Dash microcontroller (0x26), whose I2C side is a firmware programmer: the driver, not this
//! file, keeps every transfer to the gauge's 0x55. Every grant duplicates and the lease follows the grant
//! (qcom_power::FOLLOWS_GRANT), so a new run of the service takes it over once the last holder has stopped.
//!
//! Sources: stock DTBO 21 (6T 11.1.2.2) i2c@a88000 and bq27541-battery@55, R11 pinctrl-sdm845-v2.c:1506-1509 (gpio55
//! and gpio56 are NORTH, qup10 is function 1), Linux v6.12 gcc-sdm845.c:620,2337 (SE10 RCG and branch), R11
//! qpnp-fg-gen3.c:4066-4078 (`oem,use_external_fg` makes the TI gauge the battery's source).
use super::qcom_power::OperationGuard;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{ClockObservation, ControllerPower, Engine, State},
    rpmh::Rsc,
};

/// I2C10's serial engine.
pub(super) const SE: (u64, u64) = (0xa88000, 0x4000);
/// The QUP wrapper 1 common registers and the GCC page with the QUP clocks: kernel-owned (as for touch).
const KERNEL_OWNED: [(u64, u64); 2] = [(0x118000, 4096), (0xac0000, 0x6000)];
/// The bus pins and their TLMM pages: tile + 0x1000 * pin.
pub(super) const PINS: [(u8, u64); 2] = [(55, 0x3937000), (56, 0x3938000)];
/// SE10's own interrupt (SPI 355): checked against the tree; the driver polls its transfers instead.
const SE_IRQ: u32 = 387;

static ADMITTED: AtomicBool = AtomicBool::new(false);

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == 4 * v.len() && p.value.chunks_exact(4).zip(v).all(|(a, b)| a == b.to_be_bytes())
    })
}
fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, b: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == b)
}
fn enabled(n: &fdt::node::FdtNode<'_, '_>) -> bool {
    matches!(n.property("status").and_then(|p| p.as_str()), None | Some("okay" | "ok"))
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
/// A nonzero phandle that exactly one node carries.
fn phandle(tree: &fdt::Fdt<'_>, n: &fdt::node::FdtNode<'_, '_>) -> Result<u32, Error> {
    n.property("phandle")
        .and_then(|p| p.as_usize())
        .and_then(|x| u32::try_from(x).ok())
        .filter(|&x| x != 0 && tree.all_nodes().filter(|n| cells(n, "phandle", &[x])).count() == 1)
        .ok_or(Error::NotSupported)
}
/// The stock `qupv3_se10_i2c_active` state: gpio55/56, function qup10, 2 mA, no pull.
fn active_pins(p: &fdt::node::FdtNode<'_, '_>) -> bool {
    p.children().any(|n| n.name == "mux" && property(&n, "pins", b"gpio55\0gpio56\0") && property(&n, "function", b"qup10\0"))
        && p.children().any(|n| {
            n.name == "config"
                && property(&n, "pins", b"gpio55\0gpio56\0")
                && cells(&n, "drive-strength", &[2])
                && n.property("bias-disable").is_some()
        })
}

fn windows() -> impl Iterator<Item = (u64, u64)> {
    core::iter::once(SE).chain(KERNEL_OWNED).chain(PINS.into_iter().map(|(_, page)| (page, 4096)))
}

/// The handed tree's gauge wiring, exactly as the 6T's stock tree (DTBO 21) has it, and a board that takes the battery's
/// readings from that gauge. Reads no register.
fn admit(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let get = |p| tree.find_node(p).ok_or(Error::NotSupported);
    let se = get("/soc/i2c@a88000")?;
    let gauge = get("/soc/i2c@a88000/bq27541-battery@55")?;
    let gcc = get("/soc/qcom,gcc@100000")?;
    let wrap = get("/soc/qcom,qupv3_1_geni_se@ac0000")?;
    let pins = get("/soc/pinctrl@03400000/qupv3_se10_i2c_pins/qupv3_se10_i2c_active")?;
    let gcc_id = phandle(tree, &gcc)?;
    if !compatible(&get("/")?, "qcom,sdm845")
        || !compatible(&gcc, "qcom,gcc-sdm845-v2.1")
        || !cells(&gcc, "reg", &[0x100000, 0x1f0000])
        || !compatible(&wrap, "qcom,qupv3-geni-se")
        || !cells(&wrap, "reg", &[0xac0000, 0x6000])
        || !cells(&se, "qcom,wrapper-core", &[phandle(tree, &wrap)?])
        // The 6T's touch node carries this marker (DTBO 21); the OnePlus 6's does not, and has no gauge plan here.
        || get("/soc/i2c@a90000/synaptics-rmi-ts@20")?.property("oem,fajta").is_none()
        || !enabled(&se)
        || !compatible(&se, "qcom,i2c-geni")
        || !cells(&se, "reg", &[SE.0 as u32, SE.1 as u32])
        || !cells(&se, "qcom,clk-freq-out", &[100000])
        || !cells(&se, "clocks", &[gcc_id, 96, gcc_id, 110, gcc_id, 111])
        || !cells(&se, "interrupts", &[0, SE_IRQ - 32, 0])
        || !cells(&se, "pinctrl-0", &[phandle(tree, &pins)?])
        || !active_pins(&pins)
        || !compatible(&get("/soc/pinctrl@03400000")?, "qcom,sdm845-pinctrl-v2")
        || !enabled(&gauge)
        || !compatible(&gauge, "ti,bq27541-battery")
        || !cells(&gauge, "reg", &[0x55])
        || se.children().filter(|n| enabled(n) && cells(n, "reg", &[0x55])).count() != 1
        || super::devices::interrupt_of(&se) != Some(SE_IRQ)
    {
        return Err(Error::NotSupported);
    }
    // The board reads its battery from this gauge (R11 qpnp-fg-gen3.c:4066-4078) and the charger's temperature regions
    // are the stock ones (DTBO 21: normal from 16 C, warm from 45 C). Without both, the gauge is not the charge
    // owner's reference and nothing is published.
    let fg = get("/soc/qcom,spmi@c440000/qcom,pmi8998@2/qpnp,fg")?;
    let chg = get("/soc/qcom,spmi@c440000/qcom,pmi8998@2/qcom,qpnp-smb2")?;
    if !(enabled(&fg)
        && compatible(&fg, "qcom,fg-gen3")
        && fg.property("oem,use_external_fg").is_some_and(|v| v.value.is_empty())
        && enabled(&chg)
        && compatible(&chg, "qcom,qpnp-smb2")
        && cells(&chg, "pre-normal-bat-decidegc", &[160])
        && cells(&chg, "warm-bat-decidegc", &[450]))
    {
        return Err(Error::NotSupported);
    }
    // No RAM under the windows the grants open.
    for (base, bytes) in windows() {
        if crate::mem::overlaps_ram(base, bytes) || crate::mem::allocator_overlaps_releasable(base, bytes)? {
            return Err(Error::AccessDenied);
        }
    }
    Ok(())
}

/// Metadata admission; on success the caller publishes the grants.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    admit(tree)?;
    if ADMITTED.swap(true, Ordering::AcqRel) {
        return Err(Error::Busy);
    }
    Ok(())
}
pub(super) fn admitted() -> bool {
    ADMITTED.load(Ordering::Acquire)
}

/// Whether a physical range touches the serial engine: mapping it needs the gauge lease.
pub(super) fn window(physical: u64, bytes: u64) -> bool {
    let end = physical.saturating_add(bytes);
    admitted() && physical < SE.0 + SE.1 && end > SE.0
}

/// Shared controls the gauge grants never open: the wrapper's common registers and the QUP clock page.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    let end = base.saturating_add(bytes);
    admitted() && KERNEL_OWNED.iter().any(|&(s, n)| base < s + n && end > s)
}

fn common_error(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        common::Error::Busy | common::Error::Poisoned => Error::Busy,
        _ => Error::NotSupported,
    }
}

/// Only `acquire` makes this, after every vote was acknowledged and the controller clock read running.
pub(super) struct GaugeHeld {
    power: ControllerPower,
}
impl GaugeHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == State::ControllerHeld && self.power.engine() == Engine::Gauge10 {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
}

pub(super) fn acquire<R: Registers>(io: &mut R, rsc: &mut Rsc, db: &Database<'_>, guard: &dyn OperationGuard) -> Result<GaugeHeld, Error> {
    let check = || guard.verify_deadline(crate::time::now_ns(), guard.deadline());
    check()?;
    if !admitted() {
        return Err(Error::NotSupported);
    }
    // GCC is always on: bank 0 of SE10's DFS, before any vote. The driver selects bank 0 and divides it for 100 kHz.
    let offsets = common::geni::performance_offsets(0).map_err(common_error)?;
    let root = Engine::Gauge10.root();
    let bank = common::geni::PerformanceBank {
        configuration: io.read(common::Block::Gcc, root + offsets[0]).map_err(common_error)?,
        m: io.read(common::Block::Gcc, root + offsets[1]).map_err(common_error)?,
        n: io.read(common::Block::Gcc, root + offsets[2]).map_err(common_error)?,
    };
    if !bank.cxo_19m2() {
        crate::println!("qcom-gauge: SE10 DFS bank 0 is not the 19.2 MHz crystal ({:08x}); refused", bank.configuration);
        return Err(Error::NotSupported);
    }
    let mut power = ControllerPower::prepare(db, Engine::Gauge10).map_err(common_error)?;
    let clock: ClockObservation = power.hold(io, rsc).map_err(common_error)?;
    check()?;
    crate::println!("qcom-gauge: power held: votes={:08x} root={:08x} cfg={:08x}", clock.votes, clock.command, clock.configuration);
    Ok(GaugeHeld { power })
}
