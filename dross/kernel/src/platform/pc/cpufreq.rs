//! The CPU's performance window on a Transmeta CPU with LongRun (`longrun.rs`): what the kernel does with it at boot,
//! `CPU_PERFORMANCE`'s two operations (`dross_abi::cpu_performance`) and the vitals line's reading.
//!
//! The kernel holds the registers and powerd the policy. Model-specific registers can be reached only in ring 0 (no
//! bitmap opens one to a process, as the TSS's does a port), so a user-space owner would still need the kernel to
//! check every register and value it wrote, which is the whole of the protocol: three registers and a CPUID leaf.
//! The CPU's speed is also global to the machine and bears on the kernel's own clock (below). So, as ARCHITECTURE.md
//! 2.1 has CPU performance states, the kernel owns them, and gives one fixed operation to the holder of
//! `resource/cpu-performance`: set the window (bounds in percent and a leaning), checked, bounded (two register
//! writes), and safe at any value it accepts. powerd holds it and chooses by power source.
//!
//! At boot the kernel lets LongRun choose from the CPU's whole range, keeping the firmware's leaning, until powerd
//! says otherwise. First it measures the time stamp counter against the 8254 with LongRun held at its slowest speed
//! and at its fastest: Transmeta documents the counter as running at the nominal rate whatever LongRun does, but one
//! sibling of the VAIO calibrated it at two rates on two boots (vaio/HARDWARE.md). Should the two measurements
//! differ, the kernel's clock would run at the speed's pace, so LongRun stays at its fastest, where the clock is
//! then calibrated (`mod.rs`), and nothing may move the window.
//!
//! powerd holds the speed at the top while the machine is in use and lets it go after (user/powerd/src/
//! cpu_performance.rs), so the window changes with every burst of input: a change is counted for the vitals line,
//! not logged; a refusal is logged. The vitals line also says where the time went since the line before: at each
//! speed, and how much of it running, and the share of it under a window with a floor (`longrun::Residency`). The
//! idle loop looks at the speed each time it is about to halt (a CPUID; nothing here wakes the CPU). Since the look
//! before, the CPU halted (at the speed that look read) and then ran threads for what the scheduler counted
//! (`sched::busy_ticks`, at the speed read now): a wake switches from the halted idle thread straight to the woken
//! one (arch/i586/interrupts.rs), so the idle loop's own wake hook runs only once the threads are done.
use super::longrun::{self, Counter, Registers, Residency, Table, Window};
#[cfg(not(feature = "longrun-model"))]
use {super::longrun::Status, crate::cpu};
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, cpu_performance::State};
use spin::Mutex;

/// The CPU's own registers.
#[cfg(not(feature = "longrun-model"))]
struct Cpu;
#[cfg(not(feature = "longrun-model"))]
impl Registers for Cpu {
    fn read(&mut self, msr: u32) -> Option<u64> {
        cpu::try_rdmsr(msr)
    }
    fn write(&mut self, msr: u32, value: u64) -> bool {
        // SAFETY: `longrun` writes only LongRun's window and leaning, keeping each register's other bits as read and
        // with bounds of 0..=100, which any LongRun CPU takes, and the table's readout selector, which chooses what
        // the next reads describe.
        unsafe { cpu::try_wrmsr(msr, value) }
    }
    fn status(&mut self) -> Status {
        let (mhz, millivolts, percent, _) = cpu::cpuid(longrun::LEAF_STATUS, 0);
        Status { mhz, millivolts, percent }
    }
}

/// Whether the CPU has LongRun, and CPUID 0x80860001's nominal MHz (ECX) and features (EDX).
#[cfg(not(feature = "longrun-model"))]
fn found() -> Option<(u32, u32)> {
    if !cpu::Features::detect().longrun || cpu::cpuid(longrun::LEAF_MAX, 0).0 < longrun::LEAF_STATUS {
        return None;
    }
    let (.., nominal, features) = cpu::cpuid(longrun::LEAF_FEATURES, 0);
    Some((nominal, features))
}

#[cfg(feature = "longrun-model")]
use model::{Cpu, found};

