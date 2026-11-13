// SPDX-License-Identifier: GPL-2.0-only
//! Kernel owner of the SDM845 SPMI PMIC arbiter. The engine and the named control sequences are driver/qcom-spmi; this
//! file admits the exact stock node, maps the blocks a read needs (core, ownership table, EE 0 observer), probes lazily
//! on the first call (after the finite probe watchdog is armed) and answers `PMIC` read calls against fixed ranges.
//! `PMIC_CONTROL` calls (key interrupts, vibration) additionally map the 4 KiB write-channel page of each
//! channel a profile needs and the EE 0 accumulated-status page; every write still goes through the crate's
//! per-profile write list, with read-back. Key pins on the TLMM are handled here with the qcom-tlmm table.
//! Sources: driver/qcom-spmi/PROVENANCE.md; node /soc/qcom,spmi@c440000 in
//! results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb.
use alloc::{boxed::Box, sync::{Arc, Weak}};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, io, pmic};
use qcom_spmi::{Arbiter, Regs, SDM845, controls, inventory};
use spin::Mutex;
use crate::{process::Process, resource::{Kind, Resource}};
use super::qcom_custody::{Arm, Holder, Refusal, Sources};

/// Windows mapped for reads: (physical base, length). Each lies inside a block named by the stock node.
const WINDOWS: [(u64, u64); 3] = [(SDM845.core, 0x2000), (SDM845.cnfg, 0x1000), (SDM845.obsrvr, 0x10000)];
/// Every block of the stock node, reserved against generic physical grants: core, chnls, obsrvr, intr, cnfg.
const BLOCKS: [(u64, u64); 5] =
    [(0x0c44_0000, 0x1100), (0x0c60_0000, 0x200_0000), (0x0e60_0000, 0x10_0000), (0x0e70_0000, 0xa_0000), (0x0c40_a000, 0x2_6000)];
/// Mapped windows: (physical base, length, virtual base). Fixed read windows first, write-channel pages added on demand.
struct Mmio {
    windows: [(u64, u64, u64); 64],
    count: usize,
}
impl Mmio {
    fn map(&mut self, base: u64, len: u64) {
        assert!(self.count < self.windows.len());
        self.windows[self.count] = (base, len, crate::mem::map_mmio(base, len));
        self.count += 1;
    }
    fn address(&self, physical: u64) -> u64 {
        for &(base, len, virt) in &self.windows[..self.count] {
            if physical >= base && physical < base + len {
                return virt + (physical - base);
            }
        }
        // The engine addresses only the windows it was given; anything else is a bug.
        panic!("qcom-spmi: access outside the mapped windows at {physical:#x}");
    }
}
impl Regs for Mmio {
    fn read32(&mut self, address: u64) -> u32 {
        let at = self.address(address);
        io::device_fence();
        let value = io::read32(at);
        io::device_fence();
        value
    }
    fn write32(&mut self, address: u64, value: u32) {
        // Writes go to the observer block (read commands) or to a mapped write-channel page; never to the core,
        // ownership table or accumulated-status windows.
        assert!(
            (SDM845.obsrvr..SDM845.obsrvr + 0x10000).contains(&address)
                || (SDM845.chnls..SDM845.chnls + 0x200_0000).contains(&address),
            "qcom-spmi: write outside the observer and channel blocks"
        );
        io::write32(self.address(address), value);
        io::device_fence();
    }
    fn map_channel(&mut self, page: u64) -> bool {
        // Read-only use: only the accumulation-enable register of a channel that the hardware reports as pending.
        if !(SDM845.chnls..SDM845.chnls + 0x200_0000).contains(&page) {
            return false;
        }
        if self.windows[..self.count].iter().any(|&(base, len, _)| page >= base && page < base + len) {
            return true;
        }
        if self.count >= self.windows.len() {
            return false;
        }
        self.map(page, 0x1000);
        true
    }
    fn pause(&mut self) {
        let end = crate::time::now_ns() + 1000;
        while crate::time::now_ns() < end {
            core::hint::spin_loop();
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Absent,
    Ready,
    Faulted,
}
struct Service {
    state: State,
    arbiter: Option<Box<Arbiter<Mmio>>>,
}
static SERVICE: Mutex<Service> = Mutex::new(Service { state: State::Absent, arbiter: None });
/// Kind and status of the last failed transaction, for `pmic::LAST_FAILURE`.
static LAST_FAILURE: AtomicU64 = AtomicU64::new(0);

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| p.value.len() == values.len() * 4
        && p.value.chunks_exact(4).zip(values).all(|(a, b)| a == b.to_be_bytes()))
}

