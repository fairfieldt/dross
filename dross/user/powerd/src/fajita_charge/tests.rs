// SPDX-License-Identifier: GPL-2.0-or-later
//! The owner against a simulated PMI8998 (FCC response, the watchdog's bark, pet and bite) and a
//! simulated TI gauge. Register baseline: driver/fajita-charger's tests (the 6T at 3 %, 3624 mV,
//! fast phase, SDP at 500 mA).
extern crate std;
use super::*;
use core::cell::Cell;
use pmi8998_battery::regs;
use std::{collections::HashMap, rc::Rc, string::String, vec::Vec};

struct Pmic {
    map: HashMap<u16, u8>,
    writes: Vec<(u16, u8)>,
    clock: Rc<Cell<u64>>,
    armed_at: Option<u64>,
    bitten: bool,
    plugged: bool,
    /// Reads left that show a load burst: the battery helping a saturated 500 mA port.
    burst: u32,
}
impl Pmic {
    fn new(clock: Rc<Cell<u64>>) -> Self {
        let mut map = HashMap::new();
        for (a, v) in [
            (0x102, 1), (0x103, 2), (0x104, 0x51), (0x105, 0x15),
            (0x4005, 0x10), (0x4009, 7), (0x400a, 7), (0x4010, 2), (0x4046, 128), (0x4105, 0x11),
            (0x4150, 0xa8), (0x4151, 4), (0x41a0, 0x60), (0x41a1, 0x74),
            (0x1006, 2), (0x100b, 0x94), (0x100c, 4), (0x100d, 0xf0), (0x1060, 10), (0x1070, 0x73), (0x1090, 31),
            (0x1092, 40), (0x1307, 1), (0x1308, 1), (0x130e, 0x71), (0x1310, 0x10), (0x1370, 20), (0x1606, 2),
            (0x1607, 20), (0x160b, 0x91), (0x1653, 0x0f), (regs::WDOG_STATUS, 1),
        ] {
            map.insert(a, v);
        }
        Self { map, writes: Vec::new(), clock, armed_at: None, bitten: false, plugged: true, burst: 0 }
    }
    fn get(&self, a: u16) -> u8 {
        self.map.get(&a).copied().unwrap_or(0)
    }
    fn charging(&self) -> bool {
        self.plugged && !self.bitten && self.get(0x1061) != 0
    }
    /// The hardware's own state at this instant: watchdog status, bite, current.
    fn settle(&mut self) {
        let now = self.clock.get();
        let mut status = 1;
        if let Some(at) = self.armed_at {
            let age = now - at;
            status = u8::from(age < 16_000);
            if age >= 24_000 {
                self.bitten = true;
            }
        }
        let on = self.charging();
        let fcc = self.get(0x1061);
        self.map.insert(regs::WDOG_STATUS, status);
        self.map.insert(regs::BATTERY_CHARGER_STATUS_4, if on { fcc } else { 0 });
        // +40 mA into the pack while charging; about -104 mA out of it during a load burst.
        let raw: i16 = if self.burst > 0 { 218 } else if on { -84 } else { 0 };
        let [lo, hi] = raw.to_le_bytes();
        self.map.insert(regs::BATT_INFO_IBATT_LSB, lo);
        self.map.insert(regs::BATT_INFO_IBATT_MSB, hi);
        // Charging disabled by a bite: path enable clear, phase "disabled".
        if self.bitten {
            self.map.insert(0x1006, 7);
            self.map.insert(0x100b, 0x94 & !1);
        }
        if !self.plugged {
            for a in [0x1307, 0x1308, 0x130e, 0x1310, 0x160b] {
                self.map.insert(a, 0);
            }
        }
    }
    fn plug(&mut self, on: bool) {
        self.plugged = on;
        if on {
            for (a, v) in [(0x1307, 1), (0x1308, 1), (0x130e, 0x71), (0x1310, 0x10), (0x160b, 0x91), (0x1006, 2), (0x100b, 0x94)] {
                self.map.insert(a, v);
            }
            self.bitten = false;
        }
    }
}
impl Access for Pmic {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        if address == regs::BATT_INFO_IBATT_MSB && self.burst > 0 {
            self.burst -= 1;
        }
        self.settle();
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.get(address + i as u16);
        }
        Ok(())
    }
    fn write(&mut self, address: u16, data: &[u8]) -> Result<(), ()> {
        let [v] = data else { return Err(()) };
        // What spmid would refuse never reaches the simulated bus.
        if !qcom_pmic::policy::battery_value_allowed(address, *v) {
            return Err(());
        }
        self.writes.push((address, *v));
        let now = self.clock.get();
        match address {
            0x1643 => {
                if self.armed_at.is_some() && !self.bitten {
                    self.armed_at = Some(now);
                }
            }
            0x1651 => {
                self.armed_at = (*v == 1).then_some(now);
                self.map.insert(address, *v);
                if *v == 0 {
                    self.bitten = false;
                    self.map.insert(0x1006, 2);
                    self.map.insert(0x100b, 0x94);
                }
            }
            _ => {
                self.map.insert(address, *v);
            }
        }
        self.settle();
        Ok(())
    }
}