/// `longrun-model`, for QEMU only: LongRun in software, with the C1MSX's five speeds (vaio/HARDWARE.md), so that
/// powerd's hold, the window, the vitals line's residency and cpu-speed-check run end to end without the machine.
/// Off on a CPU not under a hypervisor. Its speed moves a step every `STEP_NS` toward the window's floor when that is
/// above it, else toward the top over a step without a halt and toward the bottom over one with a halt: a shape to
/// exercise the code, not a claim about the Crusoe's own timing.
#[cfg(feature = "longrun-model")]
mod model {
    use super::longrun::{self, Registers, Status};
    use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    /// Fastest first: MHz, mV, percent of the range.
    const SPEEDS: [(u32, u32, u32); 5] = [(867, 1300, 100), (800, 1250, 86), (667, 1200, 60), (533, 1100, 33), (367, 950, 0)];
    const STEP_NS: u64 = 10_000_000;
    static CTRL: AtomicU64 = AtomicU64::new(100 << 32);
    static FLAGS: AtomicU64 = AtomicU64::new(1);
    static READOUT: AtomicU64 = AtomicU64::new(4 << 32);
    /// Index into SPEEDS; when it was last moved; the idle loop's halts so far, and at that move.
    static LEVEL: AtomicUsize = AtomicUsize::new(0);
    static MOVED: AtomicU64 = AtomicU64::new(0);
    static ENTERED: AtomicU64 = AtomicU64::new(0);
    static ENTERED_AT_MOVE: AtomicU64 = AtomicU64::new(0);

    pub fn found() -> Option<(u32, u32)> {
        if !crate::cpu::Features::detect().hypervisor {
            crate::println!("longrun-model: not under a hypervisor; off");
            return None;
        }
        crate::println!("longrun-model: LongRun in software, the C1MSX's five speeds");
        Some((867, 1 << 1 | 1 << 3))
    }

    /// The idle loop is about to halt.
    pub fn entered() {
        settle();
        ENTERED.fetch_add(1, Ordering::Relaxed);
    }

    /// The speed's steps since it last moved, from the window and what the CPU did: it ran throughout if the idle loop
    /// didn't halt in between, else it halted.
    fn settle() {
        let now = crate::time::now_ns();
        let steps = now.saturating_sub(MOVED.load(Ordering::Relaxed)) / STEP_NS;
        if steps == 0 {
            return;
        }
        MOVED.store(now, Ordering::Relaxed);
        let entered = ENTERED.load(Ordering::Relaxed);
        let halted = ENTERED_AT_MOVE.swap(entered, Ordering::Relaxed) != entered;
        let ctrl = CTRL.load(Ordering::Relaxed);
        let (low, high) = ((ctrl & 0x7f) as u32, (ctrl >> 32 & 0x7f) as u32);
        // Indices of the slowest speed at or above the floor and the fastest at or below the top.
        let floor = SPEEDS.iter().rposition(|s| s.2 >= low).unwrap_or(0);
        let ceiling = SPEEDS.iter().position(|s| s.2 <= high).unwrap_or(SPEEDS.len() - 1);
        let mut level = LEVEL.load(Ordering::Relaxed);
        for _ in 0..steps.min(SPEEDS.len() as u64) {
            level = if level > floor || !halted { level.saturating_sub(1) } else { level + 1 };
            level = level.clamp(ceiling, floor.max(ceiling));
        }
        LEVEL.store(level, Ordering::Relaxed);
    }

    pub struct Cpu;
    impl Registers for Cpu {
        fn read(&mut self, msr: u32) -> Option<u64> {
            let readout = READOUT.load(Ordering::Relaxed);
            let level = SPEEDS.get((readout & 0xff) as usize)?;
            match msr {
                longrun::CTRL => Some(CTRL.load(Ordering::Relaxed)),
                longrun::FLAGS => Some(FLAGS.load(Ordering::Relaxed)),
                longrun::READOUT => Some(readout),
                longrun::LEVEL_PERCENT => Some(level.2 as u64),
                longrun::LEVEL_VOLT_MHZ => Some((level.1 as u64) << 32 | level.0 as u64),
                _ => None,
            }
        }
        fn write(&mut self, msr: u32, value: u64) -> bool {
            settle();
            match msr {
                longrun::CTRL => CTRL.store(value, Ordering::Relaxed),
                longrun::FLAGS => FLAGS.store(value, Ordering::Relaxed),
                longrun::READOUT => READOUT.store(value, Ordering::Relaxed),
                _ => return false,
            }
            // A window that excludes the speed now moves it at once, as LongRun does.
            let ctrl = CTRL.load(Ordering::Relaxed);
            let (low, high) = ((ctrl & 0x7f) as u32, (ctrl >> 32 & 0x7f) as u32);
            let floor = SPEEDS.iter().rposition(|s| s.2 >= low).unwrap_or(0);
            let ceiling = SPEEDS.iter().position(|s| s.2 <= high).unwrap_or(SPEEDS.len() - 1);
            let level = LEVEL.load(Ordering::Relaxed).clamp(ceiling, floor.max(ceiling));
            LEVEL.store(level, Ordering::Relaxed);
            true
        }
        fn status(&mut self) -> Status {
            settle();
            let (mhz, millivolts, percent) = SPEEDS[LEVEL.load(Ordering::Relaxed)];
            Status { mhz, millivolts, percent }
        }
    }
}

