//! Quadra bring-up owns only its scheduler tick; no driver IRQ grants yet.
use crate::{ipc::Notification, resource::Kind};
use alloc::sync::Arc;
use dross_abi::Error;

pub struct Interrupt {
    pub msi_address: u64,
    pub msi_data: u32,
}
pub const WIRED: bool = false;
pub const WIRED_KIND: Kind = Kind::Irq;
impl Interrupt {
    pub fn msi(_: u32, _: Arc<Notification>, _: u64, _: Option<u16>) -> Result<Self, Error> {
        Err(Error::NotSupported)
    }
    pub fn bind(_: u32, _: u32, _: Arc<Notification>, _: u64) -> Result<Self, Error> {
        Err(Error::NotSupported)
    }
    pub fn ack(&self) {}
}
pub fn send_ipi(_: u32, _: u64) { unreachable!("q800 is uniprocessor") }
