//! PLIC capabilities: mask a claimed source and defer completion to owner ACK.
use crate::ipc::Notification;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;
static BASE: AtomicU64 = AtomicU64::new(0);
/// Each hart's S-mode context, for up to 512 harts in the tree as QEMU's virt can have: more than the kernel starts.
static CONTEXTS: Mutex<[(u32, u32); 512]> = Mutex::new([(u32::MAX, u32::MAX); 512]);
struct Binding {
    cpu: u32,
    notification: Arc<Notification>,
    bits: u64,
    claimed: bool,
}
static SOURCES: Mutex<[Option<Binding>; 1024]> = Mutex::new([const { None }; 1024]);
fn read(off: u64) -> u32 {
    unsafe { ((BASE.load(Ordering::Relaxed) + off) as *const u32).read_volatile() }
}
fn write(off: u64, v: u32) {
    unsafe {
        ((BASE.load(Ordering::Relaxed) + off) as *mut u32).write_volatile(v);
    }
}
fn context(cpu: u32) -> u32 {
    let hart = crate::cpu::get(cpu as usize).unwrap().hw_id;
    CONTEXTS
        .lock()
        .iter()
        .find(|&&(h, _)| h == hart)
        .expect("PLIC S-mode context")
        .1
}
fn enable(source: u32, cpu: u32, on: bool) {
    let off = 0x2000 + context(cpu) as u64 * 0x80 + (source / 32) as u64 * 4;
    let bit = 1 << (source % 32);
    let old = read(off);
    write(off, if on { old | bit } else { old & !bit });
    unsafe {
        core::arch::asm!("fence iorw, iorw");
    }
}
/// Opens this hart's S-mode context. OpenSBI's warm init of a hart started later through HSM sets its S-mode
/// threshold to 7, masking every source, after `init` set it to 0 (OpenSBI lib/utils/irqchip/plic.c,
/// plic_warm_irqchip_init), so sources bound to any hart but the boot hart were never delivered.
pub fn init_cpu() {
    let hart = crate::cpu::this().hw_id;
    let index = CONTEXTS.lock().iter().find(|&&(h, _)| h == hart).map(|c| c.1);
    if let Some(index) = index {
        write(0x20_0000 + index as u64 * 0x1000, 0);
    }
}
pub fn init(fdt: &fdt::Fdt<'_>) {
    let plic = fdt
        .find_compatible(&["sifive,plic-1.0.0", "riscv,plic0"])
        .expect("PLIC");
    BASE.store(
        crate::mem::virt(plic.reg().unwrap().next().unwrap().starting_address as u64),
        Ordering::Relaxed,
    );
    let entries = plic.property("interrupts-extended").unwrap().value;
    let mut contexts = CONTEXTS.lock();
    let mut used = 0;
    for (index, pair) in entries.chunks_exact(8).enumerate() {
        let phandle = u32::from_be_bytes(pair[..4].try_into().unwrap());
        let irq = u32::from_be_bytes(pair[4..].try_into().unwrap());
        if irq != 9 {
            continue;
        }
        for cpu in fdt.find_node("/cpus").unwrap().children() {
            if cpu
                .children()
                .any(|c| c.property("phandle").and_then(|p| p.as_usize()) == Some(phandle as usize))
            {
                let hart = cpu.property("reg").unwrap().as_usize().unwrap() as u32;
                if used < contexts.len() {
                    contexts[used] = (hart, index as u32);
                    used += 1;
                }
                write(0x20_0000 + index as u64 * 0x1000, 0);
                // Do not inherit bootloader enables for an unowned source.
                for word in 0..32 {
                    write(0x2000 + index as u64 * 0x80 + word * 4, 0);
                }
            }
        }
    }
}
pub struct Interrupt {
    pub msi_address: u64,
    pub msi_data: u32,
    source: u32,
    cpu: u32,
}
/// Whether `IRQ_BIND` and `IRQ_ACK` have wired lines to work on.
pub const WIRED: bool = true;
/// The resource kind `IRQ_BIND` takes: the platform's interrupt sources.
pub const WIRED_KIND: crate::resource::Kind = crate::resource::Kind::Irq;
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
        if source == 0 || source >= 1024 || bits == 0 || crate::cpu::get(cpu as usize).is_none() {
            return Err(Error::InvalidArgs);
        }
        let mut sources = SOURCES.lock();
        if sources[source as usize].is_some() {
            return Err(Error::Busy);
        }
        sources[source as usize] = Some(Binding {
            cpu,
            notification,
            bits,
            claimed: false,
        });
        write(source as u64 * 4, 1);
        enable(source, cpu, true);
        Ok(Self {
            msi_address: 0,
            msi_data: 0,
            source,
            cpu,
        })
    }
    pub fn ack(&self) {
        let mut sources = SOURCES.lock();
        let binding = sources[self.source as usize]
            .as_mut()
            .expect("live interrupt binding");
        if binding.claimed {
            // PLIC completion is ignored while the source is disabled for this
            // context. The driver has drained the device; enable before EOI.
            enable(self.source, self.cpu, true);
            write(0x20_0004 + context(self.cpu) as u64 * 0x1000, self.source);
            unsafe {
                core::arch::asm!("fence iorw, iorw");
            }
            binding.claimed = false;
        }
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut sources = SOURCES.lock();
        if sources[self.source as usize]
            .as_ref()
            .is_some_and(|b| b.claimed)
        {
            // Release an outstanding gateway even if its userspace owner died.
            enable(self.source, self.cpu, true);
            write(0x20_0004 + context(self.cpu) as u64 * 0x1000, self.source);
        }
        enable(self.source, self.cpu, false);
        sources[self.source as usize] = None;
    }
}
/// Completes a claim this context took for a source it no longer owns: closed, or rebound to another hart
/// while the claim was in flight. The PLIC ignores a completion for a source that isn't enabled for the
/// context, which would leave the gateway in service and the line dead, so enable it for this context just
/// long enough to complete, as Drop does. The caller holds SOURCES, which serializes enable updates.
fn complete_foreign(source: u32, cpu: u32) {
    enable(source, cpu, true);
    write(0x20_0004 + context(cpu) as u64 * 0x1000, source);
    unsafe {
        core::arch::asm!("fence iorw, iorw");
    }
    enable(source, cpu, false);
}
pub fn dispatch() {
    let cpu = crate::cpu::index();
    let claim = 0x20_0004 + context(cpu) as u64 * 0x1000;
    for _ in 0..32 {
        let source = read(claim);
        if source == 0 {
            break;
        }
        let mut delivery = None;
        {
            let mut sources = SOURCES.lock();
            match sources.get_mut(source as usize) {
                Some(Some(b)) if b.cpu == cpu && !b.claimed => {
                    b.claimed = true;
                    enable(source, cpu, false);
                    delivery = Some((b.notification.clone(), b.bits));
                }
                Some(Some(b)) => {
                    // Rebound to another hart mid-claim (or a second claim, which the masking after a
                    // claim should prevent). Release the gateway so a level still asserted reaches the
                    // owner, and tell the owner in case this was an edge.
                    delivery = Some((b.notification.clone(), b.bits));
                    complete_foreign(source, cpu);
                }
                _ => complete_foreign(source, cpu),
            }
        }
        if let Some((n, bits)) = delivery {
            n.signal(bits);
        }
    }
}
/// An IPI to hart `hart` through SBI's IPI extension, which raises its supervisor software interrupt.
pub fn send_ipi(hart: u32, _: u64) {
    let r = crate::board::sbi(0x735049, 0, [1, hart as u64, 0, 0, 0, 0]);
    assert_eq!(r.0, 0, "SBI IPI");
}
