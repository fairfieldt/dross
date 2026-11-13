// SPDX-License-Identifier: GPL-2.0-only
//! Kernel owner of the SDM845 SPMI PMIC arbiter, read-only. The engine is driver/qcom-spmi; this file admits the
//! exact stock node, maps the three blocks a read needs (core, ownership table, EE 0 observer), probes lazily on the
//! first call (after the finite probe watchdog is armed) and answers `PMIC` calls against fixed read ranges.
//! The write-channel block (0x0c600000) is never mapped here, so this stage cannot issue a PMIC write.
//! Sources: driver/qcom-spmi/PROVENANCE.md; node /soc/qcom,spmi@c440000 in
//! results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb.
use alloc::boxed::Box;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, io, pmic};
use qcom_spmi::{Arbiter, Regs, SDM845, inventory};
use spin::Mutex;
use crate::resource::{Kind, Resource};

/// Windows mapped for reads: (physical base, length). Each lies inside a block named by the stock node.
const WINDOWS: [(u64, u64); 3] = [(SDM845.core, 0x2000), (SDM845.cnfg, 0x1000), (SDM845.obsrvr, 0x10000)];
/// Every block of the stock node, reserved against generic physical grants: core, chnls, obsrvr, intr, cnfg.
const BLOCKS: [(u64, u64); 5] =
    [(0x0c44_0000, 0x1100), (0x0c60_0000, 0x200_0000), (0x0e60_0000, 0x10_0000), (0x0e70_0000, 0xa_0000), (0x0c40_a000, 0x2_6000)];
struct Mmio {
    virt: [u64; 3],
}
impl Mmio {
    fn address(&self, physical: u64) -> u64 {
        for (i, &(base, len)) in WINDOWS.iter().enumerate() {
            if physical >= base && physical < base + len {
                return self.virt[i] + (physical - base);
            }
        }
        // The engine addresses only the blocks it was given; anything else (the write channels) is a bug.
        panic!("qcom-spmi: access outside the mapped read windows at {physical:#x}");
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
        // A read's only write is its observer command.
        assert!((SDM845.obsrvr..SDM845.obsrvr + 0x10000).contains(&address), "qcom-spmi: write outside the observer block");
        io::write32(self.address(address), value);
        io::device_fence();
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
    let virt = WINDOWS.map(|(base, len)| crate::mem::map_mmio(base, len));
    match Arbiter::probe(Mmio { virt }, SDM845, 0) {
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
