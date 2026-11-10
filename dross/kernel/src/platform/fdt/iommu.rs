//! No DMA-remapping backend on device-tree boards. Never turn a domain into identity DMA.
use crate::memory::Memory;
use alloc::sync::Arc;
use dross_abi::Error;
pub fn present() -> bool {
    false
}
pub fn bdf_kernel_owned(_: u16) -> bool {
    false
}
pub fn kernel_mmio_owned(_: u64, _: u64) -> bool {
    false
}
pub enum Domain {}
impl Domain {
    pub fn new() -> Result<Self, Error> {
        Err(Error::NotFound)
    }
    pub fn attach(&self, _: u16) -> Result<(), Error> {
        match *self {}
    }
    pub fn map(&self, _: Arc<Memory>, _: u64, _: u64, _: u64, _: u64) -> Result<(), Error> {
        match *self {}
    }
    pub fn unmap(&self, _: u64, _: u64) -> Result<(), Error> {
        match *self {}
    }
}