struct Sim {
    clock: Rc<Cell<u64>>,
    /// Shared view of whether the simulated charger is delivering current, for the TI reading.
    on: Rc<Cell<bool>>,
    stored: u16,
    fail: u32,
    /// Samples left that read an impossible +130 mA.
    spike: u32,
    log: Vec<String>,
}
impl Env for Sim {
    fn gauge(&mut self, op: u64) -> Result<u64, Error> {
        if self.fail > 0 {
            self.fail -= 1;
            return Err(Error::NoResources);
        }
        Ok(match op {
            SAMPLE => {
                let mut ma: i16 = if self.on.get() { 45 } else { 2 };
                if self.spike > 0 {
                    self.spike -= 1;
                    ma = 130;
                }
                3624 | (300u64 << 16) | (u64::from(ma as u16) << 32) | (3u64 << 48)
            }
            STATUS => 0x2090 | (8 << 16),
            CAPACITY => u64::from(self.stored) | (3400 << 16),
            THERMOMETRY => 0x25f8 | (3031 << 16) | (3031 << 32),
            _ => return Err(Error::InvalidArgs),
        })
    }
    fn now_ms(&self) -> u64 {
        self.clock.get()
    }
    fn log(&mut self, line: fmt::Arguments) {
        self.log.push(std::format!("{line}"));
    }
}

fn owner() -> Owner<Pmic, Sim> {
    let clock = Rc::new(Cell::new(1_000));
    let sim = Sim { clock: clock.clone(), on: Rc::new(Cell::new(false)), stored: 100, fail: 0, spike: 0, log: Vec::new() };
    Owner::new(Pmic::new(clock), sim)
}
/// Run the owner for `ms`, polling as powerd's loop does.
fn run(o: &mut Owner<Pmic, Sim>, ms: u64) {
    let end = o.env.clock.get() + ms;
    while o.env.clock.get() < end {
        let on = o.pmic.charging();
        o.env.on.set(on);
        o.poll();
        let next = o.next_ms().max(o.env.clock.get() + 50);
        o.env.clock.set(next.min(end));
    }
}
fn logged(o: &Owner<Pmic, Sim>, text: &str) -> usize {
    o.env.log.iter().filter(|l| l.contains(text)).count()
}

#[test]
fn a_clean_start_opens_bounded_windows_that_pet_stop_rest_and_open_again() {
    let mut o = owner();
    run(&mut o, 5_000);
    assert_eq!(o.phase(), Phase::Idle);
    assert!(o.pmic.writes.is_empty(), "nothing written before the settled baseline");
    run(&mut o, 20_000);
    assert_eq!(o.phase(), Phase::Active, "{:#?}", o.env.log);
    run(&mut o, 60_000);
    assert_eq!(o.phase(), Phase::Active, "{:#?}", o.env.log);
    assert!(o.pmic.writes.iter().filter(|w| **w == (0x1643, 1)).count() >= 2, "periodic check-ins");
    assert_eq!(o.pmic.get(0x1061), 2, "the window holds 50 mA after the first paired inflow");
    run(&mut o, 240_000);
    assert_eq!(logged(&o, "native charge stopped"), 1, "{:#?}", o.env.log);
    assert!(matches!(o.phase(), Phase::Idle | Phase::Active));
    run(&mut o, 60_000);
    assert_eq!(logged(&o, "native charge started"), 2, "a second window after the rest");
    assert!(!o.pmic.bitten, "check-ins kept the watchdog from biting");
    // Only the owner's values on spmid's four registers.
    assert!(o.pmic.writes.iter().all(|&(a, v)| qcom_pmic::policy::battery_value_allowed(a, v)));
}

