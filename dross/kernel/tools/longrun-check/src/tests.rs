use crate::longrun::*;
use core::cell::RefCell;
use std::vec::Vec;

/// A TM5800's speeds as the model has them, fastest first: (MHz, mV, percent of the range). Illustrative, not the
/// VAIO's table (only the machine has that), with the speed XP reported there at 33%: 533 MHz at 1100 mV.
const SPEEDS: [(u32, u32, u32); 9] = [
    (867, 1300, 100),
    (800, 1250, 86),
    (733, 1225, 73),
    (667, 1200, 60),
    (600, 1150, 46),
    (533, 1100, 33),
    (433, 1000, 20),
    (367, 950, 9),
    (300, 900, 0),
];
const NOMINAL_HZ: u64 = 867_000_000;

/// The registers of a Crusoe with LongRun, as Linux's driver and Transmeta's utility use them. Reserved bits are kept
/// as written; a register the CPU lacks refuses (a general protection fault). The speed is the slowest in the
/// window at or above the load (one faster when leaning to performance), else the window's fastest.
struct Crusoe {
    ctrl: u64,
    flags: u64,
    readout: u64,
    /// The table interface (CPUID 0x80860001 EDX bit 3).
    table: bool,
    speeds: Vec<(u32, u32, u32)>,
    refuse_write: Option<u32>,
    /// The CPU holds no higher a top than this, whatever is written.
    clamp_high: Option<u64>,
    /// The CPU ignores the window: its speed stays where it is.
    stuck: Option<usize>,
    /// How much of the CPU the work wants, in percent of the range.
    load: u32,
    /// The time stamp counter runs at the speed's rate, not the nominal one.
    follows_clock: bool,
    writes: Vec<(u32, u64)>,
}

impl Crusoe {
    fn new() -> Self {
        Crusoe {
            // Reserved bits set in both halves of both registers, to see them kept.
            ctrl: 0x8000_1200 << 32 | 100 << 32 | 0x0003_4500,
            flags: 0x0000_00f0,
            readout: (SPEEDS.len() as u64 - 1) << 32 | 4,
            table: true,
            speeds: SPEEDS.to_vec(),
            refuse_write: None,
            clamp_high: None,
            stuck: None,
            load: 50,
            follows_clock: false,
            writes: Vec::new(),
        }
    }
    fn level(&self) -> usize {
        if let Some(level) = self.stuck {
            return level;
        }
        let (low, high) = ((self.ctrl & 0x7f) as u32, (self.ctrl >> 32 & 0x7f) as u32);
        let inside: Vec<usize> = (0..self.speeds.len()).filter(|&i| (low..=high).contains(&self.speeds[i].2)).collect();
        let Some(&fastest) = inside.first() else {
            // A window between two speeds: the one just above its low bound.
            return (0..self.speeds.len()).rev().find(|&i| self.speeds[i].2 >= low).unwrap_or(0);
        };
        let chosen = inside.iter().rev().copied().find(|&i| self.speeds[i].2 >= self.load).unwrap_or(fastest);
        if self.flags & 1 != 0 && chosen > fastest { chosen - 1 } else { chosen }
    }
    fn counter_hz(&self) -> u64 {
        if self.follows_clock { self.speeds[self.level()].0 as u64 * 1_000_000 } else { NOMINAL_HZ }
    }
}

struct Model<'a>(&'a RefCell<Crusoe>);

