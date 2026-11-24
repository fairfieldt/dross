// SPDX-License-Identifier: GPL-2.0-or-later
//! The owner against a simulated PMI8998 (FCC response limited by the 500 mA input, termination,
//! the watchdog's bark, pet and bite) and a simulated TI gauge. Register baseline: the 6T on its
//! SDP at 500 mA, fast phase, OEM float and JEITA (driver/fajita-charger's tests).
extern crate std;
use super::*;
use core::cell::Cell;
use fajita_charger::normal::STEP_MA;
use pmi8998_battery::regs;
use std::{collections::HashMap, rc::Rc, string::String, vec::Vec};

/// The phone's own load, in battery-side mA; the rest of the input goes to the battery.
const LOAD_MA: i32 = 200;

struct Pmic {
    map: HashMap<u16, u8>,
    writes: Vec<(u16, u8)>,
    clock: Rc<Cell<u64>>,
    armed_at: Option<u64>,
    bitten: bool,
    plugged: bool,
    full: bool,
    /// Reads left that show a load burst: the battery helping a saturated port.
    burst: u32,
    /// A PMIC voltage offset from the TI's, for a disagreement.
    skew_mv: i32,
    /// What the TI gauge sees: the current delivered, kept up to date here.
    ti: Rc<Cell<i32>>,
    /// Which write clears a bite in this simulation: the watchdog reset (0x1640) or an input
    /// suspend and resume (0x1340); None: only a cable reconnect.
    clears: Option<u16>,
    suspended_once: bool,
    /// The charger keeps delivering whatever FCC says (a stop the hardware doesn't honour).
    stuck: bool,
}
fn current_raw(ma: i32) -> i16 {
    (-(ma as i64) * 1_000_000 / 488_281) as i16
}
impl Pmic {
    fn new(clock: Rc<Cell<u64>>, ti: Rc<Cell<i32>>) -> Self {
        let mut map = HashMap::new();
        for (a, v) in [
            (0x102, 1), (0x103, 2), (0x104, 0x51), (0x105, 0x15),
            (0x4005, 0x10), (0x4009, 7), (0x400a, 7), (0x4010, 2), (0x4046, 128), (0x4105, 0x11),
            (0x4150, 0xa8), (0x4151, 4),
            (0x1006, 2), (0x100b, 0x94), (0x100c, 4), (0x100d, 0xf0), (0x1060, 10), (0x1070, 0x73), (0x1090, 31),
            (0x1092, 40), (0x1307, 1), (0x1308, 1), (0x130e, 0x71), (0x1310, 0x10), (0x1370, 20), (0x1606, 2),
            (0x1607, 20), (0x160b, 0x91), (0x1653, 0x0f), (regs::WDOG_STATUS, 1),
            // Type-C 1.5 A advertised, the input limit in register mode, AICL on.
            (0x130b, 0x40), (0x1366, 0x03), (0x1380, 0x04),
        ] {
            map.insert(a, v);
        }
        let mut p = Self { map, writes: Vec::new(), clock, armed_at: None, bitten: false, plugged: true, full: false, burst: 0, skew_mv: 0, ti, clears: None, suspended_once: false, stuck: false };
        p.settle();
        p
    }
    fn get(&self, a: u16) -> u8 {
        self.map.get(&a).copied().unwrap_or(0)
    }
    /// Battery current the charger delivers now, in mA.
    fn delivering(&self) -> i32 {
        if self.stuck {
            return 300;
        }
        if !self.plugged || self.bitten || self.full {
            return 0;
        }
        // 5 V in at the input limit, about 3.7 V and 85 % out, less the phone's load.
        let available = self.get(0x1370) as i32 * 25 * 115 / 100 - LOAD_MA;
        (self.get(0x1061) as i32 * STEP_MA as i32).min(available.max(0))
    }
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
        let ma = self.delivering();
        self.ti.set(ma);
        self.map.insert(regs::WDOG_STATUS, status);
        self.map.insert(0x1607, self.get(0x1370));
        self.map.insert(regs::BATTERY_CHARGER_STATUS_4, if ma > 0 { self.get(0x1061).max(1) } else { 0 });
        let raw = if self.burst > 0 { current_raw(-104) } else { current_raw(ma) };
        let [lo, hi] = raw.to_le_bytes();
        self.map.insert(regs::BATT_INFO_IBATT_LSB, lo);
        self.map.insert(regs::BATT_INFO_IBATT_MSB, hi);
        // 3.7 V plus the skew, at 122.07 uV a step.
        let mv = 3700 + self.skew_mv;
        let [lo, hi] = ((mv as i64 * 1000 * 1000 / 122_070) as u16).to_le_bytes();
        self.map.insert(0x41a0, lo);
        self.map.insert(0x41a1, hi);
        let phase = if self.bitten { 7 } else if self.full { 5 } else { 2 };
        self.map.insert(0x1006, phase);
        self.map.insert(0x100b, if self.bitten { 0x94 & !1 } else { 0x94 });
        if !self.plugged {
            for a in [0x1307, 0x1308, 0x130e, 0x1310, 0x160b] {
                self.map.insert(a, 0);
            }
        }
    }
    fn plug(&mut self, on: bool) {
        self.plugged = on;
        if on {
            for (a, v) in [(0x1307, 1), (0x1308, 1), (0x130e, 0x71), (0x1310, 0x10), (0x160b, 0x91)] {
                self.map.insert(a, v);
            }
        }
        self.settle();
    }
}
impl Access for Pmic {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        self.settle();
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.get(address + i as u16);
        }
        // A burst lasts for this many reads of the current register.
        let covers = (address..address + out.len() as u16).contains(&regs::BATT_INFO_IBATT_MSB);
        if covers && self.burst > 0 {
            self.burst -= 1;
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
            0x1640 => {
                if self.clears == Some(0x1640) {
                    self.bitten = false;
                }
            }
            0x1340 => {
                self.map.insert(address, *v);
                if *v == 1 {
                    self.suspended_once = true;
                } else if self.suspended_once && self.clears == Some(0x1340) {
                    self.bitten = false;
                }
            }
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
    /// Shared view of what the simulated charger delivers, for the TI reading.
    ma: Rc<Cell<i32>>,
    stored: u16,
    fail: u32,
    decic: i16,
    mv: u16,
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
                let ma = self.ma.get() as i16 + 2;
                u64::from(self.mv) | (u64::from(self.decic as u16) << 16) | (u64::from(ma as u16) << 32) | (40u64 << 48)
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
    fn sleep_ms(&mut self, ms: u64) {
        self.clock.set(self.clock.get() + ms);
    }
    fn log(&mut self, line: fmt::Arguments) {
        self.log.push(std::format!("{line}"));
    }
}

