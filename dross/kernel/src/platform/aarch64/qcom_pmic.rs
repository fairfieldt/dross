// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 SPMI admission and the privileged reset bridge. The typed phone boot request
//! chooses custody once. Ownerless diagnostic images retain the PON-only reset sequence.
use alloc::{sync::Arc, vec, vec::Vec};
use dross_abi::{Error, io, pmic, rights};
use qcom_spmi::{
    Arbiter, Regs, SDM845, controls,
    grants::{self, BLOCKS, BootOwnership, SPMI_INTID},
};
use spin::{Mutex, Once};

use crate::{
    ipc::{ChannelEnd, Message, ReadError},
    object::{Entry, Object},
};

enum Reset {
    Owner(Arc<ChannelEnd>),
    Legacy(Mutex<Legacy>),
    Blocked,
}
static RESET: Once<Reset> = Once::new();

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, values: &[u32]) -> bool {
    n.property(name).is_some_and(|p| {
        p.value.len() == values.len() * 4
            && p.value
                .chunks_exact(4)
                .zip(values)
                .all(|(a, b)| a == b.to_be_bytes())
    })
}

pub(super) fn register(tree: &fdt::Fdt<'_>) -> Result<Option<Entry>, Error> {
    let chosen = tree.find_node("/chosen").ok_or(Error::NotSupported)?;
    let probe = chosen.property("dross,native-probe-watchdog").is_some();
    let normal = chosen.property("dross,deadline-guard").is_some();
    let requests = chosen
        .properties()
        .filter(|p| p.name == grants::OWNER_PROPERTY)
        .map(|p| p.value);
    let ownership = grants::boot_ownership(requests);
    if !probe && !normal && ownership == BootOwnership::LegacyReset {
        return Err(Error::NotSupported);
    }
    let node = tree
        .find_node("/soc/qcom,spmi@c440000")
        .ok_or(Error::NotSupported)?;
    let mut reg = [0; BLOCKS.len() * 2];
    for (pair, (base, len)) in reg.chunks_exact_mut(2).zip(BLOCKS) {
        pair.copy_from_slice(&[base as u32, len as u32]);
    }
    if !node
        .property("compatible")
        .is_some_and(|p| p.value == b"qcom,spmi-pmic-arb\0")
        || !node
            .property("reg-names")
            .is_some_and(|p| p.value == b"core\0chnls\0obsrvr\0intr\0cnfg\0")
        || node
            .property("status")
            .is_some_and(|p| !matches!(p.as_str(), Some("ok" | "okay")))
        || !cells(&node, "reg", &reg)
        || !cells(&node, "qcom,ee", &[0])
        || !cells(&node, "qcom,channel", &[0])
        || !cells(&node, "interrupts", &[0, SPMI_INTID as u32 - 32, 0])
    {
        return Err(Error::NotSupported);
    }
    assert!(RESET.get().is_none(), "duplicate SPMI registration");
    let ownership = if probe != normal {
        ownership
    } else {
        BootOwnership::Blocked
    };
    match ownership {
        BootOwnership::Spmid => {
            let (kernel, driver) = ChannelEnd::pair();
            kernel.hold();
            RESET.call_once(|| Reset::Owner(kernel));
            Ok(Some(Entry::with_rights(
                Object::Channel(driver),
                rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER,
            )))
        }
        BootOwnership::LegacyReset => {
            RESET.call_once(|| Reset::Legacy(Mutex::new(Legacy::Cold)));
            Ok(None)
        }
        BootOwnership::Blocked => {
            RESET.call_once(|| Reset::Blocked);
            crate::println!("qcom-spmi: invalid boot ownership request; arbiter retained");
            Ok(None)
        }
    }
}

pub(crate) fn kernel_mmio_owned(base: u64, bytes: u64) -> bool {
    if RESET.get().is_none() || bytes == 0 {
        return false;
    }
    let end = base.saturating_add(bytes);
    BLOCKS
        .iter()
        .any(|&(at, n)| base < (at + n).next_multiple_of(4096) && end > at)
}