#[test]
fn one_failed_gauge_read_skips_a_step_and_two_end_the_window_ordinarily() {
    let mut o = owner();
    run(&mut o, 30_000);
    assert_eq!(o.phase(), Phase::Active);
    o.env.fail = 1;
    run(&mut o, 2_000);
    assert_eq!(o.phase(), Phase::Active, "{:#?}", o.env.log);
    o.env.fail = 4;
    run(&mut o, 2_000);
    assert_eq!(o.phase(), Phase::Stopping, "{:#?}", o.env.log);
    assert_eq!(o.pmic.get(0x1061), 0);
    run(&mut o, 80_000);
    assert_eq!(logged(&o, "native charge started"), 2, "an ordinary end may open again: {:#?}", o.env.log);
}

#[test]
fn an_earlier_runs_window_is_unwound_before_anything_else() {
    let mut o = owner();
    o.pmic.write(0x1653, &[0x83]).unwrap();
    o.pmic.write(0x1651, &[1]).unwrap();
    o.pmic.write(0x1061, &[2]).unwrap();
    o.pmic.writes.clear();
    run(&mut o, 500);
    assert_eq!(o.phase(), Phase::Unwinding);
    assert_eq!(o.pmic.writes, [(0x1061, 0)]);
    run(&mut o, 10_000);
    assert_eq!(o.phase(), Phase::Idle, "{:#?}", o.env.log);
    assert_eq!(o.pmic.writes, [(0x1061, 0), (0x1651, 0), (0x1653, 0x0f)]);
}

#[test]
fn a_protection_end_rests_and_rechecks_and_never_reopens_on_a_standing_fault() {
    let mut o = owner();
    run(&mut o, 30_000);
    assert_eq!(o.phase(), Phase::Active);
    // A charger error bit: the window ends, and the baseline refuses while it stands.
    o.pmic.map.insert(0x100d, 0xff);
    run(&mut o, 120_000);
    assert_eq!(logged(&o, "admission ended: Protection"), 1, "{:#?}", o.env.log);
    assert_eq!(o.phase(), Phase::Idle);
    assert_eq!(o.pmic.get(0x1061), 0);
    assert_eq!(logged(&o, "native charge started"), 1);
    // Cleared: a new window after the clean baseline, no cable reconnect needed.
    o.pmic.map.insert(0x100d, 0xf0);
    run(&mut o, 60_000);
    assert_eq!(logged(&o, "native charge started"), 2, "{:#?}", o.env.log);
}

#[test]
fn a_single_out_of_range_current_rests_but_three_in_a_row_close_until_a_reconnect() {
    let mut o = owner();
    for window in 1..=3 {
        run(&mut o, 60_000);
        assert_eq!(o.phase(), Phase::Active, "window {window}: {:#?}", o.env.log);
        // One impossible TI sample, above the 95 mA bound with 50 mA requested.
        o.env.spike = 2; // the poll's sample and the step's own
        run(&mut o, 1_000);
        assert_eq!(o.phase(), Phase::Stopping, "window {window}: {:#?}", o.env.log);
        run(&mut o, 10_000);
        let want = if window < 3 { Phase::Idle } else { Phase::Closed };
        assert_eq!(o.phase(), want, "window {window}: {:#?}", o.env.log);
    }
    assert_eq!(o.pmic.get(0x1061), 0);
    assert_eq!((o.pmic.get(0x1651), o.pmic.get(0x1653)), (0, 0x0f), "watchdog restored even when closing");
    run(&mut o, 120_000);
    assert_eq!(logged(&o, "native charge started"), 3);
    o.pmic.plug(false);
    run(&mut o, 5_000);
    o.pmic.plug(true);
    run(&mut o, 60_000);
    assert_eq!(logged(&o, "reopened after a cable reconnect"), 1, "{:#?}", o.env.log);
    assert_eq!(logged(&o, "native charge started"), 4);
}

#[test]
fn quiesce_takes_a_running_window_to_zero_and_leaves_the_watchdog_armed() {
    let mut o = owner();
    run(&mut o, 30_000);
    assert_eq!(o.phase(), Phase::Active);
    o.quiesce();
    assert_eq!(o.pmic.get(0x1061), 0);
    assert_eq!((o.pmic.get(0x1651), o.pmic.get(0x1653)), (1, 0x83));
}

#[test]
fn a_load_burst_discharge_does_not_end_a_window() {
    let mut o = owner();
    run(&mut o, 30_000);
    assert_eq!(o.phase(), Phase::Active);
    // The PMIC's instantaneous reading out of the pack for a few reads (ram-4-diag: -104 mA).
    o.pmic.burst = 6;
    run(&mut o, 3_000);
    assert_eq!(o.phase(), Phase::Active, "{:#?}", o.env.log);
    run(&mut o, 30_000);
    assert_eq!(logged(&o, "guard ended"), 0, "{:#?}", o.env.log);
}