fn owner() -> Owner<Pmic, Sim> {
    let clock = Rc::new(Cell::new(1_000));
    let ma = Rc::new(Cell::new(0));
    let sim = Sim { clock: clock.clone(), ma: ma.clone(), stored: 1000, fail: 0, decic: 300, mv: 3700, log: Vec::new() };
    Owner::new(Pmic::new(clock, ma), sim)
}
/// Run the owner for `ms`, polling as powerd's loop does.
fn run(o: &mut Owner<Pmic, Sim>, ms: u64) {
    let end = o.env.clock.get() + ms;
    while o.env.clock.get() < end {
        o.pmic.settle();
        o.poll();
        let next = o.next_ms().max(o.env.clock.get() + 50);
        o.env.clock.set(next.min(end));
    }
}
fn logged(o: &Owner<Pmic, Sim>, text: &str) -> usize {
    o.env.log.iter().filter(|l| l.contains(text)).count()
}
fn charging(o: &mut Owner<Pmic, Sim>) {
    run(o, 15_000);
    assert_eq!(o.phase(), Phase::Charging, "{:#?}", o.env.log);
}

#[test]
fn charging_starts_at_the_oems_current_with_the_input_limit_the_source_offers() {
    let mut o = owner();
    run(&mut o, 5_000);
    assert_eq!(o.phase(), Phase::Idle);
    assert!(o.pmic.writes.is_empty(), "nothing written before the settled baseline");
    run(&mut o, 10_000);
    assert_eq!(o.phase(), Phase::Charging, "{:#?}", o.env.log);
    assert_eq!(o.pmic.writes[..4], [(0x1653, 0x83), (0x1651, 1), (0x1370, 60), (0x1061, 78)], "watchdog armed before any current");
    assert_eq!(o.current_ma(), 1950);
    run(&mut o, 30 * 60_000);
    assert_eq!(o.phase(), Phase::Charging);
    assert!(o.pmic.delivering() > 1000, "the 1.5 A input gives the battery over 1 A");
    assert!(!o.pmic.bitten, "the watchdog was fed throughout");
    assert!(o.pmic.writes.iter().filter(|w| **w == (0x1643, 1)).count() > 100);
    assert!(logged(&o, "powerd: charging 1950 mA:") >= 29, "a report a minute: {:#?}", o.env.log);
    assert!(o.pmic.writes.iter().all(|&(a, v)| qcom_pmic::policy::battery_value_allowed(a, v)));
    assert!(o.pmic.writes.iter().all(|&(a, _)| matches!(a, 0x1061 | 0x1370 | 0x1643 | 0x1651 | 0x1653)));
}