pub(crate) fn probe_step() -> Result<u64, Error> {
    let mut guard = super::qcom_watchdog_runtime::borrow_key_wait()?;
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())?;
    guard.complete_after_healthy_operation()?;
    Ok(0)
}

pub(crate) fn restart_reason() -> Result<(), Error> {
    match RESET.get().ok_or(Error::NotSupported)? {
        Reset::Owner(endpoint) => {
            let (rx, tx) = ChannelEnd::try_pair()?;
            let deadline = crate::time::now_ns().saturating_add(pmic::RESET_NS);
            let command = pmic::Request {
                deadline,
                op: pmic::BOOTLOADER,
                a: 0,
                b: 0,
            };
            endpoint
                .write(Message::new(
                    command.encode().to_vec(),
                    vec![Entry::with_rights(
                        Object::Channel(tx),
                        rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER,
                    )],
                ))
                .map_err(|(err, _)| err)?;
            let message = rx
                .read(pmic::REPLY_BYTES, 0, crate::time::ticks_at_ns(deadline))
                .map_err(|err| match err {
                    ReadError::PeerClosed => Error::PeerClosed,
                    ReadError::Wait(_) => Error::TimedOut,
                    ReadError::TooSmall(..) => Error::InvalidArgs,
                })?;
            pmic::decode_reply(&message.bytes)?;
            Ok(())
        }
        Reset::Legacy(state) => legacy_reason(&mut state.lock()),
        Reset::Blocked => Err(Error::AccessDenied),
    }
}

/// Present only in ownerless diagnostic boots. This adapter can touch the one PON write channel.
struct ResetMmio {
    windows: Vec<(u64, u64, u64)>,
}
impl ResetMmio {
    fn map(&mut self, base: u64, len: u64) {
        self.windows
            .push((base, len, crate::mem::map_mmio(base, len)));
    }
    fn address(&self, address: u64) -> u64 {
        self.windows
            .iter()
            .find_map(|&(base, len, mapped)| {
                (base..base + len)
                    .contains(&address)
                    .then(|| mapped + (address - base))
            })
            .expect("PON reset register outside its MMIO windows")
    }
}
impl Regs for ResetMmio {
    fn read32(&mut self, address: u64) -> u32 {
        io::device_fence();
        let value = io::read32(self.address(address));
        io::device_fence();
        value
    }
    fn write32(&mut self, address: u64, value: u32) {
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

enum Legacy {
    Cold,
    Ready(Arbiter<ResetMmio>),
    Retained,
}

fn legacy_reason(state: &mut Legacy) -> Result<(), Error> {
    if matches!(state, Legacy::Cold) {
        // Keep the ownerless path single-attempt if map or channel discovery fails.
        *state = Legacy::Retained;
        let mut regs = ResetMmio {
            windows: Vec::new(),
        };
        regs.map(SDM845.core, 0x2000);
        regs.map(SDM845.cnfg, 0x1000);
        regs.map(SDM845.obsrvr, 0x10000);
        let mut bus = Arbiter::probe(regs, SDM845, 0).map_err(|_| Error::NotSupported)?;
        let apid = bus.apid_for(0x008).ok_or(Error::NotFound)?;
        bus.regs().map(
            SDM845.chnls + apid as u64 * qcom_spmi::CHNL_APID_STRIDE,
            4096,
        );
        *state = Legacy::Ready(bus);
    }
    let Legacy::Ready(bus) = state else {
        return Err(Error::Busy);
    };
    match controls::reboot_reason(bus, controls::REASON_BOOTLOADER) {
        Ok((before, after)) => {
            crate::println!("qcom-pmic: bootloader PON spare {before:#04x} -> {after:#04x}");
            Ok(())
        }
        Err(error) => {
            crate::println!("qcom-pmic: bootloader reason failed: {error:?}");
            if matches!(
                error,
                controls::CtlError::Spmi(qcom_spmi::Error::Timeout(_))
            ) {
                *state = Legacy::Retained;
                return Err(Error::TimedOut);
            }
            Err(Error::Busy)
        }
    }
}
