//! Local APICs in x2APIC mode where available, otherwise MMIO xAPIC (Deck LCD),
//! the I/O APICs (all inputs masked until a driver asks for one)
//! and the legacy 8259s (masked for good).

use acpi::madt::{Entry, Madt};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use x86_64::instructions::port::Port;

use crate::cpu::{rdmsr, rdtsc, wrmsr, Features};
use crate::firmware::Acpi;
use crate::interrupts::{APIC_ERROR, SPURIOUS, TIMER};
use crate::{println, time};

const IA32_APIC_BASE: u32 = 0x1b;
const APIC_ENABLE: u64 = 1 << 11;
const APIC_X2: u64 = 1 << 10;
const IA32_TSC_DEADLINE: u32 = 0x6e0;

const X2_ID: u32 = 0x802;
const X2_VERSION: u32 = 0x803;
const X2_TPR: u32 = 0x808;
const X2_EOI: u32 = 0x80b;
const X2_SVR: u32 = 0x80f;
const X2_ESR: u32 = 0x828;
const X2_ICR: u32 = 0x830;
const X2_LVT_TIMER: u32 = 0x832;
const X2_LVT_LINT0: u32 = 0x835;
const X2_LVT_LINT1: u32 = 0x836;
const X2_LVT_ERROR: u32 = 0x837;
const X2_TIMER_INITIAL: u32 = 0x838;
const X2_TIMER_CURRENT: u32 = 0x839;
const X2_TIMER_DIVIDE: u32 = 0x83e;

const LVT_MASKED: u64 = 1 << 16;
const LVT_NMI: u64 = 4 << 8;
const LVT_TIMER_TSC_DEADLINE: u64 = 2 << 17;

pub const ICR_INIT: u64 = 5 << 8 | 1 << 14;
pub const ICR_STARTUP: u64 = 6 << 8 | 1 << 14;
#[cfg(feature = "audit-test")]
pub const ICR_NMI: u64 = 4 << 8 | 1 << 14;

static USE_DEADLINE: AtomicBool = AtomicBool::new(false);
static USE_X2: AtomicBool = AtomicBool::new(false);
static LOCAL_MMIO: AtomicU64 = AtomicU64::new(0);
/// APIC timer counts (divide by 16) per 2^32 TSC ticks, for one-shot mode.
static COUNTS_PER_TSC: AtomicU64 = AtomicU64::new(0);

/// Whether the local APICs run in x2APIC mode (32-bit IDs).
pub fn x2apic() -> bool {
    USE_X2.load(Ordering::Relaxed)
}

pub fn id() -> u32 {
    let id = read(X2_ID) as u32;
    if USE_X2.load(Ordering::Relaxed) { id } else { id >> 24 }
}

fn mmio(reg: u32) -> *mut u32 {
    assert!((0x800..=0x83f).contains(&reg));
    (LOCAL_MMIO.load(Ordering::Relaxed) + ((reg - 0x800) * 16) as u64) as *mut u32
}

fn read(reg: u32) -> u64 {
    if USE_X2.load(Ordering::Relaxed) { rdmsr(reg) }
    // SAFETY: the local APIC is mapped UC before first use; registers are 32-bit in xAPIC mode.
    else { unsafe { mmio(reg).read_volatile() as u64 } }
}

fn write(reg: u32, value: u64) {
    // SAFETY: this CPU owns its local APIC, through MSRs or the UC register page.
    unsafe {
        if USE_X2.load(Ordering::Relaxed) { wrmsr(reg, value); }
        else { mmio(reg).write_volatile(value as u32); }
    }
}

pub fn eoi() {
    write(X2_EOI, 0);
}

const X2_ISR: u32 = 0x810;

/// Whether `vector` is in service here: this CPU's local APIC accepted it as an interrupt. CPU exceptions
/// never set an ISR bit.
pub fn in_service(vector: u8) -> bool {
    // An exception can come before this CPU's APIC is on (or its registers mapped); nothing is in service then.
    let base = rdmsr(IA32_APIC_BASE);
    let x2 = USE_X2.load(Ordering::Relaxed);
    if base & APIC_ENABLE == 0 || x2 && base & APIC_X2 == 0 || !x2 && LOCAL_MMIO.load(Ordering::Relaxed) == 0 {
        return false;
    }
    read(X2_ISR + vector as u32 / 32) & 1 << (vector % 32) != 0
}

pub fn error_status() -> u32 {
    write(X2_ESR, 0);
    read(X2_ESR) as u32
}

