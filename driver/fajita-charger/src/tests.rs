// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use core::cell::Cell;
extern crate std;
use std::collections::HashMap;
/// A PMI8998 register map that records writes, standing in for the bus owner's window.
#[derive(Default)]
struct Bus {
    map: HashMap<u16, u8>,
    writes: std::vec::Vec<(u16, u8)>,
    ignore: std::vec::Vec<u16>,
}
impl Bus {
    fn get(&self, a: u16) -> u8 { self.map.get(&a).copied().unwrap_or(0) }
    fn set(&mut self, a: u16, v: u8) { self.map.insert(a, v); }
}
impl Access for Bus {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        for (i, b) in out.iter_mut().enumerate() { *b = self.get(address + i as u16); }
        Ok(())
    }
    fn write(&mut self, address: u16, data: &[u8]) -> Result<(), ()> {
        for (i, &v) in data.iter().enumerate() {
            let a = address + i as u16;
            self.writes.push((a, v));
            if !self.ignore.contains(&a) { self.set(a, v); }
        }
        Ok(())
    }
}
struct Fixture {
    ms: Cell<u64>,
    armed: bool,
}
impl Safety for Fixture {
    fn now_ms(&self) -> u64 {
        self.ms.get()
    }
    fn stops_by(&self, _: u64) -> bool {
        self.armed
    }
    fn pack(&mut self) -> Result<External, Refusal> {
        Ok(External { mv: 3563, decic: 250, ma: if self.ms.get() == 0 { 0 } else { 80 }, percent: 3 })
    }
    fn next_sample(&mut self) {
        self.ms.set(self.ms.get() + 1000);
    }
}
fn registers() -> Bus {
    let mut f = Bus::default();
    for (i, p) in [0x201, 0x210, 0x213, 0x216, 0x240, 0x241].into_iter().enumerate() {
    }
    for (a, v) in [
        (0x102, 1),
        (0x103, 2),
        (0x104, 0x51),
        (0x105, 0x15),
        (0x4005, 0x10),
        (0x4009, 7),
        (0x400a, 7),
        (0x4010, 2),
        (0x4046, 128),
        (0x4105, 0x11),
        (0x4150, 0xa8),
        (0x4151, 4),
        (0x41a0, 3),
        (0x41a1, 0x72),
        (0x1006, 2),
        (0x100b, 0x94),
        (0x100c, 4),
        (0x100d, 0xf0),
        (0x1060, 10),
        (0x1070, 0x73),
        (0x1090, 31),
        (0x1092, 40),
        (0x1307, 1),
        (0x1308, 1),
        (0x130e, 0x41),
        (0x1310, 0x10),
        (0x1370, 20),
        (0x1606, 2),
        (0x1607, 20),
        (0x160b, 0x91),
    ] {
        f.set(a, v)
    }
    f
}
fn board(_owner: u8) -> Bus {
    registers()
}
#[test]
fn a_missing_cutoff_writes_nothing() {
    // Ownership of the SPMI peripheral is the bus owner's check now (qcom-pmic's profile); this
    // crate only ever sees the registers that profile admits.
    let mut a = board(0);
    assert_eq!(run(&mut a, &mut Fixture { ms: 0.into(), armed: false }), Err(Refusal::Cutoff));
    assert!(a.writes.is_empty());
}
#[test]
fn no_net_charge_commits_only_one_nonzero_byte_and_one_zero() {
    let mut a = board(0);
    let mut f = Fixture { ms: 0.into(), armed: true };
    assert!(run(&mut a, &mut f).is_err());
    assert_eq!(a.writes.as_slice(), [(0x1061, 4), (0x1061, 0)]);
    assert_eq!(a.get(0x1061), 0);
}
#[test]
fn ignored_write_is_not_a_success() {
    let mut a = board(0);
    a.ignore.push(regs::FAST_CHARGE_CURRENT_CFG);
    assert_eq!(run(&mut a, &mut Fixture { ms: 0.into(), armed: true }), Err(Refusal::Readback));
    assert_eq!(a.writes.as_slice(), [(0x1061, 4), (0x1061, 0)]);
}

