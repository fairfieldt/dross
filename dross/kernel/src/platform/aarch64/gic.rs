//! GICv2 and GICv3 backend: mask a delivered source until its owner's ACK. Sources are INTIDs.
use crate::ipc::Notification;
use alloc::sync::Arc;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use dross_abi::{Error, io};
use spin::Mutex;
const SOURCES_MAX: usize = 1020;
const FIRST_SPI: u32 = 32;
const GICD_CTLR: u64 = 0;
const GICD_ISENABLER: u64 = 0x100;
const GICD_ICENABLER: u64 = 0x180;
const GICD_ISPENDR: u64 = 0x200;
const GICD_ISACTIVER: u64 = 0x300;
const GICD_ICACTIVER: u64 = 0x380;
const GICD_IPRIORITYR: u64 = 0x400;
const GICD_ITARGETSR: u64 = 0x800;
const GICD_ICFGR: u64 = 0xc00;
const GICD_SGIR: u64 = 0xf00;
/// What Linux uses, so that firmware's own priorities, if any, stay above them.
const PRIORITY: u32 = 0xa0a0a0a0;
const GICD_IGROUPR: u64 = 0x80;
const GICD_IROUTER: u64 = 0x6100;
const GICD_RWP: u32 = 1 << 31;
const GICR_TYPER: u64 = 8;
const GICR_WAKER: u64 = 0x14;
const GICR_SGI: u64 = 0x10000;
const GICC_CTLR: u64 = 0x000;
const GICC_PMR: u64 = 0x004;
const GICC_BPR: u64 = 0x008;
const GICC_IAR: u64 = 0x00c;
const GICC_EOIR: u64 = 0x010;
static GICV2: AtomicBool = AtomicBool::new(false);
static DIST: AtomicU64 = AtomicU64::new(0);
static GICC: AtomicU64 = AtomicU64::new(0);
static REDIST: AtomicU64 = AtomicU64::new(0);
static REDIST_BYTES: AtomicU64 = AtomicU64::new(0);
static TIMER: AtomicU64 = AtomicU64::new(27);
static GICV2_TARGETS: [AtomicU8; 8] = [const { AtomicU8::new(0) }; 8];
struct Binding {
    notification: Arc<Notification>,
    bits: u64,
    masked: bool,
    poll_only: bool,
}
static SOURCES: Mutex<[Option<Binding>; SOURCES_MAX]> = Mutex::new([const { None }; SOURCES_MAX]);
fn is_v2() -> bool {
    GICV2.load(Ordering::Relaxed)
}
fn dist() -> u64 {
    DIST.load(Ordering::Relaxed)
}
fn wait_dist() {
    if is_v2() {
        return;
    }
    let until = crate::platform::ticks().saturating_add(crate::time::tick_hz());
    while io::read32(dist() + GICD_CTLR) & GICD_RWP != 0 {
        assert!(
            crate::platform::ticks() < until,
            "GIC distributor write pending"
        );
        core::hint::spin_loop();
    }
}
fn enable(source: u32, on: bool) {
    let register = if on { GICD_ISENABLER } else { GICD_ICENABLER };
    io::write32(
        dist() + register + (source / 32) as u64 * 4,
        1 << (source % 32),
    );
    if !on {
        wait_dist();
    }
}
fn eoi(iar: u64) {
    if is_v2() {
        io::write32(GICC.load(Ordering::Relaxed) + GICC_EOIR, iar as u32);
    } else {
        unsafe {
            asm!("msr s3_0_c12_c12_1, {}", "isb", in(reg) iar);
        }
    }
}
fn route_spi(source: u32, cpu_index: usize, affinity: u64) {
    if is_v2() {
        let mask = GICV2_TARGETS
            .get(cpu_index)
            .map(|m| m.load(Ordering::Relaxed))
            .filter(|&m| m != 0)
            .unwrap_or_else(|| 1u8.wrapping_shl((cpu_index & 7) as u32));
        let reg = dist() + GICD_ITARGETSR + (source & !3) as u64;
        let shift = (source & 3) * 8;
        let val = (io::read32(reg) & !(0xff << shift)) | ((mask as u32) << shift);
        io::write32(reg, val);
    } else {
        let route = (affinity & 0xff_ffff) | (affinity >> 24) << 32;
        io::write64(dist() + GICD_IROUTER + (source - FIRST_SPI) as u64 * 8, route);
    }
}
pub fn init(fdt: &fdt::Fdt<'_>) {
    // The architected timer's interrupts are secure, non-secure, virtual, hypervisor; each is 3 cells.
    if let Some(cells) = fdt
        .find_compatible(&["arm,armv8-timer"])
        .and_then(|t| t.property("interrupts"))
        .and_then(|p| p.value.get(28..32))
    {
        TIMER.store(
            16 + u32::from_be_bytes(cells.try_into().unwrap()) as u64,
            Ordering::Relaxed,
        );
    }
    if let Some(gic) = fdt.find_compatible(&["arm,gic-v3"]) {
        let mut regs = gic.reg().unwrap();
        let d = regs.next().unwrap();
        let r = regs.next().unwrap();
        DIST.store(
            crate::mem::map_mmio(d.starting_address as u64, d.size.unwrap() as u64),
            Ordering::Relaxed,
        );
        REDIST.store(
            crate::mem::map_mmio(r.starting_address as u64, r.size.unwrap() as u64),
            Ordering::Relaxed,
        );
        REDIST_BYTES.store(r.size.unwrap() as u64, Ordering::Relaxed);
        io::write32(dist() + GICD_CTLR, 0);
        wait_dist();
        let lines = ((io::read32(dist() + 4) & 31) + 1) * 32;
        let mut word = FIRST_SPI / 32;
        while word < lines / 32 {
            // Group 1, masked and inactive, whatever firmware left. Level-triggered until `configure` says otherwise.
            let at = word as u64 * 4;
            io::write32(dist() + GICD_IGROUPR + at, u32::MAX);
            io::write32(dist() + GICD_ICENABLER + at, u32::MAX);
            io::write32(dist() + GICD_ICACTIVER + at, u32::MAX);
            for quarter in 0..8 {
                io::write32(
                    dist() + GICD_IPRIORITYR + word as u64 * 32 + quarter * 4,
                    PRIORITY,
                );
            }
            io::write32(dist() + GICD_ICFGR + at * 2, 0);
            io::write32(dist() + GICD_ICFGR + at * 2 + 4, 0);
            word += 1;
        }
        wait_dist();
        // Affinity routing, both groups' enables.
        io::write32(dist() + GICD_CTLR, 1 << 4 | 1 << 1 | 1);
        wait_dist();
        return;
    }
    let gic = fdt
        .find_compatible(&[
            "qcom,msm-qgic2",
            "arm,gic-400",
            "arm,cortex-a15-gic",
            "arm,cortex-a7-gic",
        ])
        .expect("GICv2 or GICv3");
    let mut regs = gic.reg().unwrap();
    let d = regs.next().unwrap();
    let c = regs.next().unwrap();
    GICV2.store(true, Ordering::Relaxed);
    DIST.store(
        crate::mem::map_mmio(d.starting_address as u64, (d.size.unwrap() as u64).max(4096)),
        Ordering::Relaxed,
    );
    GICC.store(
        crate::mem::map_mmio(c.starting_address as u64, (c.size.unwrap() as u64).max(4096)),
        Ordering::Relaxed,
    );
    io::write32(dist() + GICD_CTLR, 0);
    let lines = ((io::read32(dist() + 4) & 31) + 1) * 32;
    let mut boot_mask = io::read32(dist() + GICD_ITARGETSR) & 0xff;
    if boot_mask == 0 {
        boot_mask = 1;
    }
    let target_word = boot_mask * 0x0101_0101;
    let mut word = FIRST_SPI / 32;
    while word < lines / 32 {
        let at = word as u64 * 4;
        io::write32(dist() + GICD_ICENABLER + at, u32::MAX);
        io::write32(dist() + GICD_ICACTIVER + at, u32::MAX);
        for quarter in 0..8 {
            io::write32(
                dist() + GICD_IPRIORITYR + word as u64 * 32 + quarter * 4,
                PRIORITY,
            );
            io::write32(
                dist() + GICD_ITARGETSR + word as u64 * 32 + quarter * 4,
                target_word,
            );
        }
        io::write32(dist() + GICD_ICFGR + at * 2, 0);
        io::write32(dist() + GICD_ICFGR + at * 2 + 4, 0);
        word += 1;
    }
    // Enable Group 0 (Secure QEMU) and Group 1 (Non-Secure hardware).
    io::write32(dist() + GICD_CTLR, 3);
}
/// This CPU's redistributor (GICv3) or CPU interface (GICv2), and its timer and scheduling interrupts.
pub fn init_cpu() {
    if is_v2() {
        let idx = crate::cpu::this().index as usize;
        let mut mask = (io::read32(dist() + GICD_ITARGETSR) & 0xff) as u8;
        if mask == 0 {
            mask = 1u8.wrapping_shl((idx & 7) as u32);
        }
        if let Some(slot) = GICV2_TARGETS.get(idx) {
            slot.store(mask, Ordering::Relaxed);
        }
        // Banked SGI/PPI registers at word 0 of the distributor.
        io::write32(dist() + GICD_ICENABLER, 0xffff_0000);
        io::write32(dist() + GICD_ICACTIVER, u32::MAX);
        for quarter in 0..8 {
            io::write32(dist() + GICD_IPRIORITYR + quarter * 4, PRIORITY);
        }
        let timer = TIMER.load(Ordering::Relaxed) as u32;
        io::write32(dist() + GICD_ISENABLER, 0x0000_ffff | (1 << timer));
        let gicc = GICC.load(Ordering::Relaxed);
        io::write32(gicc + GICC_PMR, 0xf0);
        io::write32(gicc + GICC_BPR, 0);
        io::write32(gicc + GICC_CTLR, 3);
        crate::generic_timer::disarm();
        return;
    }
    let affinity = crate::cpu::this().hw_id as u64;
    let base = REDIST.load(Ordering::Relaxed);
    let mut at = base;
    let end = base + REDIST_BYTES.load(Ordering::Relaxed);
    let frame = loop {
        assert!(at < end, "no GIC redistributor for this CPU");
        // Under HVF this 64-bit register reads as zero through a narrower access.
        let typer = io::read64(at + GICR_TYPER);
        if typer >> 32 == affinity {
            break at;
        }
        // Virtual LPI support adds two more frames.
        at += if typer & 2 != 0 { 0x40000 } else { 0x20000 };
    };
    let waker = io::read32(frame + GICR_WAKER);
    io::write32(frame + GICR_WAKER, waker & !2);
    let until = crate::platform::ticks().saturating_add(crate::time::tick_hz());
    while io::read32(frame + GICR_WAKER) & 4 != 0 {
        assert!(crate::platform::ticks() < until, "GIC redistributor asleep");
        core::hint::spin_loop();
    }
    let sgi = frame + GICR_SGI;
    io::write32(sgi + GICD_IGROUPR, u32::MAX);
    io::write32(sgi + GICD_ICENABLER, u32::MAX);
    io::write32(sgi + GICD_ICACTIVER, u32::MAX);
    for quarter in 0..8 {
        io::write32(sgi + GICD_IPRIORITYR + quarter * 4, PRIORITY);
    }
    let timer = TIMER.load(Ordering::Relaxed) as u32;
    io::write32(
        sgi + GICD_ISENABLER,
        1 << crate::interrupts::RESCHED | 1 << timer,
    );
    unsafe {
        asm!(
            // ICC_SRE_EL1: the system register interface.
            "mrs {tmp}, s3_0_c12_c12_5",
            "orr {tmp}, {tmp}, #1",
            "msr s3_0_c12_c12_5, {tmp}",
            "isb",
            // ICC_PMR_EL1: what Linux lets through. ICC_BPR1_EL1: no grouping.
            "msr s3_0_c4_c6_0, {pmr}",
            "msr s3_0_c12_c12_3, xzr",
            // ICC_CTLR_EL1: EOI also deactivates, whichever way firmware left it.
            "mrs {tmp}, s3_0_c12_c12_4",
            "bic {tmp}, {tmp}, #2",
            "msr s3_0_c12_c12_4, {tmp}",
            "isb",
            tmp = out(reg) _,
            pmr = in(reg) 0xf0u64,
        );
    }
    clear_active_priorities();
    unsafe {
        // ICC_IGRPEN1_EL1: on.
        asm!("msr s3_0_c12_c12_7, {on}", "isb", on = in(reg) 1u64);
    }
    crate::generic_timer::disarm();
}
/// An interrupt firmware took and never finished would hold back everything of its priority or lower. How many of these
/// registers exist depends on how many priority bits the CPU implements, and the others aren't there to write.
fn clear_active_priorities() {
    let control: u64;
    unsafe {
        asm!("mrs {}, s3_0_c12_c12_4", out(reg) control);
        let bits = (control >> 8 & 7) + 1;
        asm!("msr s3_0_c12_c9_0, xzr");
        if bits >= 6 {
            asm!("msr s3_0_c12_c9_1, xzr");
        }
        if bits >= 7 {
            asm!("msr s3_0_c12_c9_2, xzr", "msr s3_0_c12_c9_3, xzr");
        }
        asm!("isb");
    }
}
/// Sets a shared peripheral interrupt's trigger, from the device tree.
pub fn configure(source: u32, edge: bool) {
    let register = dist() + GICD_ICFGR + (source / 16) as u64 * 4;
    let shift = source % 16 * 2 + 1;
    let old = io::read32(register);
    io::write32(
        register,
        if edge {
            old | 1 << shift
        } else {
            old & !(1 << shift)
        },
    );
    wait_dist();
}