#[test]
fn a_usb2_port_keeps_500_ma_and_aicl_off_leaves_the_input_limit_alone() {
    let mut o = owner();
    o.pmic.map.insert(0x130b, 0x80); // default USB power advertised
    charging(&mut o);
    assert_eq!(o.pmic.get(0x1370), 20);
    let mut o = owner();
    o.pmic.map.insert(0x1380, 0x00); // AICL off
    charging(&mut o);
    assert!(o.pmic.writes.iter().all(|&(a, _)| a != 0x1370), "{:?}", o.pmic.writes);
}

#[test]
fn the_current_follows_the_oems_temperature_regions() {
    let mut o = owner();
    o.env.decic = 140;
    charging(&mut o);
    assert_eq!(o.pmic.get(0x1061), 65, "pre-normal, 12-16 C: 1625 mA");
    o.env.decic = 200;
    run(&mut o, 2_000);
    assert_eq!(o.pmic.get(0x1061), 78, "normal, 16-45 C: 1950 mA");
    o.env.decic = 110;
    run(&mut o, 10_000);
    assert_eq!(logged(&o, "charging stopped (Temperature)"), 1, "below 12 C the OEM lowers what this owner doesn't");
}

#[test]
fn a_stop_puts_the_input_limit_back() {
    let mut o = owner();
    charging(&mut o);
    assert_eq!(o.pmic.get(0x1370), 60);
    o.pmic.plug(false);
    run(&mut o, 10_000);
    assert_eq!((o.pmic.get(0x1061), o.pmic.get(0x1651), o.pmic.get(0x1370)), (0, 0, 20), "{:#?}", o.env.log);
}

#[test]
fn termination_keeps_the_watchdog_fed_and_recharge_needs_no_restart() {
    let mut o = owner();
    charging(&mut o);
    run(&mut o, 60_000);
    o.pmic.full = true;
    run(&mut o, 10 * 60_000);
    assert_eq!(o.phase(), Phase::Charging);
    assert_eq!(logged(&o, "charge terminated (full)"), 1, "{:#?}", o.env.log);
    assert!(!o.pmic.bitten);
    o.pmic.full = false;
    run(&mut o, 60_000);
    assert_eq!(logged(&o, "recharging"), 1);
    assert_eq!(logged(&o, "charging started"), 1, "the PMIC recharges by itself; no new start");
}

#[test]
fn one_bad_sample_never_stops_charging() {
    let mut o = owner();
    charging(&mut o);
    for _ in 0..20 {
        o.env.fail = 1;
        run(&mut o, 2_000);
        o.pmic.burst = 1;
        run(&mut o, 2_000);
        o.env.decic = 460;
        run(&mut o, 400);
        o.env.decic = 300;
        run(&mut o, 2_000);
    }
    assert_eq!(o.phase(), Phase::Charging, "{:#?}", o.env.log);
    assert_eq!(logged(&o, "charging stopped"), 0);
}