/// Emulate the PMIC's response to a setting (separate from the TI report). The post-JEITA
/// byte is intentionally *not* equal to the FCC encoding: status must not be converted to mA.
struct Responsive(Bus);
impl Access for Responsive {
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), ()> {
        self.0.read(address, out)
    }
    fn write(&mut self, address: u16, data: &[u8]) -> Result<(), ()> {
        self.0.write(address, data)?;
        let on = self.0.get(regs::FAST_CHARGE_CURRENT_CFG) != 0;
        self.0.set(regs::BATTERY_CHARGER_STATUS_4, if on { 1 } else { 0 });
        let [lo, hi] = (if on { -164i16 } else { 0 }).to_le_bytes();
        self.0.set(regs::BATT_INFO_IBATT_LSB, lo);
        self.0.set(regs::BATT_INFO_IBATT_MSB, hi);
        Ok(())
    }
}
#[test]
fn simulated_charge_observed_through_both_gauges_then_verified_zero() {
    let mut a = Responsive(registers());
    let mut fixture = Fixture { ms: 0.into(), armed: true };
    assert_eq!(run(&mut a, &mut fixture), Ok(()));
    assert!(fixture.ms.get() >= 6000 && fixture.ms.get() < 30000);
    assert_eq!(a.0.writes.as_slice(), [(0x1061, 4), (0x1061, 0)]);
}

#[test]
fn zero_fcc_proof_no_other_write_or_repeat() {
    let target = External { mv: 3624, decic: 250, ma: 0, percent: 3 };
    for reject in [false, true] {
        let mut a = board(0);
        a.set(0x41a0, 0x60);
        a.set(0x41a1, 0x74);
        a.set(0x1653, 0xf);
        if reject {
            a.set(0x1061, 1);
        }
        let mut p = cutoff::Proof::cold();
        let r = p.arm(&mut a, target, 0, || 4);
        if reject {
            assert!(r.is_err());
            assert!(a.writes.is_empty());
            continue;
        }
        assert_eq!(r, Ok(()));
        assert!(p.dirty());
        assert_eq!(p.restore(&mut a), Ok(()));
        assert!(!p.dirty());
        assert!(p.arm(&mut a, target, 0, || 5).is_err());
        assert_eq!(a.writes.as_slice(), [(0x1653, 0x83), (0x1651, 1), (0x1651, 0), (0x1653, 0x0f)]);
    }
}

#[test]
fn failed_watchdog_write_clears_in_safe_order_without_pet_or_fcc() {
    let mut a = board(0);
    let mut p = cutoff::Proof::cold();
    for (r, b) in [(0x41a0, 0x60), (0x41a1, 0x74), (0x1653, 0xf)] {
        a.set(r, b);
    }
    a.ignore.push(0x1651);
    assert_eq!(p.arm(&mut a, External { mv: 3624, decic: 250, ma: 0, percent: 3 }, 0, || 2), Err(Refusal::Readback));
    assert!(!p.dirty());
    assert_eq!(a.get(0x1653), 0x0f);
    assert_eq!(a.writes.as_slice(), [(0x1653, 0x83), (0x1651, 1), (0x1651, 0), (0x1653, 0x0f)]);
}

#[test]
fn pulse_keeps_cutoff_until_current_and_registers_are_back_to_baseline() {
    let mut a = board(0);
    for (r, b) in [(0x41a0, 0x60), (0x41a1, 0x74), (0x1653, 0xf)] {
        a.set(r, b);
    }
    let g = External { mv: 3624, decic: 250, ma: 0, percent: 3 };
    let mut p = pulse::Pulse::cold();
    assert!(p.clear(&mut a).is_err());
    assert_eq!(p.begin(&mut a, g, 0, || 2), Ok(()));
    assert!(p.begin(&mut a, g, 0, || 3).is_err());
    assert!(p.restore(&mut a, g, 0, || 3).is_err());
    assert_eq!(p.clear(&mut a), Ok(()));
    assert!(p.restore(&mut a, External { ma: 75, ..g }, 0, || 4).is_err());
    assert_eq!(a.get(0x1651), 1);
    assert_eq!(p.restore(&mut a, g, 0, || 4), Ok(()));
    assert_eq!(
        a.writes.as_slice(),
        [(0x1653, 0x83), (0x1651, 1), (0x1061, 4), (0x1061, 0), (0x1651, 0), (0x1653, 0xf)]
    );
}

