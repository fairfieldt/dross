// SPDX-License-Identifier: GPL-2.0-only
//! Fixed SDM845 I2C12 controller-only qualification. No peripheral authority,
//! analog vote, GPIO/RCG/DFS/reset/IRQ/I2C write or userspace MMIO grant exists.
use dross_abi::{Error, io};
use qcom_platform::{
    self as common, Registers,
    cmd_db::Database,
    geni::{ClockObservation, State, TouchPower},
    rpmh::Rsc,
};
use spin::Mutex;
const SCOPES: [(u64, u64); 3] = [(0x100000, 0x1f0000), (0xa90000, 0x4000), (0xac0000, 0x6000)];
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
}
static RESOURCES: Mutex<Option<Resources>> = Mutex::new(None);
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
/// Actual handed FDT, not a static DTB hash/overlay assumption. Disabled base
/// controller is explicitly admitted only for this new controller-RO profile.
/// Child count/status are recorded, never interpreted as peripheral/rail proof.
pub(super) fn admit(tree: &fdt::Fdt<'_>) -> Result<Resources, Error> {
    let root = tree.find_node("/").ok_or(Error::NotSupported)?;
    let se = tree.find_node("/soc/i2c@a90000").ok_or(Error::NotSupported)?;
    let wrap = tree
        .find_node("/soc/qcom,qupv3_1_geni_se@ac0000")
        .ok_or(Error::NotSupported)?;
    let gcc = tree.find_node("/soc/qcom,gcc@100000").ok_or(Error::NotSupported)?;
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
    let mut ram_seen = false;
    for node in tree.all_nodes().filter(|n| property(n, "device_type", b"memory\0")) {
        ram_seen = true;
        let regions = node.reg().ok_or(Error::NotSupported)?;
        for region in regions {
            let base = region.starting_address as u64;
            let bytes = region.size.ok_or(Error::NotSupported)? as u64;
            let end = base.checked_add(bytes).ok_or(Error::OutOfRange)?;
            if SCOPES.iter().any(|&(s, n)| s < end && base < s + n) {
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
        if crate::mem::overlaps_ram(base, bytes) || crate::mem::allocator_overlaps_releasable(base, bytes)? {
            return Err(Error::AccessDenied);
        }
    }
    Ok(Resources {
        status,
        children: se.children().count(),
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
pub(super) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if RESOURCES.lock().is_none() {
        return false;
    }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    [(0x118000, 4096), (0xa90000, 0x4000), (0xac0000, 0x6000)]
        .iter()
        .any(|&(s, n)| base < s + n && end > s)
}
/// Fixed seven-word read scope; formatting consumes only the returned cache.
pub(super) fn read_inventory(mut read: impl FnMut(u32) -> u32) -> [u32; 7] {
    let mut values = [0; 7];
    for (to, offset) in values.iter_mut().zip(INVENTORY) {
        *to = read(offset);
    }
    values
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
                        Ok(a) => crate::println!("qcom-geni-db: QUP0 unit={} width={} VCD={}", a.unit, a.width, a.vcd),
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
}
impl ControllerHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.power.state() == State::ControllerHeld && self.clock.controller_running() {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }
}
pub(super) fn acquire(io: &mut impl Registers, rsc: &mut Rsc, db: &Database<'_>) -> Result<ControllerHeld, Error> {
    let resources = (*RESOURCES.lock()).ok_or(Error::NotSupported)?;
    let mut power = TouchPower::prepare(db).map_err(common_error)?;
    let clock = power.hold_controller(io, rsc).map_err(common_error)?;
    // Sole power coordinator and a live finite guard are retained by caller.
    // All fixed MMIO extents passed FDT+allocator checks before any mapping.
    let mapping = crate::mem::map_mmio(0xa90000, 0x4000);
    let inventory = read_inventory(|offset| io::read32(mapping + u64::from(offset)));
    let after = common::geni::observe_clock(io, common::geni::Engine::Touch12).map_err(common_error)?;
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
    })
}
