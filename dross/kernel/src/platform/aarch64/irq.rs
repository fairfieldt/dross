//! GICv3 capabilities: mask a delivered source until its owner's ACK. Sources are INTIDs.
use crate::ipc::Notification;
use alloc::sync::Arc;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{Error, io};
use spin::Mutex;
const SOURCES_MAX: usize = 1020;
const FIRST_SPI: u32 = 32;
const GICD_CTLR: u64 = 0;
const GICD_ISENABLER: u64 = 0x100;
const GICD_ICENABLER: u64 = 0x180;
const GICD_ICFGR: u64 = 0xc00;
const GICD_IGROUPR: u64 = 0x80;
const GICD_IROUTER: u64 = 0x6100;
const GICD_RWP: u32 = 1 << 31;
const GICR_TYPER: u64 = 8;
const GICR_WAKER: u64 = 0x14;
const GICR_SGI: u64 = 0x10000;
static DIST: AtomicU64 = AtomicU64::new(0);
static REDIST: AtomicU64 = AtomicU64::new(0);
static REDIST_BYTES: AtomicU64 = AtomicU64::new(0);
static TIMER: AtomicU64 = AtomicU64::new(27);
struct Binding {
    notification: Arc<Notification>,
    bits: u64,
    masked: bool,
}
static SOURCES: Mutex<[Option<Binding>; SOURCES_MAX]> = Mutex::new([const { None }; SOURCES_MAX]);
fn dist() -> u64 {
    DIST.load(Ordering::Relaxed)
}
fn wait_dist() {
    let until = crate::cpu::rdtsc().saturating_add(crate::time::tsc_hz());
    while io::read32(dist() + GICD_CTLR) & GICD_RWP != 0 {
        assert!(crate::cpu::rdtsc() < until, "GIC distributor write pending");
        core::hint::spin_loop();
    }
}
fn enable(source: u32, on: bool) {
    let register = if on { GICD_ISENABLER } else { GICD_ICENABLER };
    io::write32(dist() + register + (source / 32) as u64 * 4, 1 << (source % 32));
    if !on {
        wait_dist();
    }
}
fn eoi(id: u64) {
    unsafe {
        asm!("msr s3_0_c12_c12_1, {}", "isb", in(reg) id);
    }
}
pub fn init(fdt: &fdt::Fdt<'_>) {
    let gic = fdt.find_compatible(&["arm,gic-v3"]).expect("GICv3");
    let mut regs = gic.reg().unwrap();
    let d = regs.next().unwrap();
    let r = regs.next().unwrap();
    DIST.store(crate::mem::map_mmio(d.starting_address as u64, d.size.unwrap() as u64), Ordering::Relaxed);
    REDIST.store(crate::mem::map_mmio(r.starting_address as u64, r.size.unwrap() as u64), Ordering::Relaxed);
    REDIST_BYTES.store(r.size.unwrap() as u64, Ordering::Relaxed);
    // The architected timer's interrupts are secure, non-secure, virtual, hypervisor; each is 3 cells.
    if let Some(cells) = fdt
        .find_compatible(&["arm,armv8-timer"])
        .and_then(|t| t.property("interrupts"))
        .and_then(|p| p.value.get(28..32))
    {
        TIMER.store(16 + u32::from_be_bytes(cells.try_into().unwrap()) as u64, Ordering::Relaxed);
    }
    io::write32(dist() + GICD_CTLR, 0);
    wait_dist();
    let lines = ((io::read32(dist() + 4) & 31) + 1) * 32;
    let mut word = FIRST_SPI / 32;
    while word < lines / 32 {
        // Group 1 and masked, whatever firmware left.
        io::write32(dist() + GICD_IGROUPR + word as u64 * 4, u32::MAX);
        io::write32(dist() + GICD_ICENABLER + word as u64 * 4, u32::MAX);
        word += 1;
    }
    wait_dist();
    // Affinity routing, both groups' enables.
    io::write32(dist() + GICD_CTLR, 1 << 4 | 1 << 1 | 1);
    wait_dist();
}
/// This CPU's redistributor and CPU interface, and its timer and scheduling interrupts.
pub fn init_cpu() {
    let affinity = crate::cpu::this().apic_id as u64;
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
    let until = crate::cpu::rdtsc().saturating_add(crate::time::tsc_hz());
    while io::read32(frame + GICR_WAKER) & 4 != 0 {
        assert!(crate::cpu::rdtsc() < until, "GIC redistributor asleep");
        core::hint::spin_loop();
    }
    let sgi = frame + GICR_SGI;
    io::write32(sgi + GICD_IGROUPR, u32::MAX);
    io::write32(sgi + GICD_ICENABLER, u32::MAX);
    let timer = TIMER.load(Ordering::Relaxed) as u32;
    io::write32(sgi + GICD_ISENABLER, 1 << crate::interrupts::RESCHED | 1 << timer);
    unsafe {
        asm!(
            // ICC_SRE_EL1: the system register interface.
            "mrs {tmp}, s3_0_c12_c12_5",
            "orr {tmp}, {tmp}, #1",
            "msr s3_0_c12_c12_5, {tmp}",
            "isb",
            // ICC_PMR_EL1: no priority filter. ICC_BPR1_EL1: no grouping. ICC_IGRPEN1_EL1: on.
            "msr s3_0_c4_c6_0, {pmr}",
            "msr s3_0_c12_c12_3, xzr",
            "msr s3_0_c12_c12_7, {on}",
            "isb",
            tmp = out(reg) _,
            pmr = in(reg) 0xffu64,
            on = in(reg) 1u64,
        );
    }
    crate::apic::timer_disarm();
}
/// Sets a shared peripheral interrupt's trigger, from the device tree.
pub fn configure(source: u32, edge: bool) {
    let register = dist() + GICD_ICFGR + (source / 16) as u64 * 4;
    let shift = source % 16 * 2 + 1;
    let old = io::read32(register);
    io::write32(register, if edge { old | 1 << shift } else { old & !(1 << shift) });
    wait_dist();
}
pub struct Interrupt {
    pub msi_address: u64,
    pub msi_data: u32,
    source: u32,
}
impl Interrupt {
    pub fn msi(_: u32, _: Arc<Notification>, _: u64) -> Result<Self, Error> {
        Err(Error::NotFound)
    }
    pub fn bind(
        source: u32,
        cpu: u32,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<Self, Error> {
        if source < FIRST_SPI || source as usize >= SOURCES_MAX || bits == 0 {
            return Err(Error::InvalidArgs);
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
        });
        let affinity = target.apic_id as u64;
        let route = (affinity & 0xff_ffff) | (affinity >> 24) << 32;
        io::write64(dist() + GICD_IROUTER + (source - FIRST_SPI) as u64 * 8, route);
        enable(source, true);
        Ok(Self {
            msi_address: 0,
            msi_data: 0,
            source,
        })
    }
    pub fn ack(&self) {
        let mut sources = SOURCES.lock();
        let binding = sources[self.source as usize]
            .as_mut()
            .expect("live interrupt binding");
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
        let id: u64;
        unsafe {
            asm!("mrs {}, s3_0_c12_c12_0", out(reg) id);
        }
        if id >= SOURCES_MAX as u64 {
            break;
        }
        if id < 16 {
            eoi(id);
            crate::barrier::acknowledge();
            crate::sched::request_resched();
        } else if id == TIMER.load(Ordering::Relaxed) {
            crate::apic::timer_fired();
            eoi(id);
            crate::sched::timer_interrupt();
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
            eoi(id);
            if let Some((n, bits)) = delivery {
                n.signal(bits);
            }
        }
    }
}
