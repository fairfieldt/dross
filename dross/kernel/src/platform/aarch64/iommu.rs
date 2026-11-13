//! AArch64 platform DMA dispatch. DART IDs remain unchanged; SMMU IDs use bit63.
#[path = "dart.rs"]
mod dart;
#[path = "smmu.rs"]
mod smmu;
use crate::memory::Memory;
use alloc::sync::Arc;
pub use dart::{register, register_asc};
use dross_abi::Error;
pub use smmu::{
    Domain as SmmuDomain, PlatformPowerProfile, UfsScope, apps_inventory_report, apps_stream_matches, register_adreno,
    register_adsp_audio, register_ufs, register_usb, register_wlan,
};
const SMMU: u64 = 1 << 63;
pub fn platform_power_profile(group: u64) -> Result<Option<PlatformPowerProfile>, Error> {
    if group & SMMU == 0 {
        return Ok(None);
    }
    smmu::platform_power_profile(group & !SMMU).map(Some)
}
pub fn present() -> bool {
    dart::present() || smmu::present()
}
pub fn bdf_kernel_owned(bdf: u16) -> bool {
    dart::bdf_kernel_owned(bdf)
}
pub fn kernel_mmio_owned(base: u64, len: u64) -> bool {
    dart::kernel_mmio_owned(base, len) || smmu::kernel_mmio_owned(base, len)
}
pub fn owns_irq(irq: u32) -> bool {
    dart::owns_irq(irq) || smmu::owns_irq(irq)
}
pub fn handle_fault(irq: u32) -> bool {
    dart::handle_fault(irq) || smmu::handle_fault(irq)
}
pub enum Domain {
    Dart(dart::Domain),
    Smmu(smmu::Domain),
}
impl Domain {
    pub(crate) fn rmtfs_source_scope(&self)->Result<(),Error>{match self{Self::Smmu(d)=>d.rmtfs_source_scope(),Self::Dart(_)=>Err(Error::WrongType)}}
    pub(crate) fn verify_rmtfs_source(&self)->Result<(),Error>{match self{Self::Smmu(d)=>d.verify_rmtfs_source(),Self::Dart(_)=>Err(Error::WrongType)}}
    pub fn new() -> Result<Self, Error> {
        dart::Domain::new().map(Self::Dart)
    }
    pub fn new_platform(id: u64) -> Result<Self, Error> {
        if id & SMMU != 0 {
            smmu::Domain::new_platform(id & !SMMU).map(Self::Smmu)
        } else {
            dart::Domain::new_platform(id).map(Self::Dart)
        }
    }
    pub fn attach(&self, bdf: u16) -> Result<(), Error> {
        match self {
            Self::Dart(d) => d.attach(bdf),
            Self::Smmu(d) => d.attach(bdf),
        }
    }
    pub fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        len: u64,
        iova: u64,
        flags: u64,
    ) -> Result<(), Error> {
        match self {
            Self::Dart(d) => d.map(memory, offset, len, iova, flags),
            Self::Smmu(d) => d.map(memory, offset, len, iova, flags),
        }
    }
    pub fn unmap(&self, iova: u64, len: u64) -> Result<(), Error> {
        match self {
            Self::Dart(d) => d.unmap(iova, len),
            Self::Smmu(d) => d.unmap(iova, len),
        }
    }
}
