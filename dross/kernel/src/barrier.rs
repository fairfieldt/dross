//! Synchronous memory ordering across CPUs executing a controlled process.
use core::sync::atomic::{AtomicU64, Ordering, fence};
use dross_abi::Error;

static SERIAL: spin::Mutex<()> = spin::Mutex::new(());
static GENERATION: AtomicU64 = AtomicU64::new(0);
static REQUESTED: [AtomicU64; crate::cpu::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];
static COMPLETED: [AtomicU64; crate::cpu::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];

/// RESCHED entry calls this before returning to user or scheduler work.
pub fn acknowledge() {
    let index = crate::cpu::index() as usize;
    let requested = REQUESTED[index].load(Ordering::Acquire);
    if requested != COMPLETED[index].load(Ordering::Relaxed) {
        fence(Ordering::SeqCst);
        // Publish the ACK only after this CPU has discarded its old instruction
        // context. Memory ordering alone (DMB) is insufficient on AArch64.
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("dsb ish", "isb", options(nostack));
        }
        COMPLETED[index].store(requested, Ordering::Release);
    }
}

/// A process controller holds SIGNAL authority; VM_CONTROL can synchronize only
/// the calling process. The barrier also synchronizes AArch64 instruction context.
/// Cover all online CPUs, including CPUs between process switches.
pub fn synchronize() -> Result<(), Error> {
    let deadline = crate::time::now_ns().saturating_add(5_000_000_000);
    let serial = loop {
        if let Some(lock) = SERIAL.try_lock() {
            break lock;
        }
        progress(deadline)?;
    };
    let generation = GENERATION
        .try_update(Ordering::AcqRel, Ordering::Acquire, |g| g.checked_add(1))
        .map_err(|_| Error::NoResources)?
        + 1;
    let online = crate::smp::online() as usize;
    let this = crate::cpu::index() as usize;
    fence(Ordering::SeqCst);
    for cpu in 0..online {
        REQUESTED[cpu].store(generation, Ordering::Release);
        if cpu != this {
            crate::platform::ipi::reschedule(cpu as u32);
        }
    }
    // Generations are published in order, and each CPU's acknowledgement only grows, so a later one covers this.
    // Waiting needs no lock, and must hold none: progress() lets other threads run here.
    drop(serial);
    acknowledge();
    while (0..online).any(|cpu| COMPLETED[cpu].load(Ordering::Acquire) < generation) {
        progress(deadline)?;
    }
    fence(Ordering::SeqCst);
    Ok(())
}

fn progress(deadline: u64) -> Result<(), Error> {
    if crate::time::now_ns() >= deadline {
        return Err(Error::TimedOut);
    }
    if crate::sched::current().killed() {
        return Err(Error::PeerClosed);
    }
    // Contending callers must service the current owner's IPI. Do not hold a
    // spin lock with interrupts disabled while another CPU waits for our ACK.
    crate::arch::preemption_window();
    core::hint::spin_loop();
    Ok(())
}