/// `icr`: delivery mode and vector bits of the ICR's low half.
pub fn send_ipi(apic_id: u32, icr: u64) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if USE_X2.load(Ordering::Relaxed) {
            // SAFETY: x2APIC ICR, one write sends.
            unsafe { wrmsr(X2_ICR, (apic_id as u64) << 32 | icr) };
        } else {
            assert!(apic_id <= 255 && icr <= u32::MAX as u64, "xAPIC IPI destination/control");
            let wait_idle = || {
                let end = rdtsc() + time::tick_hz() / 10;
                while read(X2_ICR) & (1 << 12) != 0 {
                    assert!(rdtsc() < end, "xAPIC ICR delivery timed out");
                    core::hint::spin_loop();
                }
            };
            wait_idle();
            // The high/low pair must not be interrupted by another IPI sender on this CPU.
            unsafe { mmio(X2_ICR).add(4).write_volatile(apic_id << 24); }
            write(X2_ICR, icr);
            wait_idle();
        }
    });
}

/// Local APIC on, spurious vector set, LINT0 masked, LINT1 as NMI (as the MADT has it on the Mac Pro),
/// errors to `APIC_ERROR`, timer masked.
pub fn init_local() {
    let base = rdmsr(IA32_APIC_BASE);
    // SAFETY: xAPIC enable then x2APIC (the order the SDM requires), then software enable, then the local vector
    // table: while software-disabled (as an AP is after INIT) the APIC keeps every LVT entry masked and ignores
    // writes that unmask one, so a timer set up before the enable never fires.
    unsafe {
        wrmsr(IA32_APIC_BASE, base | APIC_ENABLE);
        if USE_X2.load(Ordering::Relaxed) {
            wrmsr(IA32_APIC_BASE, base | APIC_ENABLE | APIC_X2);
        } else {
            assert_eq!(base & APIC_X2, 0, "firmware x2APIC without CPU support");
        }
        write(X2_SVR, 1 << 8 | SPURIOUS as u64);
        write(X2_TPR, 0);
        write(X2_TIMER_DIVIDE, 0b0011);
        let mode = if USE_DEADLINE.load(Ordering::Relaxed) { LVT_TIMER_TSC_DEADLINE } else { 0 };
        write(X2_LVT_TIMER, mode | TIMER as u64);
        write(X2_LVT_LINT0, LVT_MASKED);
        write(X2_LVT_LINT1, LVT_NMI);
        write(X2_LVT_ERROR, APIC_ERROR as u64);
        write(X2_ESR, 0);
    }
}

fn ioapic_mask_all(base: u64) -> u32 {
    let regs = crate::mem::map_mmio(base, 0x20);
    let sel = regs as *mut u32;
    let win = (regs + 0x10) as *mut u32;
    // SAFETY: the I/O APIC's index/data window, just mapped.
    unsafe {
        sel.write_volatile(1);
        let entries = (win.read_volatile() >> 16 & 0xff) + 1;
        for i in 0..entries {
            sel.write_volatile(0x10 + 2 * i);
            win.write_volatile(1 << 16);
        }
        entries
    }
}

pub fn init(acpi: &Acpi) {
    USE_X2.store(Features::detect().x2apic, Ordering::Relaxed);
    if !USE_X2.load(Ordering::Relaxed) {
        let base = rdmsr(IA32_APIC_BASE) & 0x000f_ffff_ffff_f000;
        assert_ne!(base, 0, "no local APIC address");
        LOCAL_MMIO.store(crate::mem::map_mmio(base, 4096), Ordering::Relaxed);
    }
    let madt = Madt::parse(&acpi.madt).unwrap();
    if madt.flags & 1 != 0 {
        // SAFETY: the 8259 data ports: mask every line.
        unsafe {
            Port::<u8>::new(0x21).write(0xff);
            Port::<u8>::new(0xa1).write(0xff);
        }
    }
    for e in madt.entries().flatten() {
        if let Entry::IoApic { id, address, gsi_base } = e {
            let n = ioapic_mask_all(address as u64);
            println!("apic: ioapic {} at {:#x}, gsi {}-{}, all masked", id, address, gsi_base, gsi_base + n - 1);
        }
    }
    // x2APIC on first (the timer registers are MSRs), then the timer mode, then the final LVT.
    init_local();
    timer_calibrate();
    init_local();
    println!(
        "apic: cpu0 {} id {}, version {:#x}, timer {}",
        if USE_X2.load(Ordering::Relaxed) { "x2apic" } else { "xapic" },
        id(),
        read(X2_VERSION) & 0xff,
        if USE_DEADLINE.load(Ordering::Relaxed) { "tsc deadline" } else { "one-shot" }
    );
}