fn refresh_sample() -> (Summary, External) {
    let mut a = board(0);
    let mut s = Summary::decode(&Sample::take(&mut Raw(&mut a)).unwrap());
    s.gauge.temp_raw = 1192;
    s.gauge.vbatt_raw = 29660;
    s.gauge.ibatt_raw = (-84i16) as u16;
    s.charger.wd_timeouts = 0x83;
    s.charger.wd_cfg = 1;
    s.charger.wdog_status = 1;
    s.charger.fcc_raw = 3;
    s.charger.status[4] = 3;
    (s, External { mv: 3624, decic: 295, ma: 49, percent: 3 })
}
#[test]
fn only_one_observed_bark_can_qualify_a_refresh() {
    let (mut s, p) = refresh_sample();
    let mut g = refresh::Gate::new(0);
    extern crate std;
    let mut actions = std::vec::Vec::new();
    for t in (500..46_000).step_by(500) {
        s.charger.wdog_status = if t < 16_000 || (16_500..32_000).contains(&t) { 1 } else { 0 };
        let a = g.sample(&s, p, t - 1, t).unwrap();
        if a == refresh::Action::ReduceOnce {
            s.charger.fcc_raw = 2
        }
        if a != refresh::Action::Observe {
            actions.push((t, a))
        }
    }
    assert_eq!(actions, [(500, refresh::Action::ReduceOnce), (16_000, refresh::Action::RefreshOnce)]);
    assert_eq!(g.sample(&s, p, 45_999, 46_000), Err(Refusal::Time));
}
#[test]
fn lost_heartbeat_stale_pack_lost_source_wrong_register_or_missing_inflow_cannot_pet() {
    for failure in 0..9 {
        let (mut s, mut p) = refresh_sample();
        let mut g = refresh::Gate::new(0);
        for t in (500..16_000).step_by(500) {
            if g.sample(&s, p, t - 1, t).unwrap() == refresh::Action::ReduceOnce {
                s.charger.fcc_raw = 2;
            }
        }
        s.charger.wdog_status = 0;
        let mut now = 16_000;
        let mut began = 15_999;
        match failure {
            0 => now = 18_000,
            1 => began = 14_000,
            2 => p.ma = 2,
            3 => s.charger.wd_cfg = 0,
            4 => s.charger.fcc_raw = 0,
            5 => s.charger.power_path = 0,
            6 => p.decic = 400,
            7 => p.ma = 126,
            _ => s.charger.wd_timeouts = 3,
        }
        assert!(g.sample(&s, p, began, now).is_err());
        let (mut valid, p) = refresh_sample();
        valid.charger.wdog_status = 0;
        assert_eq!(g.sample(&valid, p, 16_499, 16_500), Err(Refusal::Owner));
    }
}

#[test]
fn sleep_at_idle_is_not_evidence_of_an_absent_pack_or_of_current() {
    for ctl in [0x2080, 0x2090] {
        assert!(refresh::pack_ready(8u32 << 16 | ctl));
    }
    for st in [0x00082000, 0x00080080, 0x000820c0, 0x00182090, 0x00002090, 0x80082080, 0x00083080] {
        assert!(!refresh::pack_ready(st));
    }
}

