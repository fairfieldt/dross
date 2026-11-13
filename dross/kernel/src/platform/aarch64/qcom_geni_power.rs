// SPDX-License-Identifier: GPL-2.0-only
//! Fixed SDM845 I2C12 controller-only qualification. No peripheral authority,
//! analog vote, GPIO/RCG/DFS/reset/IRQ/I2C write or userspace MMIO grant exists.
//! Qualified handed child metadata adds only fixed RO pin/DFS telemetry.
use dross_abi::{Error, io};
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{ClockObservation, State, TouchPower},
    rpmh::Rsc,
};
use spin::Mutex;
const SCOPES: [(u64, u64); 3] = [(0x100000, 0x1f0000), (0xa90000, 0x4000), (0xac0000, 0x6000)];
// R11 pinctrl-sdm845-v2 PINGROUP (exact FDT compatible): tile + 0x1000*gpio, CTL+0 and IO+4.
// See driver/qcom-geni/RO-TELEMETRY.md and the pinned C/source oracle.
const PINCTRL_COMPATIBLE: &str = "qcom,sdm845-pinctrl-v2";
pub(super) const GPIO_PAGES: [u64; 5] = [0x3931000, 0x3932000, 0x3558000, 0x3963000, 0x357d000];
const INVENTORY: [u32; 7] = [0x40, 0x64, 0x68, 0x258, 0xe18, 0xe24, 0xe28];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeStatus {
    Disabled,
    Enabled,
}
#[derive(Clone, Copy)]
pub(super) struct Resources {
    status: NodeStatus,
    children: usize,
    telemetry: bool,
    cold: Option<ColdMetadata>,
}
#[derive(Clone, Copy)]
struct ColdMetadata(());
impl Resources {
    pub(super) fn cold_supported(&self) -> bool {
        self.cold.is_some()
    }
}
static RESOURCES: Mutex<Option<Resources>> = Mutex::new(None);
fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, b: &[u8]) -> bool {
    n.property(name).is_some_and(|p| p.value == b)
}
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == values.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(values)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn reference<'b, 'a>(
    tree: &'b fdt::Fdt<'a>,
    n: &fdt::node::FdtNode<'_, '_>,
    name: &str,
) -> Result<fdt::node::FdtNode<'b, 'a>, Error> {
    let id = n
        .property(name)
        .and_then(|p| p.as_usize())
        .filter(|v| *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)?;
    if tree
        .all_nodes()
        .filter(|n| cells(n, "phandle", &[id as u32]))
        .count()
        != 1
    {
        return Err(Error::NotSupported);
    }
    tree.find_phandle(id as u32).ok_or(Error::NotSupported)
}
fn pin_state(
    n: fdt::node::FdtNode<'_, '_>,
    pins: &[u8],
    function: &[u8],
    drive: u32,
    bias: &str,
) -> bool {
    let Some(mux) = n.children().find(|n| n.name == "mux") else {
        return false;
    };
    let Some(cfg) = n.children().find(|n| n.name == "config") else {
        return false;
    };
    property(&mux, "pins", pins)
        && property(&mux, "function", function)
        && property(&cfg, "pins", pins)
        && cells(&cfg, "drive-strength", &[drive])
        && cfg.property(bias).is_some()
}
/// This is metadata/read-scope admission, not a peripheral supply or I2C proof.
/// Resolve references from the actual ABL-handed tree; never use static phandles.
fn touch_metadata(tree: &fdt::Fdt<'_>, se: &fdt::node::FdtNode<'_, '_>) -> Result<(), Error> {
    if se.children().count() != 1 {
        return Err(Error::NotSupported);
    }
    let child = se.children().next().ok_or(Error::NotSupported)?;
    let tlmm = tree
        .find_node("/soc/pinctrl@03400000")
        .ok_or(Error::NotSupported)?;
    let id = tlmm
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    if child.name != "synaptics-rmi-ts@20"
        || !compatible(&child, "HWK,synaptics,s3320")
        || !cells(&child, "interrupt-parent", &[id])
        || !cells(&child, "interrupts", &[125, 0x2008])
        || !cells(&child, "reg", &[0x20])
        || !cells(&child, "synaptics,1v8-gpio", &[id, 88, 0])
        || !cells(&child, "synaptics,reset-gpio", &[id, 99, 0])
        || !cells(&child, "synaptics,irq-gpio", &[id, 125, 0x2008])
        || !cells(&child, "synaptics,panel-coords", &[1080, 2160])
        || !cells(&child, "synaptics,display-coords", &[1080, 2160])
        || !cells(&child, "synaptics,avdd-voltage", &[3008000, 3008000])
        || !cells(&child, "synaptics,avdd-current", &[20000])
        || !compatible(&tlmm, PINCTRL_COMPATIBLE)
        || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60])
        || !property(&tlmm, "reg-names", b"pinctrl_regs\0spi_cfg_regs\0")
        || !cells(&tlmm, "#gpio-cells", &[2])
        || tlmm.property("gpio-controller").is_none()
    {
        return Err(Error::NotSupported);
    }
    let se_pins = reference(tree, se, "pinctrl-0")?;
    let ts_pins = reference(tree, &child, "pinctrl-0")?;
    let exact_se = tree
        .find_node("/soc/pinctrl@03400000/qupv3_se12_i2c_pins/qupv3_se12_i2c_active")
        .ok_or(Error::NotSupported)?;
    let exact_ts = tree
        .find_node("/soc/pinctrl@03400000/ts_mux/ts_active")
        .ok_or(Error::NotSupported)?;
    if se_pins.property("phandle").map(|p| p.value) != exact_se.property("phandle").map(|p| p.value)
        || ts_pins.property("phandle").map(|p| p.value)
            != exact_ts.property("phandle").map(|p| p.value)
    {
        return Err(Error::NotSupported);
    }
    let rail = reference(tree, &child, "vdd_2v8-supply")?;
    let owner = tree
        .find_node("/soc/rpmh-regulator-ldoa28")
        .ok_or(Error::NotSupported)?;
    if !owner.children().any(|n| {
        n.name == rail.name
            && n.property("phandle").map(|p| p.value) == rail.property("phandle").map(|p| p.value)
    }) || !property(&owner, "qcom,resource-name", b"ldoa28\0")
        || !property(&owner, "qcom,regulator-type", b"pmic4-ldo\0")
        || !property(&rail, "regulator-name", b"pm8998_l28\0")
        || !cells(&rail, "regulator-min-microvolt", &[2856000])
        || !cells(&rail, "regulator-max-microvolt", &[3008000])
        || !pin_state(se_pins, b"gpio49\0gpio50\0", b"qup12\0", 2, "bias-disable")
        || !pin_state(ts_pins, b"gpio99\0gpio125\0", b"gpio\0", 16, "bias-pull-up")
    {
        return Err(Error::NotSupported);
    }
    Ok(())
}
/// Actual handed FDT, not a static DTB hash/overlay assumption. Disabled base
/// controller is explicitly admitted only for this new controller-RO profile.
/// Enabled child metadata additionally admits fixed RO telemetry; neither grade
/// proves rail voltage, physical wiring or peripheral readiness.
pub(super) fn admit(tree: &fdt::Fdt<'_>) -> Result<Resources, Error> {
    let root = tree.find_node("/").ok_or(Error::NotSupported)?;
    let se = tree
        .find_node("/soc/i2c@a90000")
        .ok_or(Error::NotSupported)?;
    let wrap = tree
        .find_node("/soc/qcom,qupv3_1_geni_se@ac0000")
        .ok_or(Error::NotSupported)?;
    let gcc = tree
        .find_node("/soc/qcom,gcc@100000")
        .ok_or(Error::NotSupported)?;
    let gcc_id = gcc
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    let wrap_id = wrap
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    if !compatible(&root, "qcom,sdm845")
        || !cells(&root, "qcom,msm-id", &[0x141, 0x20001])
        || !compatible(&gcc, "qcom,gcc-sdm845-v2.1")
        || !cells(&gcc, "reg", &[0x100000, 0x1f0000])
        || !compatible(&se, "qcom,i2c-geni")
        || !cells(&se, "reg", &[0xa90000, 0x4000])
        || !cells(&se, "interrupts", &[0, 357, 0])
        || !property(&se, "clock-names", b"se-clk\0m-ahb\0s-ahb\0")
        || !cells(&se, "clocks", &[gcc_id, 100, gcc_id, 110, gcc_id, 111])
        || !cells(&se, "qcom,wrapper-core", &[wrap_id])
        || !compatible(&wrap, "qcom,qupv3-geni-se")
        || !cells(&wrap, "reg", &[0xac0000, 0x6000])
        || !cells(&wrap, "qcom,bus-mas-id", &[84])
        || !cells(&wrap, "qcom,bus-slv-id", &[512])
    {
        return Err(Error::NotSupported);
    }
    let status = match se.property("status").and_then(|p| p.as_str()) {
        Some("disabled") => NodeStatus::Disabled,
        Some("ok" | "okay") => NodeStatus::Enabled,
        _ => return Err(Error::NotSupported),
    };
    let telemetry = status == NodeStatus::Enabled;
    if telemetry {
        touch_metadata(tree, &se)?;
    }
    let mut ram_seen = false;
    for node in tree
        .all_nodes()
        .filter(|n| property(n, "device_type", b"memory\0"))
    {
        ram_seen = true;
        let regions = node.reg().ok_or(Error::NotSupported)?;
        for region in regions {
            let base = region.starting_address as u64;
            let bytes = region.size.ok_or(Error::NotSupported)? as u64;
            let end = base.checked_add(bytes).ok_or(Error::OutOfRange)?;
            if SCOPES.iter().any(|&(s, n)| s < end && base < s + n)
                || (telemetry && GPIO_PAGES.iter().any(|&s| s < end && base < s + 4096))
            {
                return Err(Error::AccessDenied);
            }
        }
    }
    if !ram_seen {
        return Err(Error::NotSupported);
    }
    for (base, bytes) in SCOPES {
        // Independent actual original allocator geometry, including allocated
        // pages/reclaimable regions. Never query a transient free-page bitmap.
        if crate::mem::overlaps_ram(base, bytes)
            || crate::mem::allocator_overlaps_releasable(base, bytes)?
        {
            return Err(Error::AccessDenied);
        }
    }
    if telemetry {
        for base in GPIO_PAGES {
            if crate::mem::overlaps_ram(base, 4096)
                || crate::mem::allocator_overlaps_releasable(base, 4096)?
            {
                return Err(Error::AccessDenied);
            }
        }
    }
    // This fixed cold path owns exactly AVDD LDO28 and GPIO88 VIO enable.
    // Added supplies/pins require another source-qualified plan, not omission.
    let cold = if telemetry {
        let child = se.children().next().ok_or(Error::NotSupported)?;
        let status = child.property("status").and_then(|p| p.as_str());
        let providers_unique = [
            gcc_id,
            wrap_id,
            tree.find_node("/soc/pinctrl@03400000")
                .and_then(|n| n.property("phandle"))
                .and_then(|p| p.as_usize())
                .unwrap_or(0) as u32,
        ]
        .into_iter()
        .all(|id| {
            id != 0
                && tree
                    .all_nodes()
                    .filter(|n| cells(n, "phandle", &[id]))
                    .count()
                    == 1
        });
        let fields_known = child.properties().all(|p| {
            matches!(
                p.name,
                "pinctrl-0"
                    | "pinctrl-1"
                    | "pinctrl-names"
                    | "oem,support_hw_poweroff"
                    | "oem,support_1080x2160_tp"
                    // The OnePlus 6T's node (DTBO entry 21) adds these two
                    // markers; its wiring is the 6's, checked above.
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
        if matches!(status, None | Some("ok" | "okay"))
            && providers_unique
            && fields_known
            && property(&se, "pinctrl-names", b"default\0sleep\0")
            && property(&child, "pinctrl-names", b"pmx_ts_active\0pmx_ts_suspend\0")
        {
            Some(ColdMetadata(()))
        } else {
            None
        }
    } else {
        None
    };
    Ok(Resources {
        status,
        children: se.children().count(),
        telemetry,
        cold,
    })
}
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    let r = admit(tree)?;
    let mut slot = RESOURCES.lock();
    if slot.is_some() {
        return Err(Error::Busy);
    }
    *slot = Some(r);
    Ok(())
}
pub(super) fn cold_admitted() -> bool {
    RESOURCES
        .lock()
        .as_ref()
        .is_some_and(Resources::cold_supported)
}
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    let Some(resources) = *RESOURCES.lock() else {
        return false;
    };
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    [(0x118000, 4096), (0xa90000, 0x4000), (0xac0000, 0x6000)]
        .iter()
        .any(|&(s, n)| base < s + n && end > s)
        || (resources.telemetry && GPIO_PAGES.iter().any(|&s| base < s + 4096 && end > s))
}
/// Fixed seven-word read scope; formatting consumes only the returned cache.
pub(super) fn read_inventory(mut read: impl FnMut(u32) -> u32) -> [u32; 7] {
    let mut values = [0; 7];
    for (to, offset) in values.iter_mut().zip(INVENTORY) {
        *to = read(offset);
    }
    values
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Telemetry {
    pub(super) selector: u32,
    pub(super) serial_clock: u32,
    pub(super) banks: [common::geni::PerformanceBank; 2],
}
/// Exact bounded source scope. Only the selected bank and target bank0, with
/// duplicate bank0 reads elided. No writes and no inference from static CFG.
pub(super) fn read_telemetry(
    mut se: impl FnMut(u32) -> u32,
    mut gcc: impl FnMut(u32) -> Result<u32, Error>,
) -> Result<Telemetry, Error> {
    let selector = se(0x7c);
    let serial_clock = se(0x48);
    common::geni::performance_offsets(selector).map_err(common_error)?;
    let mut banks = [common::geni::PerformanceBank {
        configuration: 0,
        m: 0,
        n: 0,
    }; 2];
    for (i, bank) in [0, selector].into_iter().enumerate() {
        if i == 1 && selector == 0 {
            banks[1] = banks[0];
            break;
        }
        let offsets = common::geni::performance_offsets(bank).map_err(common_error)?;
        banks[i] = common::geni::PerformanceBank {
            configuration: gcc(0x184d8 + offsets[0])?,
            m: gcc(0x184d8 + offsets[1])?,
            n: gcc(0x184d8 + offsets[2])?,
        };
    }
    Ok(Telemetry {
        selector,
        serial_clock,
        banks,
    })
}
pub(super) fn stable_telemetry(before: Telemetry, after: Telemetry) -> Result<(), Error> {
    if before == after {
        Ok(())
    } else {
        Err(Error::Busy)
    }
}
pub(super) fn read_gpio(mut read: impl FnMut(u64, u32) -> u32) -> [[u32; 3]; 5] {
    GPIO_PAGES.map(|base| [read(base, 0), read(base, 4), read(base, 8)])
}
/// Already-copied CMDDB bytes only: never diagnostic hardware access.
pub(super) fn report_command_db(db: &Database<'_>) {
    for name in ["QUP0", "bobb1", "ldoa28"] {
        match db.find(name) {
            Ok(r) => {
                crate::println!(
                    "qcom-geni-db: {name} type={} addr={:08x} aux={}",
                    r.kind,
                    r.address,
                    r.auxiliary.len()
                );
                if name == "QUP0" {
                    match r.bcm_aux() {
                        Ok(a) => crate::println!(
                            "qcom-geni-db: QUP0 unit={} width={} VCD={}",
                            a.unit,
                            a.width,
                            a.vcd
                        ),
                        Err(e) => crate::println!("qcom-geni-db: QUP0 auxiliary refused {e:?}"),
                    }
                }
            }
            Err(e) => crate::println!("qcom-geni-db: {name} lookup refused {e:?}"),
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
/// Only actual acknowledged controller votes construct this receipt. It owns
/// its source plan and cached inventory until reset; never a TouchReady proof.
pub(super) struct ControllerHeld {
    power: TouchPower,
    _resources: Resources,
    clock: ClockObservation,
    inventory: [u32; 7],
    _telemetry: Option<(Telemetry, [[u32; 3]; 5])>,
}
impl ControllerHeld {
    pub(super) fn cold_metadata(&self) -> Result<(), Error> {
        if self._resources.cold.is_some() {
            Ok(())
        } else {
            Err(Error::NotSupported)
        }
    }
    pub(super) fn hold_analog(
        &mut self,
        io: &mut impl Registers,
        rsc: &mut Rsc,
    ) -> Result<(), Error> {
        self.cold_metadata()?;
        self.power.hold_analog_supply(io, rsc).map_err(common_error)
    }
    pub(super) fn verify_analog(&self) -> Result<(), Error> {
        self.cold_metadata()?;
        if self.power.state() == State::AnalogHeld && self.clock.controller_running() {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == State::ControllerHeld
            && self.clock.controller_running()
            && self._resources.telemetry == self._telemetry.is_some()
        {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
}
pub(super) fn acquire(
    io: &mut impl Registers,
    rsc: &mut Rsc,
    db: &Database<'_>,
) -> Result<ControllerHeld, Error> {
    let resources = (*RESOURCES.lock()).ok_or(Error::NotSupported)?;
    let mut power = TouchPower::prepare(db).map_err(common_error)?;
    let clock = power.hold_controller(io, rsc).map_err(common_error)?;
    // Sole power coordinator and a live finite guard are retained by caller.
    // All fixed MMIO extents passed FDT+allocator checks before any mapping.
    let mapping = crate::mem::map_mmio(0xa90000, 0x4000);
    let inventory = read_inventory(|offset| io::read32(mapping + u64::from(offset)));
    let mut telemetry = None;
    if resources.telemetry {
        let mut read = || {
            read_telemetry(
                |o| io::read32(mapping + u64::from(o)),
                |o| io.read(common::Block::Gcc, o).map_err(common_error),
            )
        };
        let before = read()?;
        // Mux/OE/output latch observations only; no IRQ status, reset or pin write.
        let pages = GPIO_PAGES.map(|base| crate::mem::map_mmio(base, 4096));
        let gpio = read_gpio(|base, o| {
            let index = GPIO_PAGES
                .iter()
                .position(|&p| p == base)
                .expect("fixed GPIO page");
            io::read32(pages[index] + u64::from(o))
        });
        let after = read()?;
        stable_telemetry(before, after)?;
        telemetry = Some((before, gpio));
        crate::println!(
            "geni-ro: child/rail/pins OK CLKSEL={} MCLK={:08x}",
            before.selector,
            before.serial_clock
        );
        for (label, bank) in [("bank0", before.banks[0]), ("selected", before.banks[1])] {
            crate::println!(
                "geni-ro: {label} CFG={:08x} M={:08x} N={:08x} CXO19m2={}",
                bank.configuration,
                bank.m,
                bank.n,
                bank.cxo_19m2()
            );
        }
        for (pin, raw) in [49, 50, 88, 99, 125].into_iter().zip(gpio) {
            crate::println!(
                "geni-ro: GPIO{} CTL={:08x} IO={:08x} IRQ={:08x}",
                pin,
                raw[0],
                raw[1],
                raw[2]
            );
        }
    }
    let after =
        common::geni::observe_clock(io, common::geni::Engine::Touch12).map_err(common_error)?;
    common::geni::stable_controller(&clock, &after).map_err(common_error)?;
    crate::println!(
        "qcom-geni: controller-only status={:?} children={}",
        resources.status,
        resources.children
    );
    crate::println!(
        "qcom-geni: votes={:08x} root={:08x} cfg={:08x} DFS={:08x}",
        clock.votes,
        clock.command,
        clock.configuration,
        clock.dfs
    );
    crate::println!(
        "qcom-geni: STATUS={:08x} IF={:08x} FW={:08x}",
        inventory[0],
        inventory[1],
        inventory[2]
    );
    crate::println!(
        "qcom-geni: DMA={:08x} GSI={:08x} TX={:08x} RX={:08x}",
        inventory[3],
        inventory[4],
        inventory[5],
        inventory[6]
    );
    Ok(ControllerHeld {
        power,
        _resources: resources,
        clock,
        inventory,
        _telemetry: telemetry,
    })
}