/// Metadata only. Admits the exact stock node in a finite probe boot; maps and reads nothing.
pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<(), Error> {
    if !tree.find_node("/chosen").is_some_and(|c| c.property("dross,native-probe-watchdog").is_some()) {
        return Err(Error::NotSupported);
    }
    let node = tree.find_node("/soc/qcom,spmi@c440000").ok_or(Error::NotSupported)?;
    if !node.property("compatible").is_some_and(|p| p.value == b"qcom,spmi-pmic-arb\0")
        || !node.property("reg-names").is_some_and(|p| p.value == b"core\0chnls\0obsrvr\0intr\0cnfg\0")
        || !cells(&node, "reg", &[0x0c44_0000, 0x1100, 0x0c60_0000, 0x200_0000, 0x0e60_0000, 0x10_0000,
            0x0e70_0000, 0xa_0000, 0x0c40_a000, 0x2_6000])
        || !cells(&node, "qcom,ee", &[0])
        || !cells(&node, "qcom,channel", &[0])
        || !cells(&node, "interrupts", &[0, 481, 0])
    {
        return Err(Error::NotSupported);
    }
    let mut service = SERVICE.lock();
    if service.state != State::Absent {
        return Err(Error::Busy);
    }
    service.state = State::Ready;
    Ok(())
}

fn failure(error: qcom_spmi::Error) -> Error {
    use qcom_spmi::Error as E;
    let (kind, status) = inventory::failure_code(error);
    LAST_FAILURE.store(kind << 32 | status as u64, Ordering::Relaxed);
    match error {
        E::Denied(_) | E::NotOwner | E::Forbidden => Error::AccessDenied,
        E::Failed(_) | E::Dropped(_) => Error::Busy,
        E::Timeout(_) => Error::TimedOut,
        E::NoPeripheral => Error::NotFound,
        E::Invalid => Error::InvalidArgs,
        E::UnsupportedVersion(_) => Error::NotSupported,
    }
}

fn ensure(service: &mut Service) -> Result<(), Error> {
    match service.state {
        State::Absent => return Err(Error::NotSupported),
        State::Faulted => return Err(Error::Busy),
        State::Ready => {}
    }
    if service.arbiter.is_some() {
        return Ok(());
    }
    let mut mmio = Mmio { windows: [(0, 0, 0); 64], count: 0 };
    for (base, len) in WINDOWS {
        mmio.map(base, len);
    }
    match Arbiter::probe(mmio, SDM845, 0) {
        Ok(arbiter) => {
            let used = (0..qcom_spmi::MAX_PERIPHS as u16).filter(|&a| arbiter.entry(a).is_some()).count();
            crate::println!("qcom-spmi: arbiter version {:#010x}, {used} channels mapped", arbiter.version());
            service.arbiter = Some(Box::new(arbiter));
            Ok(())
        }
        Err((_, error)) => {
            service.state = State::Faulted;
            Err(failure(error))
        }
    }
}

/// `PMIC (authority READ, op, a, b)`: see `dross_abi::pmic`.
pub(crate) fn call(authority: &Resource, op: u64, a: u64, b: u64) -> Result<u64, Error> {
    if authority.kind != Kind::PmicRead {
        return Err(Error::WrongType);
    }
    if op == pmic::LAST_FAILURE_OP {
        return Ok(LAST_FAILURE.load(Ordering::Relaxed));
    }
    if op == pmic::KEY_WAIT_STEP {
        if a != 0 || b != 0 {
            return Err(Error::InvalidArgs);
        }
        if SERVICE.lock().state == State::Absent {
            return Err(Error::NotSupported);
        }
        let mut guard = super::qcom_watchdog_runtime::borrow_key_wait()?;
        guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
        guard.complete_after_healthy_operation()?;
        return Ok(0);
    }
    let mut service = SERVICE.lock();
    ensure(&mut service)?;
    let arbiter = service.arbiter.as_mut().ok_or(Error::NotSupported)?;
    match op {
        pmic::VERSION => Ok(arbiter.version() as u64),
        pmic::PERIPHERAL => {
            // a = PPID, b = which of the channels mapped to it; the page must be inside this grant.
            if a > 0xfff || b > 0xff {
                return Err(Error::InvalidArgs);
            }
            let flat = inventory::page_of_ppid(a as u16);
            authority.check(Kind::PmicRead, flat, 0x100)?;
            if !inventory::read_allowed(flat, 0x100) {
                return Err(Error::AccessDenied);
            }
            let ppid = a as u16;
            let apid = arbiter.nth_apid(ppid, b as usize).ok_or(Error::NotFound)?;
            let e = arbiter.entry(apid).ok_or(Error::NotFound)?;
            let chosen = arbiter.apid_for(ppid) == Some(apid);
            Ok(inventory::pack_peripheral(apid, e, chosen, arbiter.count(ppid)))
        }
        pmic::READ => {
            // a = flat address (slave << 16 | address), b = bytes.
            if !(1..=8).contains(&b) || a >= 1 << 20 {
                return Err(Error::InvalidArgs);
            }
            authority.check(Kind::PmicRead, a, b)?;
            if !inventory::read_allowed(a, b) {
                return Err(Error::AccessDenied);
            }
            let mut bytes = [0u8; 8];
            match arbiter.read((a >> 16) as u8, a as u16, &mut bytes[..b as usize]) {
                Ok(()) => Ok(u64::from_le_bytes(bytes)),
                Err(error) => {
                    let mapped = failure(error);
                    if matches!(error, qcom_spmi::Error::Timeout(_)) {
                        service.state = State::Faulted;
                    }
                    Err(mapped)
                }
            }
        }
        _ => Err(Error::InvalidArgs),
    }
}