struct Owner {
    table: Option<Table>,
    window: Window,
    /// The counter follows the clock: the window stays at the top.
    held: bool,
}
static OWNER: Mutex<Option<Owner>> = Mutex::new(None);

/// The residency since the last vitals line; at the last look its ticks, the scheduler's busy ticks and the speed;
/// the ticks of the last window change and of the line.
struct Looks {
    residency: Residency,
    looked: u64,
    busy: u64,
    mhz: u32,
    window_since: u64,
    floored: bool,
    reported: u64,
}
static LOOKS: Mutex<Looks> = Mutex::new(Looks {
    residency: Residency::new(),
    looked: 0,
    busy: 0,
    mhz: 0,
    window_since: 0,
    floored: false,
    reported: 0,
});
/// The kernel holds the window: the idle loop looks at the speed.
static PRESENT: AtomicBool = AtomicBool::new(false);

/// Reads at most this many times for the speed to reach the end of the range it is held at.
const SETTLE_READS: u32 = 200_000;

/// Before the clock's calibration, with interrupts off: finds LongRun, checks the counter against it, and sets the
/// boot window. Nothing on a CPU without LongRun.
pub fn init() {
    let Some((nominal, features)) = found() else { return };
    let r = &mut Cpu;
    let Some(found) = longrun::window(r) else {
        crate::println!("longrun: the CPU refused its window's registers; its speed stays as the firmware left it");
        return;
    };
    let table = longrun::table(r, features);
    match &table {
        Some(table) => {
            let mut speeds = alloc::string::String::new();
            for level in table.levels() {
                let _ = write!(speeds, " {} MHz {} mV {}%,", level.mhz, level.millivolts, level.percent);
            }
            crate::println!("longrun: {} speeds:{} nominal {nominal} MHz", table.count, speeds);
        }
        None => crate::println!("longrun: no table of speeds (nominal {nominal} MHz)"),
    }
    let counter = longrun::check_counter(r, table.as_ref(), crate::pit::measure, SETTLE_READS);
    match counter {
        Counter::Steady { slow, fast } | Counter::FollowsClock { slow, fast } => crate::println!(
            "longrun: the time stamp counter counts {} kHz at {} MHz and {} kHz at {} MHz{}",
            slow.0 / 1000,
            slow.1.mhz,
            fast.0 / 1000,
            fast.1.mhz,
            if matches!(counter, Counter::Steady { .. }) {
                ""
            } else {
                ": it follows the clock, so the speed stays at the top of the range"
            }
        ),
        Counter::Unchecked { at, status } => {
            crate::println!("longrun: the speed didn't hold at {at}% of the range ({status:?}); the counter is unchecked")
        }
    }
    let held = matches!(counter, Counter::FollowsClock { .. });
    let window = match longrun::set(r, longrun::boot_window(found, &counter)) {
        Ok(window) => window,
        Err(refused) => {
            crate::println!("longrun: the boot window was refused ({refused:?}); the CPU holds {:?}", longrun::window(r));
            return;
        }
    };
    let now = r.status();
    crate::println!(
        "longrun: the firmware's window was {found}; now {window}{}; {} MHz {} mV ({}%)",
        if held { ", held there" } else { "" },
        now.mhz, now.millivolts, now.percent
    );
    *OWNER.lock() = Some(Owner { table, window, held });
    let now = crate::platform::ticks();
    *LOOKS.lock() = Looks {
        residency: Residency::new(),
        looked: now,
        busy: crate::sched::busy_ticks(0),
        mhz: Cpu.status().mhz,
        window_since: now,
        floored: window.low > 0,
        reported: now,
    };
    PRESENT.store(true, Ordering::Release);
}

