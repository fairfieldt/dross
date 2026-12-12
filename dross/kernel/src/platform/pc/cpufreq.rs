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
use super::longrun::{self, Counter, Registers, Status, Table, Window};
use crate::cpu;
use core::fmt::Write;
use dross_abi::{Error, cpu_performance::State};
use spin::Mutex;

/// The CPU's own registers.
struct Cpu;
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

struct Owner {
    table: Option<Table>,
    window: Window,
    /// The counter follows the clock: the window stays at the top.
    held: bool,
}
static OWNER: Mutex<Option<Owner>> = Mutex::new(None);

/// Reads at most this many times for the speed to reach the end of the range it is held at.
const SETTLE_READS: u32 = 200_000;

/// Before the clock's calibration, with interrupts off: finds LongRun, checks the counter against it, and sets the
/// boot window. Nothing on a CPU without LongRun.
pub fn init() {
    if !cpu::Features::detect().longrun || cpu::cpuid(longrun::LEAF_MAX, 0).0 < longrun::LEAF_STATUS {
        return;
    }
    let (.., nominal, features) = cpu::cpuid(longrun::LEAF_FEATURES, 0);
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
    let now = r.status();
    match result {
        Ok(held) => {
            crate::println!("longrun: window {held} (was {}); {} MHz {} mV ({}%)", owner.window, now.mhz, now.millivolts, now.percent);
            owner.window = held;
            Ok(())
        }
        Err(refused) => {
            // What the CPU holds now is what READ says from here on.
            let held = longrun::window(r);
            crate::println!("longrun: window {window} refused ({refused:?}); the CPU holds {held:?}");
            if let Some(held) = held {
                owner.window = held;
            }
            Err(Error::Io)
        }
    }
}

/// For the vitals line: the speed now and the window.
pub fn vitals(out: &mut alloc::string::String) {
    let Some(owner) = OWNER.try_lock() else { return };
    if let Some(owner) = owner.as_ref() {
        let now = Cpu.status();
        let _ = write!(out, "; cpu {} MHz {} mV ({}%) in {}", now.mhz, now.millivolts, now.percent, owner.window);
    }
}
