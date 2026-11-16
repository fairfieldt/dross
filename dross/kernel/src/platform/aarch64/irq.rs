//! Board interrupt controllers, with the same capability/ACK contract for GIC and Apple AIC.
#[path = "aic.rs"]
mod aic;
#[path="fiq.rs"]mod fiq;
#[path = "gic.rs"]
mod gic;

use crate::ipc::Notification;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;

static APPLE: AtomicBool = AtomicBool::new(false);
pub const WIRED: bool = true;
/// The resource kind `IRQ_BIND` takes: the platform's interrupt sources.
pub const WIRED_KIND: crate::resource::Kind = crate::resource::Kind::Irq;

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
pub fn mask_reserved_dart_irq(source:u32){
    assert!(APPLE.load(Ordering::Acquire));
    aic::mask_kernel_irq(source);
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

/// A cascaded controller's parent line (qcom_tlmm_irq.rs). GIC boards only.
pub(crate) fn cascade_route(source: u32) -> Result<(), Error> {
    if APPLE.load(Ordering::Acquire) {
        return Err(Error::NotSupported);
    }
    gic::cascade_route(source)
}
pub(crate) fn cascade_line(source: u32, on: bool) {
    if !APPLE.load(Ordering::Acquire) {
        gic::cascade_line(source, on)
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
    /// A pin of, or the whole of, a cascaded controller's line.
    Cascade(crate::board::qcom_tlmm_irq::Binding),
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
        let cascade = if APPLE.load(Ordering::Acquire) {
            None
        } else {
            crate::board::qcom_tlmm_irq::bind(source, &notification, bits)
        };
        let binding = if let Some(cascade) = cascade {
            Binding::Cascade(cascade?)
        } else if APPLE.load(Ordering::Acquire) {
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
            Binding::Aic(_) | Binding::Cascade(_) => Err(Error::NotSupported),
        }
    }
    pub fn ack(&self) {
        match &self.binding {
            Binding::Gic(irq) => irq.ack(),
            Binding::Aic(irq) => irq.ack(),
            Binding::Cascade(irq) => irq.ack(),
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

pub(crate) fn renew_pcie(scope:&crate::board::aic_bindings::Scope)->Result<(),Error>{
    if !APPLE.load(Ordering::Acquire){return Err(Error::NotSupported)}aic::renew_pcie(scope)
}
pub(crate) fn reserve_pcie(scope:&'static crate::board::aic_bindings::Scope)->Result<(),Error>{
    if !APPLE.load(Ordering::Acquire){return Err(Error::NotSupported)}aic::reserve_pcie(scope)
}
pub fn urgent_fiq_context(pstate: u64) -> bool {
    fiq::urgent(pstate)
}
pub fn dispatch_fiq_urgent() {
    if !APPLE.load(Ordering::Acquire) { crate::cpu::halt_forever(); }
    aic::dispatch_fiq_urgent();
}
pub fn drain_deferred_fiq() {
    if APPLE.load(Ordering::Acquire) && fiq::take_timer() {
        crate::sched::timer_interrupt();
    }
}
/// Only the fixed byte-copy leaf and Gate checkpoint scopes may open F.
/// No callback, page lookup or other descent may run before this guard drops.
pub struct CutoffWindow(Option<bool>);
// Exact emitted entry/urgent callgraph: results/apple-m2/20261110-preflight/
// audio/cutoff-latency-guarded-1/codegen-audit-1/. Requalify all open-F
// leaf callees after changes to code generation or the urgent path.
const CUTOFF_URGENT_STACK_BYTES: u64 = 784;
#[inline(always)]
fn cutoff_stack_room(sp: u64, limit: u64, top: u64) -> bool {
    sp <= top
        && limit.checked_add(CUTOFF_URGENT_STACK_BYTES).is_some_and(|floor| sp >= floor)
}
#[inline(always)]
pub fn cutoff_window() -> CutoffWindow {
    if crate::cpu::index() != 0
        || !APPLE.load(Ordering::Acquire)
        || !crate::board::audio_cutoff::armed()
    {
        return CutoffWindow(None);
    }
    let saved = read_daif();
    if saved & 0xc0 != 0xc0 {
        return CutoffWindow(None);
    }
    let (sp, limit, top) = read_stack();
    if !cutoff_stack_room(sp, limit, top) {
        return CutoffWindow(None);
    }
    let previous = crate::cpu::cutoff_enter();
    mask_fiq(false);
    CutoffWindow(Some(previous))
}
impl Drop for CutoffWindow {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            mask_fiq(true);
            crate::cpu::cutoff_restore(previous);
        }
    }
}
#[inline(always)]
pub fn cutoff_checkpoint() {
    let window = cutoff_window();
    fiq_sync();
    drop(window);
}

#[inline(always)]
fn read_stack() -> (u64, u64, u64) {
    let sp: u64;
    let pc: u64;
    // I/F are masked here; no context switch can change this CPU's stack
    // bounds between this read and the nested, scheduler-free urgent return.
    unsafe {
        core::arch::asm!("mov {sp}, sp", "mrs {pc}, tpidr_el1", sp=out(reg)sp, pc=out(reg)pc, options(nomem, nostack, preserves_flags));
    }
    if pc == 0 {
        return (0, 0, 0);
    }
    let stack = crate::cpu::this().stack;
    (sp, stack.limit, stack.top)
}
#[inline(always)]
fn read_daif() -> u64 {
    let value;
    unsafe {
        core::arch::asm!("mrs {v},daif",v=out(reg)value,options(nostack,preserves_flags));
    }
    value
}
#[inline(always)]
fn mask_fiq(masked: bool) {
    unsafe {
        if masked {
            core::arch::asm!("msr daifset,#1", "isb", options(nostack, preserves_flags));
        } else {
            core::arch::asm!("msr daifclr,#1", "isb", options(nostack, preserves_flags));
        }
    }
}

#[inline(always)]
fn fiq_sync() {
    unsafe {
        core::arch::asm!("isb", options(nostack, preserves_flags));
    }
}


/// Destructive CPU-only fixture: no Apple board, MMIO or hardware capability.
#[cfg(feature="audit-test")]
pub(crate) fn audit_cutoff_fault(test: &str) -> ! {
    assert!(!APPLE.load(Ordering::Acquire), "cutoff fatal fixture is GIC/QEMU only");
    assert!(matches!(test, "window" | "urgent" | "nested" | "inactive"));
    crate::println!("cutoff fault audit: {test} trigger; no hardware Low attempt");
    crate::arch::disable_interrupts();
    if test == "inactive" {
        unsafe { core::arch::asm!("brk #0x691", options(noreturn)); }
    }
    crate::heap::audit_cutoff_fault_locked(|| {
        if test == "nested" {
            // The first sync entry tags this unmapped CPU pointer; its marker
            // load causes an actual second data abort. Nested entry must stop
            // before another load or any stack access. No return is possible.
            unsafe { core::arch::asm!("mov x9, sp", "mrs x10, daif", "msr tpidr_el1, {bad}", "brk #0x692", bad=in(reg)0x1000u64, options(noreturn)); }
        }
        let _previous = crate::cpu::cutoff_enter();
        if test == "window" { mask_fiq(false); }
        unsafe { core::arch::asm!("mov x9, sp", "mrs x10, daif", "brk #0x693", options(noreturn)); }
    })
}