#[test]
fn a_hot_pack_stops_charging_and_it_starts_again_once_back_in_range() {
    let mut o = owner();
    charging(&mut o);
    o.env.decic = 455;
    run(&mut o, 10_000);
    assert_eq!(logged(&o, "charging stopped (Temperature)"), 1, "{:#?}", o.env.log);
    run(&mut o, 60_000);
    assert_eq!(o.phase(), Phase::Idle, "no start while hot");
    assert_eq!((o.pmic.get(0x1061), o.pmic.get(0x1651), o.pmic.get(0x1653)), (0, 0, 0x0f));
    o.env.decic = 420;
    run(&mut o, 15_000);
    assert_eq!(o.phase(), Phase::Charging);
    assert_eq!(o.pmic.get(0x1061), 78, "a new start goes straight to the OEM's current");
}

#[test]
fn a_sustained_gauge_disagreement_stops_and_the_third_fault_closes_until_a_reconnect() {
    let mut o = owner();
    for n in 1..=3 {
        charging(&mut o);
        o.pmic.skew_mv = 150;
        run(&mut o, 10_000);
        assert_eq!(logged(&o, "charging stopped (Voltage"), n, "{:#?}", o.env.log);
        o.pmic.skew_mv = 0;
        run(&mut o, 35_000);
    }
    assert_eq!(o.phase(), Phase::Closed, "{:#?}", o.env.log);
    run(&mut o, 120_000);
    assert_eq!(logged(&o, "charging started"), 3);
    o.pmic.plug(false);
    run(&mut o, 5_000);
    o.pmic.plug(true);
    run(&mut o, 20_000);
    assert_eq!(logged(&o, "reopened after a cable reconnect"), 1, "{:#?}", o.env.log);
    assert_eq!(o.phase(), Phase::Charging);
}

#[test]
fn an_unplugged_cable_stops_at_once_without_counting_as_a_fault() {
    let mut o = owner();
    for _ in 0..4 {
        charging(&mut o);
        o.pmic.plug(false);
        run(&mut o, 1_000);
        assert_eq!(o.phase(), Phase::Stopping);
        run(&mut o, 5_000);
        o.pmic.plug(true);
        run(&mut o, 30_000);
    }
    assert_eq!(logged(&o, "charging stopped (Source)"), 4);
    assert_ne!(o.phase(), Phase::Closed);
}

#[test]
fn an_unreachable_gauge_lets_the_watchdog_bite_only_if_the_owner_cannot_stop_first() {
    let mut o = owner();
    charging(&mut o);
    o.env.fail = u32::MAX;
    run(&mut o, 10_000);
    assert_eq!(logged(&o, "charging stopped (Stale)"), 1, "{:#?}", o.env.log);
    assert_eq!(o.pmic.get(0x1061), 0, "zero at once");
    assert_eq!(o.pmic.get(0x1651), 1, "the watchdog stays armed until both gauges are quiet again");
    o.env.fail = 0;
    run(&mut o, 10_000);
    assert_eq!((o.pmic.get(0x1651), o.pmic.get(0x1653)), (0, 0x0f));
}

#[test]
fn an_earlier_runs_charge_is_unwound_before_anything_else() {
    let mut o = owner();
    o.pmic.write(0x1653, &[0x83]).unwrap();
    o.pmic.write(0x1651, &[1]).unwrap();
    o.pmic.write(0x1061, &[14]).unwrap();
    o.pmic.writes.clear();
    run(&mut o, 500);
    assert_eq!(o.phase(), Phase::Unwinding);
    assert_eq!(o.pmic.writes, [(0x1061, 0)]);
    run(&mut o, 10_000);
    assert_eq!(o.phase(), Phase::Idle, "{:#?}", o.env.log);
    assert_eq!(o.pmic.writes, [(0x1061, 0), (0x1651, 0), (0x1653, 0x0f)]);
}