pub fn enable_kernel_irq(source: u32) -> Result<(), Error> {
    if source < FIRST_SPI || source as usize >= SOURCES_MAX || dist() == 0 {
        return Err(Error::InvalidArgs);
    }
    if !crate::iommu::owns_irq(source) {
        return Err(Error::AccessDenied);
    }
    let sources = SOURCES.lock();
    if sources[source as usize].is_some() {
        return Err(Error::Busy);
    }
    let target = crate::cpu::get(0).ok_or(Error::NotFound)?;
    configure(source, false);
    route_spi(source, 0, target.hw_id as u64);
    enable(source, true);
    Ok(())
}
/// The parent line of a cascaded controller the kernel keeps (qcom_tlmm_irq.rs): reserved here so no plain binding
/// can take it, level-triggered, routed to the boot CPU, and off until its controller turns it on.
pub fn cascade_route(source: u32) -> Result<(), Error> {
    if source < FIRST_SPI || source as usize >= SOURCES_MAX || dist() == 0 {
        return Err(Error::InvalidArgs);
    }
    let target = crate::cpu::get(0).ok_or(Error::NotFound)?;
    let mut sources = SOURCES.lock();
    if sources[source as usize].is_some() {
        return Err(Error::Busy);
    }
    sources[source as usize] = Some(Binding {
        notification: Arc::new(Notification::new()?),
        bits: 0,
        masked: true,
        poll_only: true,
    });
    drop(sources);
    enable(source, false);
    configure(source, false);
    route_spi(source, 0, target.hw_id as u64);
    Ok(())
}
pub fn cascade_line(source: u32, on: bool) {
    enable(source, on);
}
/// Actual continuously masked source custody for a kernel polling driver.
/// Unlike Interrupt, this type has no ACK/unmask/Drop-unbind operation.
/// A failed post-reservation transition deliberately keeps SOURCES occupied.
pub(super) struct MaskedInterrupt {
    source: u32,
    notification: Arc<Notification>,
}
impl MaskedInterrupt {
    pub(super) fn claim(
        source: u32,
        verify: impl Fn() -> Result<(), Error>,
    ) -> Result<Self, Error> {
        Self::claim_inner(source, verify, false)
    }
    /// ADSP cold edge: pending is foreign state too, never cleared/adopted.
    pub(super) fn claim_quiet(source:u32,verify:impl Fn()->Result<(),Error>)->Result<Self,Error>{
        Self::claim_inner(source,verify,true)
    }
    fn claim_inner(source:u32,verify:impl Fn()->Result<(),Error>,quiet:bool)->Result<Self,Error>{
        if source < FIRST_SPI || source as usize >= SOURCES_MAX || dist() == 0 {
            return Err(Error::InvalidArgs);
        }
        if crate::iommu::owns_irq(source) {
            return Err(Error::AccessDenied);
        }
        verify()?;
        let notification = Arc::new(Notification::new()?);
        let mut sources = SOURCES.lock();
        if sources[source as usize].is_some() {
            return Err(Error::Busy);
        }
        let word = (source / 32) as u64 * 4;
        let bit = 1 << (source % 32);
        // Do not clear or adopt an active source. Pending alone is permitted:
        // polling a masked peripheral may leave a pending GIC latch untouched.
        if io::read32(dist() + GICD_ISACTIVER + word) & bit != 0
            || io::read32(dist() + GICD_ISENABLER + word) & bit != 0
            || quiet && io::read32(dist() + GICD_ISPENDR + word) & bit != 0
        {
            return Err(Error::Busy);
        }
        sources[source as usize] = Some(Binding {
            notification: notification.clone(),
            bits: 1,
            masked: true,
            poll_only: true,
        });
        drop(sources);
        // First hardware mutation follows retained source reservation. Never
        // call ordinary bind/enable, change routing/trigger or clear pending.
        verify()?;
        io::write32(dist() + GICD_ICENABLER + word, bit);
        let deadline = crate::time::now_ns()
            .checked_add(100_000_000)
            .ok_or(Error::OutOfRange)?;
        while !is_v2() && io::read32(dist() + GICD_CTLR) & GICD_RWP != 0 {
            verify()?;
            if crate::time::now_ns() >= deadline {
                return Err(Error::TimedOut);
            }
            core::hint::spin_loop();
        }
        let owner = Self {
            source,
            notification,
        };
        owner.verify_disabled()?;
        verify()?;
        Ok(owner)
    }
    pub(super) fn configure_owned_edge(&self)->Result<(),Error>{
        self.verify_disabled()?;
        let sources=SOURCES.lock();
        let binding=sources[self.source as usize].as_ref().ok_or(Error::AccessDenied)?;
        if !binding.poll_only || !Arc::ptr_eq(&binding.notification,&self.notification){return Err(Error::Busy)}
        let register=dist()+GICD_ICFGR+(self.source/16) as u64*4;
        let bit=1u32<<(self.source%16*2+1);
        io::write32(register,io::read32(register)|bit);
        if io::read32(register)&bit==0{return Err(Error::Busy)}
        drop(sources);
        self.verify_disabled()
    }
    pub(super) fn pending(&self)->Result<bool,Error>{
        self.verify_disabled()?;
        let word=(self.source/32) as u64*4;
        Ok(io::read32(dist()+GICD_ISPENDR+word)&(1u32<<(self.source%32))!=0)
    }
    pub(super) fn verify_disabled(&self) -> Result<(), Error> {
        let sources = SOURCES.lock();
        let binding = sources[self.source as usize]
            .as_ref()
            .ok_or(Error::AccessDenied)?;
        if !binding.poll_only
            || !binding.masked
            || !Arc::ptr_eq(&binding.notification, &self.notification)
            || self.notification.pending_bits() != 0
        {
            return Err(Error::Busy);
        }
        let word = (self.source / 32) as u64 * 4;
        let bit = 1 << (self.source % 32);
        if io::read32(dist() + GICD_ISENABLER + word) & bit != 0
            || io::read32(dist() + GICD_ISACTIVER + word) & bit != 0
        {
            return Err(Error::Busy);
        }
        Ok(())
    }
}

