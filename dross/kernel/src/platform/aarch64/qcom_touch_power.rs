// SPDX-License-Identifier: GPL-2.0-only
//! Touch power profile (4) and the touchscreen's grants: mechanism only. The driver is userland's `qcom-touchd`.
//!
//! The profile holds what qcom_platform::geni::TouchPower votes, in its order: MX, CX and XO, the five QUP buses, then
//! GPLL0, the QUP wrapper 1 AHB clocks and the SE12 clock (`hold_controller`), then BOB at 3.6 V and LDO28 at 3.008 V,
//! the sensor's AVDD (`hold_analog_supply`). Before any vote it checks that SE12's DFS bank 0 runs from the 19.2 MHz
//! crystal, the rate the driver's I2C timing assumes; nothing here writes a rate, a pin or a serial-engine register.
//!
//! The grants, published only when the handed device tree has the stock touch wiring (`register`):
//! - `resource/qcom-touch-se`: I2C12's registers, `SE`. Mapping them, read or write, needs the touch lease: a read
//!   with the clocks off can hang the bus (as USB's windows, qcom_power::authorize_mmio).
//! - `hardware/qcom-tlmm-gpioN` for the five pins in `PINS`, one page each, read and write: the bus pins (49, 50),
//!   VIO enable (88), reset (99) and attention (125).
//! - `resource/qcom-touch-irq`: the sensor's attention line (GPIO125, level low), a pin of the TLMM summary interrupt
//!   that qcom_tlmm_irq.rs delivers through IRQ_BIND (`ATTENTION_SOURCE`). The driver sets the pin's trigger; the
//!   kernel turns it on at bind, off while a fire waits for the ack, and off at the last close.
//!
//! Every grant duplicates, so init can give each run of the service its own, and the lease follows the grant
//! (qcom_power::FOLLOWS_GRANT): a new run takes it over once the last holder has stopped, power as it was. The
//! interrupt is masked and unbound when its last handle closes; the pins and the registers keep what the last run left,
//! and the driver starts from reset whatever that was.
use super::qcom_power::OperationGuard;
use dross_abi::Error;
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{State, TouchPower},
    rpmh::Rsc,
};
use spin::Mutex;

/// I2C12's serial engine.
pub(super) const SE: (u64, u64) = (0xa90000, 0x4000);
/// The QUP wrapper 1 common registers and the GCC page with the QUP clocks: kernel-owned.
const KERNEL_OWNED: [(u64, u64); 2] = [(0x118000, 4096), (0xac0000, 0x6000)];
/// The sensor's pins and their TLMM pages: R11 pinctrl-sdm845-v2 (the handed tree's compatible), tile + 0x1000 * pin.
pub(super) const PINS: [(u8, u64); 5] = [(49, 0x3931000), (50, 0x3932000), (88, 0x3558000), (99, 0x3963000), (125, 0x357d000)];
/// SE12's own interrupt (SPI 357): checked against the tree; the driver polls its transfers instead.
const SE_IRQ: u32 = 389;
/// The attention pin and its interrupt source in the TLMM cascade.
pub(super) const ATTENTION: u8 = 125;
pub(super) const ATTENTION_SOURCE: u32 = super::qcom_tlmm_irq::PIN_SOURCE_BASE + ATTENTION as u32;
const PINCTRL_COMPATIBLE: &str = "qcom,sdm845-pinctrl-v2";

static ADMITTED: Mutex<bool> = Mutex::new(false);

fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, b: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == b)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == values.len() * 4 && p.value.chunks_exact(4).zip(values).all(|(a, b)| a == b.to_be_bytes())
    })
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn phandle(n: &fdt::node::FdtNode<'_, '_>) -> Option<u32> {
    n.property("phandle").and_then(|p| p.as_usize()).and_then(|v| u32::try_from(v).ok()).filter(|&v| v != 0)
}
fn unique(tree: &fdt::Fdt<'_>, id: u32) -> bool {
    tree.all_nodes().filter(|n| cells(n, "phandle", &[id])).count() == 1
}
fn reference<'b, 'a>(tree: &'b fdt::Fdt<'a>, n: &fdt::node::FdtNode<'_, '_>, name: &str) -> Result<fdt::node::FdtNode<'b, 'a>, Error> {
    let id = n.property(name).and_then(|p| p.as_usize()).and_then(|v| u32::try_from(v).ok()).ok_or(Error::NotSupported)?;
    if !unique(tree, id) {
        return Err(Error::NotSupported);
    }
    tree.find_phandle(id).ok_or(Error::NotSupported)
}
fn pin_state(n: fdt::node::FdtNode<'_, '_>, pins: &[u8], function: &[u8], drive: u32, bias: &str) -> bool {
    let Some(mux) = n.children().find(|n| n.name == "mux") else { return false };
    let Some(cfg) = n.children().find(|n| n.name == "config") else { return false };
    property(&mux, "pins", pins)
        && property(&mux, "function", function)
        && property(&cfg, "pins", pins)
        && cells(&cfg, "drive-strength", &[drive])
        && cfg.property(bias).is_some()
}