#[test]
fn recovery_requires_a_new_bark_every_cycle_and_never_renews_its_absolute_deadline() {
    let (mut s, p) = refresh_sample();
    let mut g = refresh::Gate::recovery(3000);
    let mut renewed = 0;
    let mut last = 3000;
    for now in (3500..303000).step_by(500) {
        s.charger.wdog_status = u8::from(now - last < 16000);
        match g.sample(&s, p, now - 1, now).unwrap() {
            refresh::Action::Observe => (),
            refresh::Action::ReduceOnce => s.charger.fcc_raw = 2,
            refresh::Action::RefreshOnce => {
                assert_eq!(now - last, 16000);
                renewed += 1;
                last = now
            }
        }
    }
    assert_eq!(renewed, 18);
    assert_eq!(g.sample(&s, p, 302999, 303000), Err(Refusal::Time));
}
#[test]
fn ignored_timer_pet_is_not_another_refresh_opportunity() {
    let (mut s, p) = refresh_sample();
    let mut g = refresh::Gate::recovery(0);
    let mut pets = 0;
    let mut stopped = false;
    for now in (500..19000).step_by(500) {
        s.charger.wdog_status = u8::from(now < 16000);
        match g.sample(&s, p, now - 1, now) {
            Ok(refresh::Action::ReduceOnce) => s.charger.fcc_raw = 2,
            Ok(refresh::Action::RefreshOnce) => pets += 1,
            Err(Refusal::Cutoff) => {
                stopped = true;
                break;
            }
            Ok(refresh::Action::Observe) => (),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(pets, 1);
    assert!(stopped);
}

#[test]
fn finite_recovery_restarts_only_after_real_zero_and_an_uninterrupted_good_source() {
    let g = External { mv: 3624, decic: 250, ma: 0, percent: 3 };
    for fault in 0..6 {
        let mut f = registers();
        for (r, b) in [(0x41a0, 0x60), (0x41a1, 0x74), (0x1653, 0xf), (regs::WDOG_STATUS, 1)] {
            f.set(r, b)
        }
        let mut a = Responsive(f);
        let mut owner = hold::Hold::cold();
        owner.begin(&mut a, g, 0, || 2).unwrap();
        for now in (500..7000).step_by(500) {
            owner.step(&mut a, External { ma: 80, ..g }, now - 1, || now, false).unwrap();
        }
        a.0.set(0x1007, if fault == 1 { 0x90 } else { 0x80 });
        if fault == 2 {
            a.0.set(0x1310, 0x1c);
        }
        let r = owner.step(&mut a, External { ma: 80, ..g }, 6999, || 7000, false);
        if fault == 1 || fault == 2 {
            assert!(r.is_err());
            assert!(owner.step(&mut a, g, 7099, || 7100, false).is_err());
            continue;
        }
        assert_eq!(r, Ok(3));
        assert_eq!(a.0.get(0x1061), 0);
        assert_eq!(a.0.get(0x1651), 1);
        for t in (7500..=10000).step_by(500) {
            owner.step(&mut a, g, t - 1, || t, false).unwrap();
        }
        assert_eq!(a.0.get(0x1651), 0);
        assert_eq!(a.0.get(0x1653), 0xf);
        for t in (10500..=12000).step_by(500) {
            assert_eq!(owner.step(&mut a, g, t - 1, || t, false), Ok(4))
        }
        a.0.set(0x1007, 0);
        if fault == 3 {
            assert_eq!(owner.step(&mut a, g, 14999, || 15000, false), Err(Refusal::Stale));
            continue;
        }
        if fault == 4 {
            a.0.set(0x1308, 2);
            assert_eq!(owner.step(&mut a, g, 12499, || 12500, false), Err(Refusal::Source));
            continue;
        }
        if fault == 5 {
            assert_eq!(
                owner.step(&mut a, External { ma: 20, ..g }, 12499, || 12500, false),
                Err(Refusal::UncertainStop)
            );
            continue;
        }
        for t in (12500..42500).step_by(500) {
            assert_eq!(owner.step(&mut a, g, t - 1, || t, false), Ok(4));
            assert_eq!(a.0.get(0x1061), 0);
        }
        assert_eq!(owner.step(&mut a, g, 42499, || 42500, false), Ok(5));
        assert_eq!(a.0.get(0x1061), 3);
        assert_eq!(a.0.get(0x1651), 1);
        assert!(a.0.writes.iter().all(|(addr, _)| matches!(*addr, 0x1061 | 0x1651 | 0x1653)));
    }
}

#[test]
fn input_regulation_can_hold_50ma_only_with_supply_and_paired_current_intact() {
    for fault in 0..11 {
        let (mut s, mut p) = refresh_sample();
        s.charger.typec_4 = 0x71;
        let mut g = refresh::Gate::managed(0);
        assert_eq!(g.sample(&s, p, 499, 500), Ok(refresh::Action::ReduceOnce));
        s.charger.fcc_raw = 2;
        s.charger.status[4] = 2;
        for t in (1000..16_000).step_by(500) {
            assert_eq!(g.sample(&s, p, t - 1, t), Ok(refresh::Action::Observe));
        }
        s.charger.status[1] = 0x80;
        s.charger.wdog_status = 0;
        match fault {
            0 => (),
            1 => s.charger.usbin_rt_sts |= 4,
            2 => s.charger.typec_4 &= !0x40,
            3 => s.charger.aicl_status |= 0x10,
            4 => s.charger.aicl_status |= 2,
            5 => s.charger.aicl_status |= 4,
            6 => (), // a defensive port may deliver almost nothing; that is not a fault
            7 => s.charger.status[6] |= 0x81,
            8 => s.charger.fcc_raw = 3,
            9 => s.charger.status[7] |= 2,
            _ => s.charger.icl_status_raw = 18,
        }
        let low = fault == 6;
        let r = g.sample(&s, p, 15999, 16000);
        if fault == 0 || low {
            assert_eq!(r, Ok(refresh::Action::RefreshOnce))
        } else {
            assert!(r.is_err(), "case {fault}")
        }
    }
}

fn inherited_window() -> Bus {
    let mut a = registers();
    // An earlier owner run's window: 50 mA, watchdog armed, the charger reporting current.
    for (r, v) in [(0x1061, 2), (0x1651, 1), (0x1653, 0x83), (regs::BATTERY_CHARGER_STATUS_4, 1)] {
        a.set(r, v);
    }
    a
}
fn quiet_pack() -> External {
    External { mv: 3650, decic: 300, ma: 0, percent: 4 }
}
#[test]
fn an_inherited_window_is_zeroed_first_and_the_watchdog_restored_only_after_quiet() {
    let mut a = inherited_window();
    let mut u = unwind::Unwind::new();
    assert_eq!(u.step(&mut a, quiet_pack(), 0, 10), Ok(false));
    assert_eq!(a.writes.as_slice(), [(0x1061, 0)]);
    // The charger still reports post-JEITA current: no restore yet, however long.
    for t in [500, 3000, 6000] {
        assert_eq!(u.step(&mut a, quiet_pack(), t, t + 10), Ok(false));
    }
    a.set(regs::BATTERY_CHARGER_STATUS_4, 0);
    // The PMIC reporting inflow restarts the quiet interval; the TI's lagging average doesn't.
    assert_eq!(u.step(&mut a, External { ma: 40, ..quiet_pack() }, 7000, 7010), Ok(false));
    let [lo, hi] = (-84i16).to_le_bytes();
    a.set(regs::BATT_INFO_IBATT_LSB, lo);
    a.set(regs::BATT_INFO_IBATT_MSB, hi);
    assert_eq!(u.step(&mut a, quiet_pack(), 8000, 8010), Ok(false));
    a.set(regs::BATT_INFO_IBATT_LSB, 0);
    a.set(regs::BATT_INFO_IBATT_MSB, 0);
    assert_eq!(u.step(&mut a, quiet_pack(), 9000, 9010), Ok(false));
    assert_eq!(u.step(&mut a, quiet_pack(), 11000, 11010), Ok(false));
    assert_eq!(a.writes.len(), 1);
    assert_eq!(u.step(&mut a, quiet_pack(), 11600, 11610), Ok(true));
    assert_eq!(a.writes.as_slice(), [(0x1061, 0), (0x1651, 0), (0x1653, 0x0f)]);
    assert!(unwind::clean(&Summary::decode(&Sample::take(&mut Raw(&mut a)).unwrap())));
    assert_eq!(u.step(&mut a, quiet_pack(), 12000, 12010), Ok(true));
    assert_eq!(a.writes.len(), 3);
}
#[test]
fn a_stale_pack_sample_never_counts_as_quiet() {
    let mut a = inherited_window();
    a.set(0x1061, 0);
    a.set(regs::BATTERY_CHARGER_STATUS_4, 0);
    let mut u = unwind::Unwind::new();
    for t in (0..10_000).step_by(500) {
        assert_eq!(u.step(&mut a, quiet_pack(), t, t + 1500), Ok(false));
    }
    assert!(a.writes.is_empty());
}
#[test]
fn a_clean_charger_needs_no_write_and_a_foreign_watchdog_is_left_alone() {
    let mut a = registers();
    a.set(0x1653, 0x0f);
    assert_eq!(unwind::Unwind::new().step(&mut a, quiet_pack(), 0, 1), Ok(true));
    assert!(a.writes.is_empty());
    let mut a = inherited_window();
    a.set(0x1653, 0x8b);
    assert_eq!(unwind::Unwind::new().step(&mut a, quiet_pack(), 0, 1), Err(Refusal::UncertainStop));
    assert!(a.writes.is_empty());
}
#[test]
fn an_ignored_zero_is_an_uncertain_stop() {
    let mut a = inherited_window();
    a.ignore.push(0x1061);
    assert_eq!(unwind::Unwind::new().step(&mut a, quiet_pack(), 0, 1), Err(Refusal::UncertainStop));
}

#[test]
fn a_native_window_takes_a_load_burst_discharge_but_not_an_excess_inflow() {
    for (pmic_ma, managed, ok) in [(-104, true, true), (-104, false, false), (-1900, true, true), (-2100, true, false), (96, true, false)] {
        let (mut s, p) = refresh_sample();
        let mut g = if managed { refresh::Gate::managed(0) } else { refresh::Gate::recovery(0) };
        s.charger.typec_4 = 0x71;
        assert_eq!(g.sample(&s, p, 499, 500), Ok(refresh::Action::ReduceOnce));
        s.charger.fcc_raw = 2;
        s.charger.status[4] = 2;
        // PMIC raw current for the wanted mA (positive into the pack): microamps = raw * NUMR / DENR, negated.
        let raw = (0..=u16::MAX).map(|r| r as i16).min_by_key(|&r| {
            s.gauge.ibatt_raw = r as u16;
            (-(s.gauge.microamps() / 1000) - pmic_ma).abs()
        }).unwrap();
        s.gauge.ibatt_raw = raw as u16;
        let r = g.sample(&s, p, 999, 1000);
        assert_eq!(r.is_ok(), ok, "{pmic_ma} mA managed={managed}: {r:?}");
    }
}
