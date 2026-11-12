// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112 AICv2, timer FIQs and fast IPIs.
// Register layout and initialization follow Linux irq-apple-aic.c, copyright The Asahi Linux Contributors:
// https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/irqchip/irq-apple-aic.c
use alloc::{sync::Arc, vec::Vec};
use core::arch::asm;
use crate::ipc::Notification;
use dross_abi::{Error, io};
use spin::{Mutex, Once};

const IRQ_CFG: u64 = 0x2000;
struct Controller {
    base: u64,
    event: u64,
    sources: u32,
    sw_clear: u64,
    mask_set: u64,
    mask_clear: u64,
}
static CONTROLLER: Once<Controller> = Once::new();
struct Binding {
    notification: Arc<Notification>,
    bits: u64,
    masked: bool,
}
static BINDINGS: Mutex<Vec<Option<Binding>>> = Mutex::new(Vec::new());

fn controller() -> &'static Controller {
    CONTROLLER.get().expect("AIC initialized")
}

pub fn init(node: fdt::node::FdtNode<'_, '_>) {
    let mut regs = node.reg().expect("AIC registers");
    let core = regs.next().expect("AIC core registers");
    let event = regs.next().expect("AIC event register");
    let core_bytes = core.size.expect("AIC core register size") as u64;
    let base = crate::mem::map_mmio(core.starting_address as u64, core_bytes);
    let event = crate::mem::map_mmio(event.starting_address as u64, 4);
    let info = io::read32(base + 4);
    let maximum = io::read32(base + 12) & 0xffff;
    let sources = info & 0xffff;
    // J413 is a single-die AICv2. Reject other topologies until their source namespace is supported.
    assert_eq!(info >> 24 & 15, 0, "multi-die AIC is not supported");
    assert!(sources != 0 && sources <= maximum && maximum <= 4096 && maximum % 32 == 0, "AIC source count");
    let bitmap_bytes = maximum as u64 / 8;
    let sw_set = IRQ_CFG + 4 * maximum as u64;
    let ic = Controller { base, event, sources, sw_clear: sw_set + bitmap_bytes,
        mask_set: sw_set + bitmap_bytes * 2, mask_clear: sw_set + bitmap_bytes * 3 };
    assert!(ic.mask_clear + bitmap_bytes <= core_bytes, "AIC register range");
    BINDINGS.lock().resize_with(sources as usize, || None);
    for word in 0..sources.div_ceil(32) as u64 {
        io::write32(base + ic.mask_set + word * 4, u32::MAX);
        io::write32(base + ic.sw_clear + word * 4, u32::MAX);
    }
    // Preserve m1n1's firmware-derived AP routing and delay configuration.
    io::write32(base + 0x14, io::read32(base + 0x14) | 1);
    CONTROLLER.call_once(|| ic);
    crate::println!("aarch64: AICv2, {sources}/{maximum} sources, fast IPIs and timer FIQs");
}

pub fn init_cpu() {
    unsafe {
        asm!(
            // Disable inherited physical-timer and performance-counter sources; only our virtual timer is used.
            "msr cntp_ctl_el0, {masked}",
            "msr s3_5_c15_c1_1, {pending}",
            "mrs {tmp}, s3_1_c15_c0_0",
            "bic {tmp}, {tmp}, #0xf00",
            "msr s3_1_c15_c0_0, {tmp}",
            "mrs {tmp}, s3_7_c15_c0_4",
            "bic {tmp}, {tmp}, #0x70000",
            "msr s3_7_c15_c0_4, {tmp}",
            "isb",
            masked = in(reg) 2u64, pending = in(reg) 1u64, tmp = out(reg) _,
        );
    }
    crate::generic_timer::disarm();
}

fn enable(source: u32, on: bool) {
    let ic = controller();
    let offset = if on { ic.mask_clear } else { ic.mask_set };
    io::write32(ic.base + offset + (source / 32) as u64 * 4, 1 << (source % 32));
}

pub fn configure(source: u32, _: bool) {
    // Level and implicit edge sources share the mask/ack protocol; AIC has no programmable trigger bit.
    assert!(source < controller().sources, "AIC source out of range");
}
pub fn mask_kernel_irq(source:u32){
    assert!(source<controller().sources&&crate::iommu::owns_irq(source));
    enable(source,false);
}
pub fn enable_kernel_irq(source: u32) {
    assert!(source < controller().sources && crate::iommu::owns_irq(source));
    enable(source, true);
}