#[test]
fn a_planned_stop_zeroes_and_restores_the_watchdog_so_a_restart_cannot_bite() {
    let mut o = owner();
    charging(&mut o);
    run(&mut o, 60_000);
    o.quiesce();
    assert_eq!((o.pmic.get(0x1061), o.pmic.get(0x1651), o.pmic.get(0x1653), o.pmic.get(0x1370)), (0, 0, 0x0f, 20), "{:#?}", o.env.log);
    // However long the restart takes, nothing bites.
    o.env.clock.set(o.env.clock.get() + 120_000);
    o.pmic.settle();
    assert!(!o.pmic.bitten);
}

#[test]
fn a_stop_that_cannot_show_quiet_leaves_the_watchdog_armed() {
    let mut o = owner();
    charging(&mut o);
    o.pmic.stuck = true;
    o.quiesce();
    assert_eq!(o.pmic.get(0x1061), 0);
    assert_eq!((o.pmic.get(0x1651), o.pmic.get(0x1653)), (1, 0x83));
}

fn bitten_owner(clears: Option<u16>) -> Owner<Pmic, Sim> {
    let mut o = owner();
    // An earlier boot's bite: watchdog restored since, charger still disabled.
    o.pmic.bitten = true;
    o.pmic.clears = clears;
    o.pmic.settle();
    o
}

#[test]
fn a_planned_stop_does_not_wait_for_the_ti_average() {
    let mut o = owner();
    charging(&mut o);
    // The TI gauge unreachable (or lagging): the charger's own readings decide.
    o.env.fail = u32::MAX;
    o.quiesce();
    assert_eq!((o.pmic.get(0x1061), o.pmic.get(0x1651), o.pmic.get(0x1653)), (0, 0, 0x0f), "{:#?}", o.env.log);
}

#[test]
fn a_bite_cleared_by_the_watchdog_reset_charges_without_touching_the_input() {
    let mut o = bitten_owner(Some(0x1640));
    run(&mut o, 30_000);
    assert_eq!(o.phase(), Phase::Charging, "{:#?}", o.env.log);
    assert_eq!(o.pmic.writes[0], (0x1640, 1));
    assert!(o.pmic.writes.iter().all(|&(a, _)| a != 0x1340));
    assert_eq!(logged(&o, "enabled again after the watchdog reset"), 1);
}

#[test]
fn a_bite_cleared_by_an_input_suspend_and_resume_charges_and_the_input_is_back() {
    let mut o = bitten_owner(Some(0x1340));
    run(&mut o, 40_000);
    assert_eq!(o.phase(), Phase::Charging, "{:#?}", o.env.log);
    assert_eq!(o.pmic.writes[..3], [(0x1640, 1), (0x1340, 1), (0x1340, 0)]);
    assert_eq!(o.pmic.get(0x1340), 0);
    assert_eq!(logged(&o, "enabled again after an input suspend and resume"), 1);
}

#[test]
fn a_bite_nothing_clears_asks_once_for_a_reconnect_and_never_starts() {
    let mut o = bitten_owner(None);
    run(&mut o, 120_000);
    assert_eq!(o.phase(), Phase::Idle);
    assert_eq!(o.pmic.writes, [(0x1640, 1), (0x1340, 1), (0x1340, 0)], "one try each, the input resumed");
    assert_eq!(logged(&o, "needs the cable unplugged and plugged in"), 1);
    o.pmic.plug(false);
    o.pmic.bitten = false;
    run(&mut o, 2_000);
    o.pmic.plug(true);
    run(&mut o, 15_000);
    assert_eq!(o.phase(), Phase::Charging);
}

#[test]
fn a_low_pack_gets_the_watchdog_reset_but_no_input_suspend() {
    let mut o = bitten_owner(None);
    o.env.mv = 3450;
    run(&mut o, 60_000);
    assert!(o.pmic.writes.iter().all(|&(a, _)| a != 0x1340), "{:?}", o.pmic.writes);
}

#[test]
fn an_input_an_earlier_run_left_suspended_is_resumed_at_start() {
    let mut o = owner();
    o.pmic.map.insert(0x1340, 1);
    run(&mut o, 1_000);
    assert_eq!(o.pmic.get(0x1340), 0);
    assert_eq!(logged(&o, "resumed the USB input an earlier run left suspended"), 1);
}