/// The idle loop is about to halt, interrupts off: the span since the last look, halted and then running. One CPU (the
/// 32-bit kernel starts no other). Nothing on a CPU without LongRun.
pub fn look() {
    if !PRESENT.load(Ordering::Acquire) {
        return;
    }
    let Some(mut looks) = LOOKS.try_lock() else { return };
    #[cfg(feature = "longrun-model")]
    model::entered();
    let now = crate::platform::ticks();
    let busy = crate::sched::busy_ticks(0);
    let mhz = Cpu.status().mhz;
    let span = now.saturating_sub(looks.looked);
    let ran = busy.saturating_sub(looks.busy).min(span);
    let halted_at = looks.mhz;
    looks.residency.span(halted_at, span - ran, true);
    looks.residency.span(mhz, ran, false);
    (looks.looked, looks.busy, looks.mhz) = (now, busy, mhz);
}

/// The window changed to `window` (or, with `set` false, the span up to a report).
fn window_span(window: Window, set: bool) {
    let Some(mut looks) = LOOKS.try_lock() else { return };
    let now = crate::platform::ticks();
    let (span, floored) = (now.saturating_sub(looks.window_since), looks.floored);
    looks.residency.window(span, floored, set);
    looks.window_since = now;
    looks.floored = window.low > 0;
}

/// `CPU_PERFORMANCE`'s READ.
pub fn state() -> Result<State, Error> {
    let owner = OWNER.lock();
    let owner = owner.as_ref().ok_or(Error::NotSupported)?;
    let now = Cpu.status();
    let window = owner.window;
    let (lowest, highest, levels) = owner.table.map_or((0, 0, 0), |t| (t.slowest().mhz, t.fastest().mhz, t.count as u32));
    Ok(State {
        mhz: now.mhz,
        millivolts: now.millivolts,
        percent: now.percent.min(100) as u8,
        low: window.low,
        high: window.high,
        performance: window.performance,
        lowest_mhz: lowest,
        highest_mhz: highest,
        levels,
    })
}

/// `CPU_PERFORMANCE`'s SET, operands checked (`dross_abi::cpu_performance::window`).
pub fn set(low: u8, high: u8, performance: bool) -> Result<(), Error> {
    let mut owner = OWNER.lock();
    let owner = owner.as_mut().ok_or(Error::NotSupported)?;
    if owner.held {
        return Err(Error::NotSupported);
    }
    let window = Window { low, high, performance };
    if window == owner.window {
        return Ok(());
    }
    let r = &mut Cpu;
    let result = longrun::set(r, window);
    match result {
        Ok(held) => {
            window_span(held, true);
            owner.window = held;
            Ok(())
        }
        Err(refused) => {
            // What the CPU holds now is what READ says from here on.
            let held = longrun::window(r);
            let now = r.status();
            crate::println!(
                "longrun: window {window} refused ({refused:?}); the CPU holds {held:?} at {} MHz {} mV ({}%)",
                now.mhz, now.millivolts, now.percent
            );
            if let Some(held) = held {
                window_span(held, true);
                owner.window = held;
            }
            Err(Error::Io)
        }
    }
}

/// For the vitals line, at `now` (ticks): the speed now and the window, then the residency since the line before.
pub fn vitals(out: &mut alloc::string::String, now: u64) {
    let Some(owner) = OWNER.try_lock() else { return };
    let Some(owner) = owner.as_ref() else { return };
    let status = Cpu.status();
    let _ = write!(out, "; cpu {} MHz {} mV ({}%) in {}", status.mhz, status.millivolts, status.percent, owner.window);
    window_span(owner.window, false);
    let Some(mut looks) = LOOKS.try_lock() else { return };
    let total = now.saturating_sub(looks.reported);
    looks.reported = now;
    looks.residency.report(out, total);
}

/// Firmware may have changed the window without changing the retained owner.
/// Use the normal checked register writer, not set()'s same-window fast path.
pub(super) fn resume_window() -> bool {
    let owner = OWNER.lock();
    owner.as_ref().is_none_or(|owner| longrun::set(&mut Cpu, owner.window) == Ok(owner.window))
}
