// SPDX-License-Identifier: GPL-2.0-only
//! The WCN's chip power, as the lease the owner was granted: the custody the WCN's NGD path
//! borrows, and the register window it reads.
//!
//! The board's Bluetooth profile is `qcom_power::BT` (profile 8). A lease handle carries any
//! profile, so this refuses one that is not that profile, and it verifies the handle's holder and
//! epoch with the power owner before anything on the WCN is touched. Without a live, verified
//! lease no WCN access happens at all.
use alloc::sync::Arc;

use dross_abi::Error;

use super::ngd_wcn::{ChipPower, Descriptor, Proof, Queries, Witness, WCN};
use crate::board::qcom_power::{self, LeaseArc, LeaseHandle};
use crate::process::Process;

/// The WCN's chip power: the verified BT lease, held for as long as this custody lives.
pub(super) struct Custody {
    lease: LeaseArc,
    /// The process that presented the handle and now holds the lease.
    holder: Arc<Process>,
}

impl Custody {
    /// Adopts the owner-granted handle for this process, and refuses anything that is not the BT
    /// profile, or whose holder, epoch or coordinator the power owner does not verify.
    pub(super) fn adopt(process: &Arc<Process>, handle: &LeaseHandle) -> Result<Self, Error> {
        let lease = handle.present(process)?;
        if lease.profile() != qcom_power::BT {
            return Err(Error::AccessDenied);
        }
        qcom_power::adopt(process, handle)?;
        Ok(Self { lease, holder: process.clone() })
    }

    /// The concrete hardware-ready epoch the lease was granted in.
    pub(super) fn epoch(&self) -> u64 {
        self.lease.epoch()
    }

    /// Whether the lease is still this process's: another holder means this custody is stale and
    /// nothing may be done with it.
    pub(super) fn held_by_us(&self) -> bool {
        self.lease.holder().map(|h| Arc::ptr_eq(&h, &self.holder)).unwrap_or(false)
    }
}

impl ChipPower for Custody {
    fn powered(&self) -> bool {
        self.held_by_us()
    }

    fn epoch(&self) -> u64 {
        self.lease.epoch()
    }
}

/// The kernel's mapping of the WCN's NGD window: the caller's own `map_mmio` result, never a bare
/// physical address. The census takes this window; nothing here reads a physical address.
pub(super) struct KernelWindow {
    mapped: u64,
}

impl KernelWindow {
    /// `mapped` is a kernel virtual address from `crate::mem::map_mmio` for the descriptor's bank,
    /// admitted by `kernel_mmio_owned`; a physical address is not one and is refused here.
    pub(super) fn new(mapped: u64, descriptor: &Descriptor) -> Result<Self, Error> {
        if !crate::board::qcom_power::kernel_mmio_owned(descriptor.bank, 0x1000) {
            return Err(Error::AccessDenied);
        }
        Ok(KernelWindow { mapped })
    }
}

impl super::ngd_wcn::Window for KernelWindow {
    fn read32(&mut self, offset: u64) -> u32 {
        dross_abi::io::read32(self.mapped + offset)
    }

    fn write32(&mut self, offset: u64, value: u32) {
        dross_abi::io::write32(self.mapped + offset, value);
    }

    fn fence(&mut self) {
        dross_abi::io::device_fence();
    }

    fn now_ns(&self) -> u64 {
        crate::time::now_ns()
    }
}

/// The whole WCN census, from the lease to the proof: nothing happens without the lease, and the
/// proof borrows the custody and the vote that produced it.
pub(super) fn census<W: super::ngd_wcn::Window>(
    process: &Arc<Process>,
    handle: &LeaseHandle,
    window: W,
    version: u32,
    end_ns: u64,
) -> Result<Proof, Error> {
    let custody = Custody::adopt(process, handle)?;
    let witness = Witness::of(&custody)?;
    let mut port = super::ngd_wcn::Port::new(window, end_ns);
    super::ngd_wcn::lookup(&witness, &WCN, version, &mut port)
}
