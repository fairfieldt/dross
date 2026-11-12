//! Board interrupt controllers, with the same capability/ACK contract for GIC and Apple AIC.
#[path = "aic.rs"]
mod aic;
#[path = "gic.rs"]
mod gic;

use crate::ipc::Notification;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;

static APPLE: AtomicBool = AtomicBool::new(false);
pub const WIRED: bool = true;

pub fn init(fdt: &fdt::Fdt<'_>) {
    if let Some(node) = fdt.find_compatible(&["apple,aic2"]) {
        aic::init(node);
        APPLE.store(true, Ordering::Release);
    } else {
        gic::init(fdt);
    }
}

pub fn init_cpu() {
    if APPLE.load(Ordering::Acquire) {
        aic::init_cpu()
    } else {
        gic::init_cpu()
    }
}

pub fn configure(source: u32, edge: bool) {
    if APPLE.load(Ordering::Acquire) {
        aic::configure(source, edge)
    } else {
        gic::configure(source, edge)
    }
}
pub fn enable_dart_irq(source: u32) {
    assert!(APPLE.load(Ordering::Acquire));
    aic::enable_kernel_irq(source);
}

/// Only a registered kernel IOMMU context may claim its fixed fault source.
pub fn enable_iommu_irq(source: u32) -> Result<(), Error> {
    if !crate::iommu::owns_irq(source) {
        return Err(Error::AccessDenied);
    }
    if APPLE.load(Ordering::Acquire) {
        aic::enable_kernel_irq(source);
        Ok(())
    } else {
        gic::enable_kernel_irq(source)
    }
}

pub fn dispatch() {
    if APPLE.load(Ordering::Acquire) {
        aic::dispatch()
    } else {
        gic::dispatch()
    }
}

pub fn dispatch_fiq() {
    assert!(
        APPLE.load(Ordering::Acquire),
        "unexpected FIQ on a GIC board"
    );
    aic::dispatch_fiq();
}

pub fn send_ipi(affinity: u32, sgi: u64) {
    if APPLE.load(Ordering::Acquire) {
        aic::send_ipi(affinity, sgi)
    } else {
        gic::send_ipi(affinity, sgi)
    }
}

enum Binding {
    Gic(gic::Interrupt),
    Aic(aic::Interrupt),
}

pub struct Interrupt {
    pub msi_address: u64,
    pub msi_data: u32,
    binding: Binding,
}

impl Interrupt {
    pub fn msi(_: u32, _: Arc<Notification>, _: u64, _: Option<u16>) -> Result<Self, Error> {
        Err(Error::NotFound)
    }

    pub fn bind(
        source: u32,
        cpu: u32,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<Self, Error> {
        let binding = if APPLE.load(Ordering::Acquire) {
            Binding::Aic(aic::Interrupt::bind(source, cpu, notification, bits)?)
        } else {
            Binding::Gic(gic::Interrupt::bind(source, cpu, notification, bits)?)
        };
        Ok(Self {
            msi_address: 0,
            msi_data: 0,
            binding,
        })
    }

    /// Observe only this actual bound source. No user ABI or caller-selected
    /// source/address; used by fixed kernel owners while CPU IRQs are masked.
    pub(crate) fn pending(&self) -> Result<bool, Error> {
        match &self.binding {
            Binding::Gic(irq) => irq.pending(),
            Binding::Aic(_) => Err(Error::NotSupported),
        }
    }
    pub fn ack(&self) {
        match &self.binding {
            Binding::Gic(irq) => irq.ack(),
            Binding::Aic(irq) => irq.ack(),
        }
    }
}

/// Kernel-only polling custody. No user capability or ACK/unmask operation.
pub(crate) struct MaskedInterrupt(gic::MaskedInterrupt);
impl MaskedInterrupt {
    pub(crate) fn claim(
        source: u32,
        verify: impl Fn() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        if APPLE.load(Ordering::Acquire) {
            return Err(Error::NotSupported);
        }
        gic::MaskedInterrupt::claim(source, verify).map(Self)
    }
    pub(crate) fn claim_quiet(source:u32,verify:impl Fn()->Result<(),Error>)->Result<Self,Error>{
        if APPLE.load(Ordering::Acquire){return Err(Error::NotSupported)}
        gic::MaskedInterrupt::claim_quiet(source,verify).map(Self)
    }
    pub(crate) fn configure_owned_edge(&self)->Result<(),Error>{self.0.configure_owned_edge()}
    pub(crate) fn pending(&self)->Result<bool,Error>{self.0.pending()}
    pub(crate) fn verify_disabled(&self) -> Result<(), Error> {
        self.0.verify_disabled()
    }
}
