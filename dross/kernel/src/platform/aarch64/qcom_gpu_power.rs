// SPDX-License-Identifier: GPL-2.0-only
//! Fixed GPU profile adapter for the kernel's sole APSS RSC owner. No syscall
//! accepts an MMIO address, raw clock rate, voltage or GX power value here.
use core::cell::Cell;
use dross_abi::{Error, io};
use qcom_platform::{
    Block, Registers,
    adreno::{self, Plan, State},
    cmd_db::Database,
    rpmh::Rsc,
};
#[derive(Clone, Copy, Debug)]
enum TraceBlock {
    Gcc,
    Rsc,
    Gpucc,
    Gmu,
}
#[derive(Clone, Copy)]
struct Observation {
    block: TraceBlock,
    offset: u32,
    value: u32,
}
struct Adapter<'a, R> {
    shared: &'a mut R,
    last_read: Cell<Option<Observation>>,
    last_write: Cell<Option<Observation>>,
}
impl<R> Adapter<'_, R> {
    fn observed(&self, block: TraceBlock, offset: u32, value: u32) -> u32 {
        self.last_read.set(Some(Observation {
            block,
            offset,
            value,
        }));
        value
    }
    fn wrote(&self, block: TraceBlock, offset: u32, value: u32) {
        self.last_write.set(Some(Observation {
            block,
            offset,
            value,
        }));
    }
    fn diagnose(&self, failure: adreno::Error) {
        crate::println!("qcom-gpu-power: hold failed {failure:?}");
        // Copy only observations from accesses already completed by the real
        // sequence. Never probe another domain or retry MMIO after a timeout.
        if let Some(v) = self.last_read.get() {
            crate::println!(
                "qcom-gpu-power: last read {:?}+{:05x}={:08x}",
                v.block,
                v.offset,
                v.value
            );
        }
        if let Some(v) = self.last_write.get() {
            crate::println!(
                "qcom-gpu-power: last write {:?}+{:05x}={:08x}",
                v.block,
                v.offset,
                v.value
            );
        }
    }
}
fn mapped_read(physical: u64) -> u32 {
    io::read32(crate::mem::map_mmio(physical & !4095, 4096) + (physical & 4095))
}
fn mapped_write(physical: u64, value: u32) {
    io::write32(
        crate::mem::map_mmio(physical & !4095, 4096) + (physical & 4095),
        value,
    );
}
fn live_branch(address: u64) -> bool {
    mapped_read(address) & 0x80000001 == 1
}
fn common_error(error: qcom_platform::Error) -> Error {
    match error {
        qcom_platform::Error::Busy => Error::Busy,
        qcom_platform::Error::Timeout(..) | qcom_platform::Error::ControllerTimeout(..) => {
            Error::TimedOut
        }
        _ => Error::NotSupported,
    }
}
fn error(error: adreno::Error) -> Error {
    match error {
        adreno::Error::Platform(e) => common_error(e),
        adreno::Error::Busy | adreno::Error::Poisoned => Error::Busy,
        adreno::Error::Timeout(_) => Error::TimedOut,
        _ => Error::NotSupported,
    }
}
impl<R: Registers> Registers for Adapter<'_, R> {
    fn read(&self, b: Block, o: u32) -> qcom_platform::Result<u32> {
        let value = self.shared.read(b, o)?;
        Ok(self.observed(
            match b {
                Block::Gcc => TraceBlock::Gcc,
                Block::Rsc => TraceBlock::Rsc,
            },
            o,
            value,
        ))
    }
    fn write(&mut self, b: Block, o: u32, v: u32) -> qcom_platform::Result<()> {
        self.shared.write(b, o, v)?;
        self.wrote(
            match b {
                Block::Gcc => TraceBlock::Gcc,
                Block::Rsc => TraceBlock::Rsc,
            },
            o,
            v,
        );
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.shared.now_us()
    }
    fn pause(&mut self) {
        self.shared.pause();
    }
}
impl<R: Registers> adreno::Registers for Adapter<'_, R> {
    fn gpucc_read(&self, offset: u32) -> Result<u32, adreno::Error> {
        if ![0x106c, 0x1540, 0x1098, 0x109c, 0x1120, 0x1124].contains(&offset) {
            return Err(qcom_platform::Error::Mapping.into());
        }
        Ok(self.observed(
            TraceBlock::Gpucc,
            offset,
            mapped_read(0x5090000 + offset as u64),
        ))
    }
    fn gpucc_write(&mut self, offset: u32, value: u32) -> Result<(), adreno::Error> {
        if ![0x106c, 0x1098, 0x109c, 0x1120, 0x1124].contains(&offset) {
            return Err(qcom_platform::Error::Mapping.into());
        }
        mapped_write(0x5090000 + offset as u64, value);
        self.wrote(TraceBlock::Gpucc, offset, value);
        Ok(())
    }
    fn gmu_reset(&self) -> Result<u32, adreno::Error> {
        Ok(self.observed(
            TraceBlock::Gmu,
            qcom_platform::adreno::addresses::CM3_SYSRESET_OFFSET,
            mapped_read(qcom_platform::adreno::addresses::CM3_SYSRESET),
        ))
    }
    fn halt_fresh_gmu(&mut self) -> Result<(), adreno::Error> {
        mapped_write(qcom_platform::adreno::addresses::CM3_SYSRESET, 1);
        self.wrote(
            TraceBlock::Gmu,
            qcom_platform::adreno::addresses::CM3_SYSRESET_OFFSET,
            1,
        );
        Ok(())
    }
}
/// Acknowledged receipt from the actual fixed GPU profile, retained by the
/// singleton's process/epoch-bound lease. No public constructor/boolean proxy.
pub(super) struct GpuHeld {
    plan: Plan,
}
/// Caller is the FDT-admitted singleton under its exclusive RSC/ledger lock.
/// Failed/uncertain sends poison that owner; this function never rolls votes
/// back or constructs a second RSC owner to retry.
pub(super) fn acquire<R: Registers>(
    io: &mut R,
    rsc: &mut Rsc,
    db: &Database<'_>,
) -> Result<GpuHeld, Error> {
    let mut plan = Plan::prepare(db).map_err(|failure| {
        crate::println!("qcom-gpu-power: prepare failed {failure:?}");
        error(failure)
    })?;
    let mut adapter = Adapter {
        shared: io,
        last_read: Cell::new(None),
        last_write: Cell::new(None),
    };
    if let Err(failure) = plan.hold(&mut adapter, rsc) {
        adapter.diagnose(failure);
        return Err(error(failure));
    }
    Ok(GpuHeld { plan })
}
impl GpuHeld {
    pub(super) fn verify_held(&self) -> Result<(), Error> {
        if self.plan.state() != State::Held {
            return Err(Error::AccessDenied);
        }
        for address in [0x171004, 0x17100c] {
            if !live_branch(address) {
                return Err(Error::Busy);
            }
        }
        if mapped_read(0x5091540) & (1 << 31) == 0 {
            return Err(Error::Busy);
        }
        for address in [0x5091098, 0x509109c] {
            if !live_branch(address) {
                return Err(Error::Busy);
            }
        }
        Ok(())
    }
    /// Sole121 operation: source a6xx_sptprac_disable ensures retention before
    /// its later GMU slumber sequence. It never sets SW_COLLAPSE or powers GX
    /// off/on, and accepts no caller-supplied register mask/value.
    pub(super) fn ensure_gx_retention(&self) -> Result<(), Error> {
        self.verify_held()?;
        let address = 0x509100c;
        let old = mapped_read(address);
        mapped_write(address, old | (1 << 11));
        if mapped_read(address) & (1 << 11) == 0 {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}

struct PasPowerProof {
    lease: alloc::sync::Arc<super::qcom_power::Lease>,
    owner: alloc::sync::Arc<crate::process::Process>,
}
// SAFETY: this retains the actual singleton acknowledgement and owner identity,
// not a cold resource or observed register-state token. Every continuation
// verifies the same live coordinator epoch/receipt through the retained lease.
unsafe impl super::qcom_pas::AcknowledgedGpuPower for PasPowerProof {
    fn verify_epoch(&self) -> Result<(), Error> {
        self.lease.verify_gpu_owner(&self.owner)
    }
}
/// The platform's eventual WDT-qualified provider first resolves this real
/// power proof, then acquires its accepted recovery guard. No provider is
/// installed by this helper; no userspace scalar can create the receipt.
pub(super) fn pas_power_proof()
-> Result<alloc::boxed::Box<dyn super::qcom_pas::AcknowledgedGpuPower>, Error> {
    let owner = crate::sched::current_process();
    let lease = super::qcom_power::gpu_lease_for(&owner)?;
    lease.verify_gpu_owner(&owner)?;
    Ok(alloc::boxed::Box::new(PasPowerProof { lease, owner }))
}