impl Registers for Model<'_> {
    fn read(&mut self, msr: u32) -> Option<u64> {
        let cpu = self.0.borrow();
        let selected = cpu.speeds.get((cpu.readout & 0xffff_ffff) as usize).copied();
        match msr {
            CTRL => Some(cpu.ctrl),
            FLAGS => Some(cpu.flags),
            READOUT if cpu.table => Some(cpu.readout),
            LEVEL_PERCENT if cpu.table => selected.map(|s| s.2 as u64),
            LEVEL_VOLT_MHZ if cpu.table => selected.map(|s| (s.1 as u64) << 32 | s.0 as u64),
            _ => None,
        }
    }
    fn write(&mut self, msr: u32, value: u64) -> bool {
        let mut cpu = self.0.borrow_mut();
        cpu.writes.push((msr, value));
        if cpu.refuse_write == Some(msr) {
            return false;
        }
        match msr {
            CTRL => {
                let high = (value >> 32 & 0x7f).min(cpu.clamp_high.unwrap_or(127));
                cpu.ctrl = value & !(0x7f << 32) | high << 32;
            }
            FLAGS => cpu.flags = value,
            READOUT if cpu.table && value & 0xffff_ffff <= value >> 32 => cpu.readout = value,
            _ => return false,
        }
        true
    }
    fn status(&mut self) -> Status {
        let cpu = self.0.borrow();
        let (mhz, millivolts, percent) = cpu.speeds[cpu.level()];
        Status { mhz, millivolts, percent }
    }
}

const WITH_TABLE: u32 = 1 << 1 | 1 << 3;
const WITHOUT_TABLE: u32 = 1 << 1;

#[test]
fn the_window_is_read_from_both_bounds_and_the_leaning_bit_alone() {
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().ctrl = 0x8000_1200 << 32 | 90 << 32 | 0x0003_4500 | 20;
    cpu.borrow_mut().flags = 0xf1;
    assert_eq!(window(&mut Model(&cpu)), Some(Window { low: 20, high: 90, performance: true }));
    cpu.borrow_mut().flags = 0xf0;
    assert_eq!(window(&mut Model(&cpu)), Some(Window { low: 20, high: 90, performance: false }));
    // Nothing here writes a bound past 100 or a window the wrong way round, so a CPU holding one isn't trusted.
    cpu.borrow_mut().ctrl = 101 << 32;
    assert_eq!(window(&mut Model(&cpu)), None);
    cpu.borrow_mut().ctrl = 40 << 32 | 60;
    assert_eq!(window(&mut Model(&cpu)), None);
    assert!(cpu.borrow().writes.is_empty(), "reading the window wrote something");
}

#[test]
fn set_writes_the_leaning_then_both_bounds_keeping_every_other_bit() {
    let cpu = RefCell::new(Crusoe::new());
    let wanted = Window { low: 0, high: 100, performance: true };
    assert_eq!(set(&mut Model(&cpu), wanted), Ok(wanted));
    let writes = cpu.borrow().writes.clone();
    assert_eq!(writes, [(FLAGS, 0xf1), (CTRL, 0x8000_1200 << 32 | 100 << 32 | 0x0003_4500)]);
    let economy = Window { low: 10, high: 60, performance: false };
    assert_eq!(set(&mut Model(&cpu), economy), Ok(economy));
    let writes = cpu.borrow().writes[2..].to_vec();
    assert_eq!(writes, [(FLAGS, 0xf0), (CTRL, 0x8000_1200 << 32 | 60 << 32 | 0x0003_4500 | 10)]);
}

#[test]
fn set_refuses_what_is_not_a_window_without_touching_the_cpu() {
    let cpu = RefCell::new(Crusoe::new());
    for invalid in [Window { low: 60, high: 40, performance: false }, Window { low: 0, high: 101, performance: true }] {
        assert_eq!(set(&mut Model(&cpu), invalid), Err(Refused::Invalid));
    }
    assert!(cpu.borrow().writes.is_empty());
}

#[test]
fn set_says_which_register_was_refused_and_what_the_cpu_held_instead() {
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().refuse_write = Some(FLAGS);
    assert_eq!(set(&mut Model(&cpu), Window::whole(false)), Err(Refused::Register(FLAGS)));
    // A refused leaning leaves the bounds alone.
    assert_eq!(cpu.borrow().writes.iter().filter(|(msr, _)| *msr == CTRL).count(), 0);
    cpu.borrow_mut().refuse_write = Some(CTRL);
    assert_eq!(set(&mut Model(&cpu), Window::whole(false)), Err(Refused::Register(CTRL)));
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().clamp_high = Some(80);
    assert_eq!(
        set(&mut Model(&cpu), Window::whole(true)),
        Err(Refused::Held(Some(Window { low: 0, high: 80, performance: true })))
    );
}

