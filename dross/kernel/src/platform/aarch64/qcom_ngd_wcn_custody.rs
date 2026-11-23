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

/// The NGD's register window and its two queries, over the WCN's own bank: the transmit and receive
/// registers of `slim-msm-ngd.c`, with a bound on every wait.
pub(super) struct Port {
    bank: u64,
    until: u64,
}

impl Port {
    pub(super) fn new(descriptor: &Descriptor, end: u64) -> Self {
        Port { bank: descriptor.bank, until: end.min(crate::time::now_ns().saturating_add(1_000_000_000)) }
    }

    fn check(&self) -> Result<(), Error> {
        if crate::time::now_ns() >= self.until {
            return Err(Error::TimedOut);
        }
        Ok(())
    }

    fn wait(&self, bit: u32) -> Result<(), Error> {
        for _ in 0..50_000 {
            self.check()?;
            let status = dross_abi::io::read32(self.bank + 0x14);
            if status & 0x2e00_0000 != 0 {
                return Err(Error::AccessDenied);
            }
            if status & bit != 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::TimedOut)
    }
}

impl Queries for Port {
    fn read(&mut self, offset: u64) -> Result<u32, Error> {
        self.check()?;
        Ok(dross_abi::io::read32(self.bank + offset))
    }

    /// The logical address of the device at `ea`, by the address query (`slim-msm-ngd.c`'s
    /// `ngd_get_laddr`): one request, one reply, matched on class, code and tid.
    fn address_of(&mut self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error> {
        self.check()?;
        if dross_abi::io::read32(self.bank + 0x14) & (0x8000_0000 | 0x4000_0000 | 0x2e00_0000) != 0 {
            return Err(Error::Busy);
        }
        let mut query = [0x4a, 0x0d, 0xff, 0, 0, 0, 0, 0, 0, 0];
        query[3] = tid;
        query[4..].copy_from_slice(&ea);
        for (i, word) in query.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..word.len()].copy_from_slice(word);
            dross_abi::io::write32(self.bank + 0x30 + i as u64 * 4, u32::from_le_bytes(w));
        }
        self.wait(0x8000_0000)?;
        dross_abi::io::write32(self.bank + 0x18, 0x8000_0000);
        self.wait(0x4000_0000)?;
        let mut frame = [0u8; 12];
        for (i, word) in frame.chunks_exact_mut(4).enumerate() {
            word.copy_from_slice(&dross_abi::io::read32(self.bank + 0x70 + i as u64 * 4).to_le_bytes());
        }
        dross_abi::io::write32(self.bank + 0x18, 0x4000_0000);
        if frame[0] >> 5 != 6 || frame[1] != 0x0e || frame[3] != tid {
            return Err(Error::InvalidArgs);
        }
        if frame[4..10] == [0; 6] {
            return Ok(None);
        }
        if frame[4..10] != ea || frame[10] == 0xff {
            return Err(Error::InvalidArgs);
        }
        Ok(Some(frame[10]))
    }

    fn now_ns(&self) -> u64 {
        crate::time::now_ns()
    }
}

/// The whole WCN census, from the lease to the proof: nothing happens without the lease, and the
/// proof borrows the custody and the vote that produced it.
pub(super) fn census(
    process: &Arc<Process>,
    handle: &LeaseHandle,
    version: u32,
    end: u64,
) -> Result<Proof, Error> {
    let custody = Custody::adopt(process, handle)?;
    let witness = Witness::of(&custody)?;
    let mut port = Port::new(&WCN, end);
    super::ngd_wcn::lookup(&witness, &WCN, version, &mut port)
}