/// Reserve every block of the arbiter against generic physical capabilities.
pub(crate) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if SERVICE.lock().state == State::Absent || bytes == 0 {
        return false;
    }
    let end = base.checked_add(bytes).unwrap_or(u64::MAX);
    BLOCKS.iter().any(|&(at, n)| base < at + n && end > at)
}

// ------------------------------------------------------------------------------------------------ PMIC_CONTROL

const SOURCES: usize = 7;
const PINS: [u8; 4] = [24, 52, 124, 126];
/// Spacing required between two vibration pulses.
const VIBRA_GAP_NS: u64 = 500_000_000;

/// The process that armed a key source. The source follows the grant: once this process stops, the next one with
/// the grant takes it over (a restarted phone-buttonsd).
struct Armer(Weak<Process>);
impl Holder for Armer {
    fn same(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
    fn gone(&self) -> bool {
        self.0.upgrade().is_none_or(|process| process.is_dying())
    }
}

struct Control {
    mapped: bool,
    armed: Sources<Armer, SOURCES>,
    counts: [u32; SOURCES],
    stray: [u32; 2],
    pins: [u64; 4],
    last_pulse_end: u64,
}
static CONTROL: Mutex<Control> =
    Mutex::new(Control { mapped: false, armed: Sources::new(), counts: [0; SOURCES], stray: [0; 2], pins: [0; 4], last_pulse_end: 0 });

pub(crate) fn control_admitted() -> bool {
    SERVICE.lock().state != State::Absent
}

fn ctl_failure(e: controls::CtlError) -> Error {
    use controls::CtlError as C;
    match e {
        C::Spmi(e) => failure(e),
        C::NotAllowed => Error::AccessDenied,
        C::Readback(slave, address, want, got) => {
            LAST_FAILURE.store(10 << 32 | (slave as u64) << 24 | (address as u64) << 8 | (want ^ got) as u64, Ordering::Relaxed);
            crate::println!("qcom-pmic: read-back {slave}:{address:04x} wanted {want:02x} got {got:02x}");
            Error::Busy
        }
        C::Refused(why) => {
            LAST_FAILURE.store(11 << 32, Ordering::Relaxed);
            crate::println!("qcom-pmic: refused: {why}");
            Error::Busy
        }
        C::Invalid => Error::InvalidArgs,
    }
}

/// Map what controls need once: the write-channel page of every channel the two profiles use (never more), the
/// accumulated-status page of EE 0, and the four slider and hall pin pages.
fn map_control(service: &mut Service, control: &mut Control) -> Result<(), Error> {
    if control.mapped {
        return Ok(());
    }
    let arbiter = service.arbiter.as_mut().ok_or(Error::NotSupported)?;
    let mut apids = [0u16; 4];
    for (slot, ppid) in apids.iter_mut().zip([0x008u16, 0x0c4, 0x0c5, 0x3c0]) {
        *slot = arbiter.apid_for(ppid).ok_or(Error::NotFound)?;
    }
    let mmio = arbiter.regs();
    mmio.map(SDM845.intr, 0x1000);
    for apid in apids {
        mmio.map(SDM845.chnls + qcom_spmi::CHNL_APID_STRIDE * apid as u64, 0x1000);
    }
    for (slot, pin) in control.pins.iter_mut().zip(PINS) {
        let page = qcom_tlmm::address(pin, qcom_tlmm::CTL).map_err(|_| Error::AccessDenied)?;
        *slot = crate::mem::map_mmio(page, 0x1000);
    }
    control.mapped = true;
    Ok(())
}

fn tlmm_read(control: &Control, i: usize, register: u64) -> u32 {
    io::device_fence();
    let v = io::read32(control.pins[i] + register);
    io::device_fence();
    v
}
fn tlmm_write(control: &Control, i: usize, register: u64, value: u32) {
    io::write32(control.pins[i] + register, value);
    io::device_fence();
}

fn tlmm_arm(control: &mut Control, i: usize) -> Result<(), Error> {
    let ctl = tlmm_read(control, i, qcom_tlmm::CTL);
    let cfg = tlmm_read(control, i, qcom_tlmm::INTR_CFG);
    qcom_tlmm::may_take_over(ctl, cfg).map_err(|_| Error::Busy)?;
    // `msm_gpio_irq_set_type` for both edges with the interrupt still off, then clear the status, then enable.
    let configured = qcom_tlmm::both_edge_config(cfg);
    tlmm_write(control, i, qcom_tlmm::INTR_CFG, configured);
    let status = tlmm_read(control, i, qcom_tlmm::INTR_STATUS);
    tlmm_write(control, i, qcom_tlmm::INTR_STATUS, status & !1);
    let enabled = qcom_tlmm::enabled(configured);
    tlmm_write(control, i, qcom_tlmm::INTR_CFG, enabled);
    if tlmm_read(control, i, qcom_tlmm::INTR_CFG) != enabled {
        tlmm_write(control, i, qcom_tlmm::INTR_CFG, qcom_tlmm::disabled(cfg));
        return Err(Error::Busy);
    }
    Ok(())
}
fn tlmm_disarm(control: &mut Control, i: usize) -> Result<(), Error> {
    let cfg = tlmm_read(control, i, qcom_tlmm::INTR_CFG);
    tlmm_write(control, i, qcom_tlmm::INTR_CFG, qcom_tlmm::disabled(cfg));
    let status = tlmm_read(control, i, qcom_tlmm::INTR_STATUS);
    tlmm_write(control, i, qcom_tlmm::INTR_STATUS, status & !1);
    if tlmm_read(control, i, qcom_tlmm::INTR_CFG) & 1 != 0 {
        return Err(Error::Busy);
    }
    Ok(())
}

fn refused(why: Refusal) -> Error {
    match why {
        Refusal::Invalid => Error::InvalidArgs,
        Refusal::Busy => Error::Busy,
        Refusal::NotOwner => Error::AccessDenied,
    }
}

/// Disable source `i` at the device and clear anything latched.
fn disarm(arbiter: &mut Arbiter<Mmio>, control: &mut Control, i: usize) -> Result<(), Error> {
    if i < 3 { controls::irq_disarm(arbiter, i).map_err(ctl_failure) } else { tlmm_disarm(control, i - 3) }
}

fn service_pmic(arbiter: &mut Arbiter<Mmio>, control: &mut Control) -> u64 {
    let mut counts = controls::IrqCounts { edges: [control.counts[0], control.counts[1], control.counts[2]], stray: 0, last_stray: 0 };
    let armed = [control.armed.is_armed(0), control.armed.is_armed(1), control.armed.is_armed(2)];
    let r = controls::irq_service(arbiter, armed, &mut counts);
    control.counts[..3].copy_from_slice(&counts.edges);
    control.stray[0] += counts.stray;
    if counts.stray != 0 {
        crate::println!("qcom-pmic: stray spmi interrupt, channel {} (65535 = nothing pending)", counts.last_stray);
    }
    r.edges as u64 | if r.stray { 1 << 31 } else { 0 }
}

fn service_tlmm(control: &mut Control) -> u64 {
    let mut serviced = 0u32;
    for i in 0..4 {
        if !control.armed.is_armed(3 + i) {
            continue;
        }
        let status = tlmm_read(control, i, qcom_tlmm::INTR_STATUS);
        if status & 1 != 0 {
            control.counts[3 + i] = control.counts[3 + i].wrapping_add(1);
            serviced += 1;
            tlmm_write(control, i, qcom_tlmm::INTR_STATUS, status & !1);
        }
    }
    let stray = serviced == 0;
    if stray {
        control.stray[1] += 1;
    }
    serviced as u64 | if stray { 1 << 31 } else { 0 }
}

/// Sets the restart reason the bootloader reads (PON `SOFT_RB_SPARE`), for `SYSTEM_RESET`. Logs what the register
/// held and holds now; a value that doesn't read back is an error, and the caller doesn't restart.
pub(crate) fn restart_reason(reason: u8) -> Result<(), Error> {
    let mut service = SERVICE.lock();
    ensure(&mut service)?;
    let mut control = CONTROL.lock();
    map_control(&mut service, &mut control)?;
    let arbiter = service.arbiter.as_mut().ok_or(Error::NotSupported)?;
    let (before, after) = controls::reboot_reason(arbiter, reason).map_err(ctl_failure)?;
    crate::println!("qcom-pmic: restart reason {reason}: PON spare {before:#04x} -> {after:#04x}");
    Ok(())
}

/// `PMIC_CONTROL (authority WRITE, op, a, b)`: see `dross_abi::pmic::control`.
pub(crate) fn control(authority: &Resource, process: &Arc<Process>, op: u64, a: u64, b: u64) -> Result<u64, Error> {
    use dross_abi::pmic::control as c;
    if authority.kind != Kind::PmicControl {
        return Err(Error::WrongType);
    }
    if authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let profile = authority.base;
    let mut service = SERVICE.lock();
    ensure(&mut service)?;
    let mut control = CONTROL.lock();
    map_control(&mut service, &mut control)?;
    let arbiter = service.arbiter.as_mut().ok_or(Error::NotSupported)?;
    let result = match (profile, op) {
        (c::PROFILE_KEYS_IRQ, c::IRQ_ARM) => {
            let i = a as usize;
            if b != 0 {
                return Err(Error::InvalidArgs);
            }
            let caller = Armer(Arc::downgrade(process));
            if control.armed.arm(i, &caller).map_err(refused)? == Arm::Again {
                // Its last owner stopped with it armed: put the pin back first, as `may_take_over` wants it.
                crate::println!("qcom-pmic: key source {i} taken over from a stopped process");
                disarm(arbiter, &mut control, i)?;
                control.armed.disarmed(i);
            }
            if i < 3 {
                controls::irq_arm(arbiter, i).map_err(ctl_failure)?;
            } else {
                tlmm_arm(&mut control, i - 3)?;
            }
            control.armed.armed(i, caller);
            Ok(0)
        }
        (c::PROFILE_KEYS_IRQ, c::IRQ_DISARM) => {
            let i = a as usize;
            if b != 0 {
                return Err(Error::InvalidArgs);
            }
            if control.armed.disarm(i, &Armer(Arc::downgrade(process))).map_err(refused)? {
                disarm(arbiter, &mut control, i)?;
                control.armed.disarmed(i);
            }
            Ok(0)
        }
        (c::PROFILE_KEYS_IRQ, c::IRQ_SERVICE) => match a {
            0 => Ok(service_pmic(arbiter, &mut control)),
            1 => Ok(service_tlmm(&mut control)),
            _ => Err(Error::InvalidArgs),
        },
        (c::PROFILE_KEYS_IRQ, c::IRQ_COUNT) => {
            control.counts.get(a as usize).map(|&n| n as u64).ok_or(Error::InvalidArgs)
        }
        (c::PROFILE_KEYS_IRQ, c::IRQ_STRAY) => control.stray.get(a as usize).map(|&n| n as u64).ok_or(Error::InvalidArgs),
        (c::PROFILE_VIBRA, c::VIBRA_PULSE) => {
            if a > 0xff || b == 0 || b > controls::HAP_MAX_MS as u64 {
                return Err(Error::InvalidArgs);
            }
            let now = crate::time::now_ns();
            if control.last_pulse_end != 0 && now < control.last_pulse_end + VIBRA_GAP_NS {
                return Err(Error::Busy);
            }
            let started = controls::vibra_start(arbiter, a as u8, b as u32).map_err(ctl_failure)?;
            // The kernel owns the whole pulse: wait here, then stop whatever happened, inside this call.
            let end = crate::time::now_ns() + b * 1_000_000;
            while crate::time::now_ns() < end {
                core::hint::spin_loop();
            }
            let report = controls::vibra_stop(arbiter);
            control.last_pulse_end = crate::time::now_ns();
            let r = report.map_err(ctl_failure)?;
            Ok(r.status as u64 | (r.enable as u64) << 8 | (r.play as u64) << 16
                | (started.status as u64) << 24 | (started.enable as u64) << 32 | (started.play as u64) << 40)
        }
        _ => Err(Error::InvalidArgs),
    };
    if let Err(Error::TimedOut) = result {
        service.state = State::Faulted;
    }
    result
}