/// The handed tree's touch wiring, exactly as both phones' stock trees have it: the I2C12 node and its wrapper and
/// clocks, the one Synaptics child with its pins, supplies and panel, its pin states, the LDO28 supply, and no
/// field this plan doesn't know. Reads no register.
fn admit<'b, 'a>(tree: &'b fdt::Fdt<'a>) -> Result<fdt::node::FdtNode<'b, 'a>, Error> {
    let root = tree.find_node("/").ok_or(Error::NotSupported)?;
    let se = tree.find_node("/soc/i2c@a90000").ok_or(Error::NotSupported)?;
    let wrap = tree.find_node("/soc/qcom,qupv3_1_geni_se@ac0000").ok_or(Error::NotSupported)?;
    let gcc = tree.find_node("/soc/qcom,gcc@100000").ok_or(Error::NotSupported)?;
    let tlmm = tree.find_node("/soc/pinctrl@03400000").ok_or(Error::NotSupported)?;
    let (gcc_id, wrap_id, tlmm_id) = (
        phandle(&gcc).ok_or(Error::NotSupported)?,
        phandle(&wrap).ok_or(Error::NotSupported)?,
        phandle(&tlmm).ok_or(Error::NotSupported)?,
    );
    if !compatible(&root, "qcom,sdm845")
        || !cells(&root, "qcom,msm-id", &[0x141, 0x20001])
        || !compatible(&gcc, "qcom,gcc-sdm845-v2.1")
        || !cells(&gcc, "reg", &[0x100000, 0x1f0000])
        || !compatible(&se, "qcom,i2c-geni")
        || !cells(&se, "reg", &[0xa90000, 0x4000])
        || !cells(&se, "interrupts", &[0, SE_IRQ - 32, 0])
        || !property(&se, "clock-names", b"se-clk\0m-ahb\0s-ahb\0")
        || !cells(&se, "clocks", &[gcc_id, 100, gcc_id, 110, gcc_id, 111])
        || !cells(&se, "qcom,wrapper-core", &[wrap_id])
        || !property(&se, "pinctrl-names", b"default\0sleep\0")
        || !matches!(se.property("status").and_then(|p| p.as_str()), Some("ok" | "okay"))
        || !compatible(&wrap, "qcom,qupv3-geni-se")
        || !cells(&wrap, "reg", &[0xac0000, 0x6000])
        || !compatible(&tlmm, PINCTRL_COMPATIBLE)
        || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60])
        || !cells(&tlmm, "#gpio-cells", &[2])
        || tlmm.property("gpio-controller").is_none()
        || ![gcc_id, wrap_id, tlmm_id].into_iter().all(|id| unique(tree, id))
        || se.children().count() != 1
    {
        return Err(Error::NotSupported);
    }
    let child = se.children().next().ok_or(Error::NotSupported)?;
    if child.name != "synaptics-rmi-ts@20"
        || !compatible(&child, "HWK,synaptics,s3320")
        || !matches!(child.property("status").and_then(|p| p.as_str()), None | Some("ok" | "okay"))
        || !cells(&child, "interrupt-parent", &[tlmm_id])
        || !cells(&child, "interrupts", &[125, 0x2008])
        || !cells(&child, "reg", &[0x20])
        || !cells(&child, "synaptics,1v8-gpio", &[tlmm_id, 88, 0])
        || !cells(&child, "synaptics,reset-gpio", &[tlmm_id, 99, 0])
        || !cells(&child, "synaptics,irq-gpio", &[tlmm_id, 125, 0x2008])
        || !cells(&child, "synaptics,panel-coords", &[1080, 2160])
        || !cells(&child, "synaptics,display-coords", &[1080, 2160])
        || !cells(&child, "synaptics,avdd-voltage", &[3008000, 3008000])
        || !cells(&child, "synaptics,avdd-current", &[20000])
        || !property(&child, "pinctrl-names", b"pmx_ts_active\0pmx_ts_suspend\0")
    {
        return Err(Error::NotSupported);
    }
    // Another supply or pin needs its own plan, not an omission.
    let known = child.properties().all(|p| {
        matches!(
            p.name,
            "pinctrl-0"
                | "pinctrl-1"
                | "pinctrl-names"
                | "oem,support_hw_poweroff"
                | "oem,support_1080x2160_tp"
                // The OnePlus 6T's node (DTBO entry 21) adds these two markers; its wiring is the 6's, checked above.
                | "oem,support_1080x2340_tp"
                | "oem,fajta"
                | "synaptics,1v8-gpio"
                | "synaptics,irq-gpio"
                | "synaptics,reset-gpio"
                | "synaptics,panel-coords"
                | "synaptics,display-coords"
                | "synaptics,avdd-current"
                | "synaptics,avdd-voltage"
                | "synaptics,tx-rx-num"
                | "vdd_2v8-supply"
                | "interrupts"
                | "interrupt-parent"
                | "reg"
                | "compatible"
                | "status"
                | "phandle"
                | "linux,phandle"
        )
    });
    if !known {
        return Err(Error::NotSupported);
    }
    let se_pins = reference(tree, &se, "pinctrl-0")?;
    let ts_pins = reference(tree, &child, "pinctrl-0")?;
    let exact_se = tree.find_node("/soc/pinctrl@03400000/qupv3_se12_i2c_pins/qupv3_se12_i2c_active").ok_or(Error::NotSupported)?;
    let exact_ts = tree.find_node("/soc/pinctrl@03400000/ts_mux/ts_active").ok_or(Error::NotSupported)?;
    if phandle(&se_pins) != phandle(&exact_se) || phandle(&ts_pins) != phandle(&exact_ts) {
        return Err(Error::NotSupported);
    }
    let rail = reference(tree, &child, "vdd_2v8-supply")?;
    let owner = tree.find_node("/soc/rpmh-regulator-ldoa28").ok_or(Error::NotSupported)?;
    if !owner.children().any(|n| n.name == rail.name && phandle(&n) == phandle(&rail))
        || !property(&owner, "qcom,resource-name", b"ldoa28\0")
        || !property(&owner, "qcom,regulator-type", b"pmic4-ldo\0")
        || !property(&rail, "regulator-name", b"pm8998_l28\0")
        || !cells(&rail, "regulator-min-microvolt", &[2856000])
        || !cells(&rail, "regulator-max-microvolt", &[3008000])
        || !pin_state(se_pins, b"gpio49\0gpio50\0", b"qup12\0", 2, "bias-disable")
        || !pin_state(ts_pins, b"gpio99\0gpio125\0", b"gpio\0", 16, "bias-pull-up")
    {
        return Err(Error::NotSupported);
    }
    // No RAM under the windows the grants open.
    let mut ram_seen = false;
    for node in tree.all_nodes().filter(|n| property(n, "device_type", b"memory\0")) {
        ram_seen = true;
        for region in node.reg().ok_or(Error::NotSupported)? {
            let base = region.starting_address as u64;
            let end = base.checked_add(region.size.ok_or(Error::NotSupported)? as u64).ok_or(Error::OutOfRange)?;
            if windows().any(|(s, n)| s < end && base < s + n) {
                return Err(Error::AccessDenied);
            }
        }
    }
    if !ram_seen {
        return Err(Error::NotSupported);
    }
    for (base, bytes) in windows() {
        if crate::mem::overlaps_ram(base, bytes) || crate::mem::allocator_overlaps_releasable(base, bytes)? {
            return Err(Error::AccessDenied);
        }
    }
    Ok(se)
}
fn windows() -> impl Iterator<Item = (u64, u64)> {
    core::iter::once(SE).chain(KERNEL_OWNED).chain(PINS.into_iter().map(|(_, page)| (page, 4096)))
}

