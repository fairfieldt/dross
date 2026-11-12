//! Board interrupt controllers, with the same capability/ACK contract for GIC and Apple AIC.
#[path = "gic.rs"]
mod gic;
#[path = "aic.rs"]
mod aic;
#[path="fiq.rs"]mod fiq;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use crate::ipc::Notification;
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
    if APPLE.load(Ordering::Acquire) { aic::init_cpu() } else { gic::init_cpu() }
}

pub fn configure(source: u32, edge: bool) {
    if APPLE.load(Ordering::Acquire) { aic::configure(source, edge) } else { gic::configure(source, edge) }
}
pub fn mask_reserved_dart_irq(source:u32){
    assert!(APPLE.load(Ordering::Acquire));
    aic::mask_kernel_irq(source);
}
pub fn enable_dart_irq(source: u32) {
    assert!(APPLE.load(Ordering::Acquire));
    aic::enable_kernel_irq(source);
}

pub fn dispatch() {
    if APPLE.load(Ordering::Acquire) { aic::dispatch() } else { gic::dispatch() }
}

pub fn dispatch_fiq() {
    assert!(APPLE.load(Ordering::Acquire), "unexpected FIQ on a GIC board");
    aic::dispatch_fiq();
}

pub fn send_ipi(affinity: u32, sgi: u64) {
    if APPLE.load(Ordering::Acquire) { aic::send_ipi(affinity, sgi) } else { gic::send_ipi(affinity, sgi) }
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

    pub fn bind(source: u32, cpu: u32, notification: Arc<Notification>, bits: u64) -> Result<Self, Error> {
        let binding = if APPLE.load(Ordering::Acquire) {
            Binding::Aic(aic::Interrupt::bind(source, cpu, notification, bits)?)
        } else {
            Binding::Gic(gic::Interrupt::bind(source, cpu, notification, bits)?)
        };
        Ok(Self { msi_address: 0, msi_data: 0, binding })
    }

    pub fn ack(&self) {
        match &self.binding { Binding::Gic(irq) => irq.ack(), Binding::Aic(irq) => irq.ack() }
    }
}

pub(crate) use aic::SioFaultSource;
pub(crate) use aic::PcieFaultSources;
pub(crate) fn pcie_fault_sources()->Option<PcieFaultSources>{if APPLE.load(Ordering::Acquire){aic::pcie_fault_sources()}else{None}}
pub(crate) fn sio_fault_source() -> Option<SioFaultSource> {
    if APPLE.load(Ordering::Acquire) { aic::sio_fault_source() } else { None }
}

pub(crate) fn poison_pcie(scope:&crate::board::aic_bindings::Scope){
    assert!(APPLE.load(Ordering::Acquire));aic::poison_pcie(scope)
}
pub(crate) fn arm_pcie_fault(scope:&crate::board::aic_bindings::Scope)->Result<(),Error>{
    if !APPLE.load(Ordering::Acquire){return Err(Error::NotSupported)}aic::arm_pcie_fault(scope)
}

pub(crate) fn reserve_pcie(scope:&'static crate::board::aic_bindings::Scope)->Result<(),Error>{
    if !APPLE.load(Ordering::Acquire){return Err(Error::NotSupported)}aic::reserve_pcie(scope)
}
pub fn urgent_fiq_context(pstate: u64) -> bool {
    fiq::urgent(pstate)
}
pub fn dispatch_fiq_urgent() {
    assert!(APPLE.load(Ordering::Acquire));
    aic::dispatch_fiq_urgent();
}
pub fn drain_deferred_fiq() {
    if APPLE.load(Ordering::Acquire) && fiq::take_timer() {
        crate::sched::timer_interrupt();
    }
}
/// Only audited CPU0 copy/Gate-wait scopes use this. I remains masked, no
/// ordinary scheduler work is allowed in the nested FIQ path.
pub struct CutoffWindow(bool);
pub fn cutoff_window() -> CutoffWindow {
    if crate::cpu::index() != 0
        || !APPLE.load(Ordering::Acquire)
        || !crate::board::audio_cutoff::armed()
    {
        return CutoffWindow(false);
    }
    let saved = read_daif();
    if saved & 0xc0 != 0xc0 {
        return CutoffWindow(false);
    }
    mask_fiq(false);
    CutoffWindow(true)
}
impl Drop for CutoffWindow {
    fn drop(&mut self) {
        if self.0 {
            mask_fiq(true);
        }
    }
}
pub fn cutoff_checkpoint() {
    let window = cutoff_window();
    fiq_sync();
    drop(window);
}

fn read_daif() -> u64 {
    let value;
    unsafe {
        core::arch::asm!("mrs {v},daif",v=out(reg)value,options(nostack,preserves_flags));
    }
    value
}
fn mask_fiq(masked: bool) {
    unsafe {
        if masked {
            core::arch::asm!("msr daifset,#1", "isb", options(nostack, preserves_flags));
        } else {
            core::arch::asm!("msr daifclr,#1", "isb", options(nostack, preserves_flags));
        }
    }
}

fn fiq_sync() {
    unsafe {
        core::arch::asm!("isb", options(nostack, preserves_flags));
    }
}