pub struct Interrupt {
    source: u32,
}
impl Interrupt {
    pub fn bind(
        source: u32,
        cpu: u32,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<Self, Error> {
        if source < FIRST_SPI || source as usize >= SOURCES_MAX || bits == 0 {
            return Err(Error::InvalidArgs);
        }
        if crate::iommu::owns_irq(source) {
            return Err(Error::AccessDenied);
        }
        let Some(target) = crate::cpu::get(cpu as usize) else {
            return Err(Error::InvalidArgs);
        };
        let mut sources = SOURCES.lock();
        if sources[source as usize].is_some() {
            return Err(Error::Busy);
        }
        sources[source as usize] = Some(Binding {
            notification,
            bits,
            masked: false,
            poll_only: false,
        });
        route_spi(source, cpu as usize, target.hw_id as u64);
        enable(source, true);
        Ok(Self { source })
    }
    /// Kernel-owned source observation, with no ACK/clear. The sticky masked
    /// state is set under this same lock before EOI/Notification delivery.
    /// Active covers IAR acknowledgement before the dispatcher obtains this
    /// lock; masked covers EOI before Notification delivery on another CPU.
    pub(super) fn pending(&self) -> Result<bool, Error> {
        let sources = SOURCES.lock();
        let binding = sources[self.source as usize]
            .as_ref()
            .ok_or(Error::AccessDenied)?;
        let word = (self.source / 32) as u64 * 4;
        let mask = 1 << (self.source % 32);
        Ok(binding.masked
            || io::read32(dist() + GICD_ISPENDR + word) & mask != 0
            || io::read32(dist() + GICD_ISACTIVER + word) & mask != 0)
    }
    pub fn ack(&self) {
        let mut sources = SOURCES.lock();
        let binding = sources[self.source as usize]
            .as_mut()
            .expect("live interrupt binding");
        if binding.poll_only {
            return;
        }
        if binding.masked {
            binding.masked = false;
            enable(self.source, true);
        }
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut sources = SOURCES.lock();
        enable(self.source, false);
        sources[self.source as usize] = None;
    }
}
pub fn dispatch() {
    for _ in 0..32 {
        let iar: u64 = if is_v2() {
            io::read32(GICC.load(Ordering::Relaxed) + GICC_IAR) as u64
        } else {
            let v: u64;
            unsafe {
                asm!("mrs {}, s3_0_c12_c12_0", out(reg) v);
            }
            v
        };
        let id = if is_v2() { iar & 0x3ff } else { iar };
        if id >= SOURCES_MAX as u64 {
            break;
        }
        if id < 16 {
            eoi(iar);
            #[cfg(feature="enchilada-codec-cutoffcheck")]
            crate::board::qcom_codec_deadline::service();
            crate::barrier::acknowledge();
            crate::board::audio_cutoff::service_pending();
            crate::sched::request_resched();
        } else if id == TIMER.load(Ordering::Relaxed) {
            let entry_ns=crate::time::now_ns();
            crate::generic_timer::fired();
            #[cfg(feature="enchilada-codec-cutoffcheck")]
            crate::board::qcom_codec_deadline::service();
            crate::board::audio_cutoff::timer_irq(entry_ns);
            #[cfg(feature="memory-retirement-fixture")]
            crate::memory::fixture::timer_irq(entry_ns);
            eoi(iar);
            crate::sched::timer_interrupt();
        } else if crate::board::qcom_tlmm_irq::owns(id as u32) {
            // A cascaded controller: masked while it finds which pins fired; it says whether to unmask now.
            enable(id as u32, false);
            eoi(iar);
            if crate::board::qcom_tlmm_irq::fire() {
                enable(id as u32, true);
            }
        } else if crate::iommu::owns_irq(id as u32) {
            // The backend records its context fault and retains DMA backing.
            // Keep a faulting source masked; never hand it to a user ACK path.
            enable(id as u32, false);
            eoi(iar);
            crate::iommu::handle_fault(id as u32);
        } else {
            let mut delivery = None;
            {
                let mut sources = SOURCES.lock();
                enable(id as u32, false);
                if let Some(Some(b)) = sources.get_mut(id as usize) {
                    b.masked = true;
                    delivery = Some((b.notification.clone(), b.bits));
                }
            }
            eoi(iar);
            if let Some((n, bits)) = delivery {
                n.signal(bits);
            }
        }
    }
}
/// A software-generated interrupt to the CPU with MPIDR affinity `affinity` (packed Aff3.Aff2.Aff1.Aff0).
pub fn send_ipi(affinity: u32, sgi: u64) {
    if is_v2() {
        let mut mask = 0u8;
        for i in 0..8 {
            if let Some(cpu) = crate::cpu::get(i) {
                if cpu.hw_id == affinity {
                    mask = GICV2_TARGETS[i].load(Ordering::Relaxed);
                    break;
                }
            }
        }
        if mask == 0 {
            mask = 1u8.wrapping_shl(affinity & 7);
        }
        unsafe {
            asm!("dsb ishst", options(nostack, preserves_flags));
        }
        io::write32(dist() + GICD_SGIR, ((mask as u32) << 16) | (sgi as u32 & 0xf));
        return;
    }
    let value = (affinity as u64 >> 8 & 0xff) << 16
        | (affinity as u64 >> 16 & 0xff) << 32
        | (affinity as u64 >> 24 & 0xff) << 48
        | sgi << 24
        | 1 << (affinity & 15);
    unsafe {
        asm!("dsb ishst", "msr s3_0_c12_c11_5, {}", "isb", in(reg) value);
    }
}