pub struct Interrupt { source: u32 }
impl Interrupt {
    pub fn bind(source: u32, cpu: u32, notification: Arc<Notification>, bits: u64) -> Result<Self, Error> {
        if source >= controller().sources || bits == 0 { return Err(Error::InvalidArgs); }
        if crate::iommu::owns_irq(source) { return Err(Error::AccessDenied); }
        // AICv2 chooses the receiving AP CPU; it cannot honor an explicit affinity like GICv3.
        if cpu != 0 { return Err(Error::NotSupported); }
        let mut bindings = BINDINGS.lock();
        if bindings[source as usize].is_some() { return Err(Error::Busy); }
        bindings[source as usize] = Some(Binding { notification, bits, masked: false });
        enable(source, true);
        Ok(Self { source })
    }
    pub fn ack(&self) {
        let mut bindings = BINDINGS.lock();
        let binding = bindings[self.source as usize].as_mut().expect("live AIC binding");
        if binding.masked { binding.masked = false; enable(self.source, true); }
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut bindings = BINDINGS.lock();
        enable(self.source, false);
        bindings[self.source as usize] = None;
    }
}

pub fn dispatch() {
    for _ in 0..32 {
        // Reading the event both acknowledges and masks the source. DMA reads must follow that acknowledgement.
        let event = io::read32(controller().event);
        unsafe { asm!("dmb oshld"); }
        if event == 0 { break; }
        let source = event & 0xffff;
        assert!(event >> 16 == 1 && source < controller().sources, "unexpected AIC event {event:#x}");
        if crate::iommu::handle_fault(source) { continue; }
        let delivery = {
            let mut bindings = BINDINGS.lock();
            bindings[source as usize].as_mut().map(|binding| {
                binding.masked = true;
                (binding.notification.clone(), binding.bits)
            })
        };
        if let Some((notification, bits)) = delivery { notification.signal(bits); }
    }
}

fn fiq_sources() -> (u64, u64) {
    let ipi;
    let timer;
    unsafe {
        asm!("mrs {ipi},s3_5_c15_c1_1","mrs {timer},cntv_ctl_el0",ipi=out(reg)ipi,timer=out(reg)timer)
    }
    (ipi, timer)
}
fn clear_fiq_ipi() {
    unsafe { asm!("msr s3_5_c15_c1_1,{pending}","isb",pending=in(reg)1u64) }
}
pub fn dispatch_fiq() {
    dispatch_fiq_inner(false)
}
pub fn dispatch_fiq_urgent() {
    dispatch_fiq_inner(true)
}
fn dispatch_fiq_inner(urgent: bool) {
    let (ipi, timer) = fiq_sources();
    let mut handled = false;
    if timer & 7 == 5 {
        let entry_ns = crate::time::now_ns();
        crate::generic_timer::fired();
        crate::board::audio_cutoff::timer_irq(entry_ns);
        handled = true;
    }
    if ipi & 1 != 0 {
        clear_fiq_ipi();
        crate::barrier::acknowledge();
        crate::board::audio_cutoff::service_pending();
        crate::sched::request_resched();
        handled = true;
    }
    if timer & 7 == 5 {
        super::fiq::defer_timer();
    }
    if !urgent {
        super::drain_deferred_fiq();
    }
    assert!(
        handled,
        "unhandled Apple FIQ: IPI {ipi:#x}, virtual timer {timer:#x}"
    );
}

pub fn send_ipi(affinity: u32, sgi: u64) {
    assert_eq!(sgi, crate::interrupts::RESCHED as u64, "Apple IPI channel");
    let cluster = affinity >> 8 & 0xff;
    let current_cluster = crate::cpu::this().hw_id >> 8 & 0xff;
    let request = (affinity & 0xff) as u64;
    unsafe {
        // Publish the work before notifying the other CPU.
        asm!("dsb ishst");
        if cluster == current_cluster {
            asm!("msr s3_5_c15_c0_0, {request}", "isb", request = in(reg) request);
        } else {
            asm!("msr s3_5_c15_c0_1, {request}", "isb", request = in(reg) request | (cluster as u64) << 16);
        }
    }
}