#[test]
fn the_table_is_read_fastest_first_and_the_selector_put_back() {
    let cpu = RefCell::new(Crusoe::new());
    let table = table(&mut Model(&cpu), WITH_TABLE).expect("a table");
    assert_eq!(table.count, SPEEDS.len());
    for (level, &(mhz, millivolts, percent)) in table.levels().iter().zip(SPEEDS.iter()) {
        assert_eq!(*level, Level { mhz, millivolts, percent });
    }
    assert_eq!((table.slowest().mhz, table.fastest().mhz), (300, 867));
    assert_eq!(cpu.borrow().readout, (SPEEDS.len() as u64 - 1) << 32 | 4, "the selector wasn't put back");
    // Only the selector was written, each time with the last level's index in its high half.
    assert!(cpu.borrow().writes.iter().all(|&(msr, value)| msr == READOUT && value >> 32 == SPEEDS.len() as u64 - 1));
    // Reading the table changed nothing the CPU runs at.
    assert_eq!(window(&mut Model(&cpu)), Some(Window { low: 0, high: 100, performance: false }));
}

#[test]
fn a_cpu_without_the_table_or_with_one_that_makes_no_sense_has_none() {
    let cpu = RefCell::new(Crusoe::new());
    assert_eq!(table(&mut Model(&cpu), WITHOUT_TABLE), None);
    assert!(cpu.borrow().writes.is_empty());
    let broken: [fn(&mut Crusoe); 2] = [
        // A speed of 0 MHz.
        |cpu: &mut Crusoe| cpu.speeds[3].0 = 0,
        // A speed faster than the one before it.
        |cpu: &mut Crusoe| cpu.speeds[5].0 = 900,
    ];
    for broken in broken {
        let cpu = RefCell::new(Crusoe::new());
        broken(&mut cpu.borrow_mut());
        assert_eq!(table(&mut Model(&cpu), WITH_TABLE), None);
        assert_eq!(cpu.borrow().readout, (SPEEDS.len() as u64 - 1) << 32 | 4, "the selector wasn't put back");
    }
    // More levels than the kernel keeps.
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().readout = (MAX_LEVELS as u64) << 32;
    assert_eq!(table(&mut Model(&cpu), WITH_TABLE), None);
    assert!(cpu.borrow().writes.is_empty());
}

#[test]
fn the_counter_is_measured_with_the_speed_held_at_each_end() {
    for with_table in [WITH_TABLE, WITHOUT_TABLE] {
        let cpu = RefCell::new(Crusoe::new());
        cpu.borrow_mut().flags = 0xf1;
        let found = window(&mut Model(&cpu)).unwrap();
        let table = table(&mut Model(&cpu), with_table);
        let counter = check_counter(&mut Model(&cpu), table.as_ref(), || cpu.borrow().counter_hz(), 1000);
        let Counter::Steady { slow, fast } = counter else { panic!("{counter:?}") };
        assert_eq!((slow.0, slow.1.mhz, fast.0, fast.1.mhz), (NOMINAL_HZ, 300, NOMINAL_HZ, 867));
        // Left at the top, then the whole range with the firmware's leaning.
        assert_eq!(window(&mut Model(&cpu)), Some(Window::pinned(100)));
        assert_eq!(boot_window(found, &counter), Window::whole(true));
        assert_eq!(set(&mut Model(&cpu), boot_window(found, &counter)), Ok(Window::whole(true)));
        // LongRun chooses again from the load (half the range: 667 MHz), one speed faster for the leaning.
        assert_eq!(Model(&cpu).status().mhz, 733);
    }
}