/// Chooses the timer mode: TSC deadline where the CPU has it (the Mac Pro), otherwise one-shot counts,
/// calibrated against the TSC.
fn timer_calibrate() {
    if Features::detect().tsc_deadline {
        USE_DEADLINE.store(true, Ordering::Relaxed);
        return;
    }
    {
        write(X2_TIMER_DIVIDE, 0b0011);
        write(X2_LVT_TIMER, LVT_MASKED | TIMER as u64);
        let t0 = rdtsc();
        write(X2_TIMER_INITIAL, u32::MAX as u64);
        time::delay_us(10_000);
        let counted = u32::MAX as u64 - read(X2_TIMER_CURRENT);
        let ticks = rdtsc() - t0;
        write(X2_TIMER_INITIAL, 0);
        COUNTS_PER_TSC.store(((counted as u128) << 32) as u64 / ticks.max(1) as u64, Ordering::Relaxed);
    }
}

/// Timer interrupts taken by each CPU.
pub static TIMER_IRQS: [AtomicU64; crate::cpu::MAX_CPUS] = [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];

/// Arms this CPU's timer 1 ms ahead and halts until it fires: microseconds it took, or None after 100 ms.
pub fn timer_selftest() -> Option<u64> {
    let me = crate::cpu::index() as usize;
    let c0 = TIMER_IRQS[me].load(Ordering::Relaxed);
    let t0 = rdtsc();
    let hz = time::tick_hz();
    timer_arm(t0 + hz / 1000);
    // Spin with interrupts on (halting would hang this CPU if the timer is broken).
    x86_64::instructions::interrupts::enable();
    while TIMER_IRQS[me].load(Ordering::Relaxed) == c0 && rdtsc() - t0 < hz / 10 {
        core::hint::spin_loop();
    }
    x86_64::instructions::interrupts::disable();
    if TIMER_IRQS[me].load(Ordering::Relaxed) == c0 {
        timer_disarm();
        return None;
    }
    Some((rdtsc() - t0) * 1_000_000 / hz)
}

/// What each CPU's timer was last set to: u64::MAX for nothing, 0 if unknown. Each write is an uncached register
/// access (or a VM exit), and a forwarded system call's bounded wait would otherwise set and clear it every time.
static ARMED: [AtomicU64; crate::cpu::MAX_CPUS] = [const { AtomicU64::new(0) }; crate::cpu::MAX_CPUS];
fn armed() -> &'static AtomicU64 {
    &ARMED[crate::cpu::index() as usize]
}
/// The timer interrupt is here, which ends a one-shot timer.
pub fn timer_fired() {
    armed().store(u64::MAX, Ordering::Relaxed);
}

/// For the scheduler: makes sure the timer fires by TSC `deadline`. One already due earlier is left to fire, once: the
/// interrupt finds nothing due and asks for the next deadline, which costs less than keeping it exact at each switch.
pub fn timer_arm_by(deadline: u64) {
    let current = armed().load(Ordering::Relaxed);
    if current == 0 || current > deadline {
        timer_arm(deadline);
    }
}

/// Fires the timer interrupt at TSC `deadline` (or right away if it has passed).
pub fn timer_arm(deadline: u64) {
    if armed().swap(deadline, Ordering::Relaxed) == deadline {
        return;
    }
    if USE_DEADLINE.load(Ordering::Relaxed) {
        // SAFETY: the LVT is in deadline mode.
        unsafe { wrmsr(IA32_TSC_DEADLINE, deadline) };
        return;
    }
    let now = rdtsc();
    let ticks = deadline.saturating_sub(now) as u128;
    let counts = ((ticks * COUNTS_PER_TSC.load(Ordering::Relaxed) as u128) >> 32).clamp(1, u32::MAX as u128);
    write(X2_TIMER_INITIAL, counts as u64);
}

pub fn timer_disarm() {
    if armed().swap(u64::MAX, Ordering::Relaxed) == u64::MAX {
        return;
    }
    // SAFETY: zero stops either mode.
    unsafe {
        if USE_DEADLINE.load(Ordering::Relaxed) {
            wrmsr(IA32_TSC_DEADLINE, 0);
        } else {
            write(X2_TIMER_INITIAL, 0);
        }
    }
}