/// Metadata admission; on success the caller publishes the grants. Configures the interrupt's trigger from the tree.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let se = admit(tree)?;
    if super::devices::interrupt_of(&se) != Some(SE_IRQ) {
        return Err(Error::NotSupported);
    }
    let mut admitted = ADMITTED.lock();
    if *admitted {
        return Err(Error::Busy);
    }
    *admitted = true;
    Ok(())
}
pub(super) fn admitted() -> bool {
    *ADMITTED.lock()
}

/// Whether a physical range touches the serial engine: mapping it needs the touch lease.
pub(super) fn window(physical: u64, bytes: u64) -> bool {
    let end = physical.saturating_add(bytes);
    admitted() && physical < SE.0 + SE.1 && end > SE.0
}

/// Shared controls the touch grants never open: the wrapper's common registers and the QUP clock page.
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    let end = base.saturating_add(bytes);
    admitted() && KERNEL_OWNED.iter().any(|&(s, n)| base < s + n && end > s)
}

/// Already-copied CMDDB bytes only: what the plan will vote, for the boot log.
pub(super) fn report_command_db(db: &Database<'_>) {
    for name in ["QUP0", "bobb1", "ldoa28"] {
        match db.find(name) {
            Ok(r) => crate::println!("qcom-touch: db {name} type={} addr={:08x}", r.kind, r.address),
            Err(e) => crate::println!("qcom-touch: db {name} lookup refused {e:?}"),
        }
    }
}

fn common_error(e: common::Error) -> Error {
    match e {
        common::Error::Timeout(..) | common::Error::ControllerTimeout(..) => Error::TimedOut,
        common::Error::Busy | common::Error::Poisoned => Error::Busy,
        _ => Error::NotSupported,
    }
}

/// Only `acquire` makes this, after every vote was acknowledged and the controller clock read running.
pub(super) struct TouchHeld {
    power: TouchPower,
}
impl TouchHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == State::AnalogHeld { Ok(()) } else { Err(Error::Busy) }
    }
}

pub(super) fn acquire<R: Registers>(io: &mut R, rsc: &mut Rsc, db: &Database<'_>, guard: &dyn OperationGuard) -> Result<TouchHeld, Error> {
    let check = || guard.verify_deadline(crate::time::now_ns(), guard.deadline());
    check()?;
    if !admitted() {
        return Err(Error::NotSupported);
    }
    // GCC is always on: bank 0 of SE12's DFS, before any vote. The driver selects bank 0 and divides it for 400 kHz.
    let offsets = common::geni::performance_offsets(0).map_err(common_error)?;
    let root = common::geni::Engine::Touch12.root();
    let bank = common::geni::PerformanceBank {
        configuration: io.read(common::Block::Gcc, root + offsets[0]).map_err(common_error)?,
        m: io.read(common::Block::Gcc, root + offsets[1]).map_err(common_error)?,
        n: io.read(common::Block::Gcc, root + offsets[2]).map_err(common_error)?,
    };
    if !bank.cxo_19m2() {
        crate::println!("qcom-touch: SE12 DFS bank 0 is not the 19.2 MHz crystal ({:08x}); refused", bank.configuration);
        return Err(Error::NotSupported);
    }
    let mut power = TouchPower::prepare(db).map_err(common_error)?;
    let clock = power.hold_controller(io, rsc).map_err(common_error)?;
    check()?;
    power.hold_analog_supply(io, rsc).map_err(common_error)?;
    check()?;
    crate::println!("qcom-touch: power held: votes={:08x} root={:08x} cfg={:08x}; BOB and LDO28 on", clock.votes, clock.command, clock.configuration);
    Ok(TouchHeld { power })
}