#[test]
fn a_counter_that_follows_the_clock_keeps_the_speed_at_the_top() {
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().follows_clock = true;
    let found = window(&mut Model(&cpu)).unwrap();
    let table = table(&mut Model(&cpu), WITH_TABLE);
    let counter = check_counter(&mut Model(&cpu), table.as_ref(), || cpu.borrow().counter_hz(), 1000);
    assert!(matches!(counter, Counter::FollowsClock { slow: (300_000_000, _), fast: (867_000_000, _) }), "{counter:?}");
    let held = boot_window(found, &counter);
    assert_eq!(held, Window::pinned(100));
    set(&mut Model(&cpu), held).unwrap();
    cpu.borrow_mut().load = 0;
    assert_eq!(Model(&cpu).status().mhz, 867, "an idle CPU left the top");
}

#[test]
fn a_speed_that_never_reaches_an_end_leaves_the_counter_unchecked() {
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().stuck = Some(5);
    let found = window(&mut Model(&cpu)).unwrap();
    let table = table(&mut Model(&cpu), WITH_TABLE);
    let mut measured = 0;
    let counter = check_counter(&mut Model(&cpu), table.as_ref(), || {
        measured += 1;
        NOMINAL_HZ
    }, 1000);
    assert!(matches!(counter, Counter::Unchecked { at: 0, status: Status { mhz: 533, millivolts: 1100, percent: 33 } }), "{counter:?}");
    assert_eq!(measured, 0, "measured a speed it never reached");
    assert_eq!(boot_window(found, &counter), Window::whole(false));
    // A refused window can't be held either.
    let cpu = RefCell::new(Crusoe::new());
    cpu.borrow_mut().refuse_write = Some(CTRL);
    let counter = check_counter(&mut Model(&cpu), None, || NOMINAL_HZ, 1000);
    assert!(matches!(counter, Counter::Unchecked { at: 0, .. }), "{counter:?}");
}

#[test]
fn two_rates_agree_within_a_part_in_200() {
    assert!(steady(867_000_000, 867_000_000));
    assert!(steady(867_000_000, 871_300_000));
    assert!(!steady(867_000_000, 871_400_000));
    assert!(steady(871_300_000, 867_000_000));
    assert!(!steady(300_000_000, 867_000_000));
    assert!(!steady(0, 0));
}

#[test]
fn residency_puts_each_span_at_its_speed_and_says_how_much_ran() {
    let mut r = Residency::new();
    // 1000 ticks in all: 900 at 367 MHz (50 running, 850 halted), 100 at 867 MHz (80 running, 20 halted).
    r.span(367, 50, false);
    r.span(367, 850, true);
    r.span(867, 80, false);
    r.span(867, 20, true);
    // A floor held for 100 ticks (powerd's hold), set twice; the rest of the time under the whole range.
    r.window(900, false, true);
    r.window(100, true, true);
    let mut line = std::string::String::new();
    r.report(&mut line, 1000);
    assert_eq!(line, "; at MHz: 867 10.0% (busy 8.0%), 367 90.0% (busy 5.0%); 1 changes; floor held 10.0%, 2 sets");
    // The next line starts empty but keeps the last speed: a look at another counts as a change.
    let mut line = std::string::String::new();
    r.span(533, 10, false);
    r.report(&mut line, 10);
    assert_eq!(line, "; at MHz: 533 100.0% (busy 100.0%); 1 changes; floor held 0.0%, 0 sets");
}

#[test]
fn residency_keeps_eight_speeds_apart_and_the_rest_together() {
    let mut r = Residency::new();
    for (n, mhz) in [300, 367, 433, 533, 600, 667, 733, 800, 867, 900].into_iter().enumerate() {
        r.span(mhz, 10 + n as u64, true);
    }
    let mut line = std::string::String::new();
    r.report(&mut line, 145);
    assert!(line.starts_with("; at MHz: 800 11.7% (busy 0.0%), 733 11.0% (busy 0.0%),"), "{line}");
    assert!(line.contains(", 300 6.8% (busy 0.0%), others 25.5%; 9 changes"), "{line}");
    // Nothing over no time divides by nothing.
    let mut line = std::string::String::new();
    Residency::new().report(&mut line, 0);
    assert_eq!(line, "; at MHz:; 0 changes; floor held 0.0%, 0 sets");
}
