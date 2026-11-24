// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use crate::recovery::{self, External, Port, Refusal};
fn low() -> (Summary, External) {
    let mut s = summary(&plugged());
    s.revision.minor = 1;
    s.gauge.msoc_raw = 7;
    s.gauge.msoc_copy = 7;
    s.gauge.temp_raw = 1192;
    s.gauge.vbatt_raw = 29187;
    s.gauge.ibatt_raw = 6;
    s.charger.fcc_raw = 0;
    s.charger.status[5] = 0x94;
    s.charger.status[6] = 4;
    s.charger.icl_cfg_raw = 20;
    s.charger.pre_raw = 10;
    s.charger.temp_range = 2;
    (s, External { mv: 3563, decic: 250, ma: -3, percent: 3 })
}
#[test]
fn refuses_invalid_pack_source_or_protections() {
    let (s, p) = low();
    assert_eq!(recovery::check(&s, p, 10, 10), Ok(()));
    assert_eq!(recovery::check(&s, External { percent: 29, ..p }, 0, 1), Err(Refusal::Pack));
    for m in [4, 9, 32, 39] {
        let t = External { decic: m * 10, ..p };
        assert_eq!(recovery::check(&s, t, 10, 10), Err(Refusal::Temperature));
    }
    for m in [3449, 3500, 3800, 4350] {
        assert_eq!(recovery::check(&s, External { mv: m, ..p }, 10, 10), Err(Refusal::Voltage));
    }
    for (begin, end) in [(10, 9), (0, 1001)] {
        assert_eq!(recovery::check(&s, p, begin, end), Err(Refusal::Stale));
    }
    for change in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] {
        let mut z = s;
        match change {
            0 => z.charger.status[5] |= 0x20,
            1 => z.charger.status[1] |= 2,
            2 => z.charger.jeita_en = 1,
            3 => z.charger.fv_raw += 1,
            4 => z.charger.power_path = 0,
            5 => z.charger.cmd_il = 1,
            6 => z.gauge.sys_batt = 7,
            7 => z.charger.status[1] = 0x40,
            8 => z.charger.status[0] = 1,
            9 => z.charger.icl_status_raw = 18,
            10 => z.gauge.msoc_copy = 5,
            11 => z.charger.temp_range = 0x10,
            12 => z.charger.usbin_rt_sts |= 8,
            13 => z.charger.status[7] |= 2,
            14 => z.charger.status[6] |= 0x80,
            15 => z.gauge.temp_sts |= 0x10,
            _ => z.charger.apsd_status = 0,
        };
        assert!(recovery::check(&z, p, 0, 1).is_err(), "case {change}");
    }
}
#[test]
fn stock_external_fg_temperature_does_not_invent_agreement_or_ignore_protection() {
    let (mut s, p) = low();
    let p = External { decic: 306, ..p };
    assert_eq!(recovery::check(&s, p, 0, 1), Err(Refusal::Temperature));
    assert_eq!(recovery::check_external_fg(&s, p, 0, 1), Ok(()));
    for t in [179, 381] {
        assert_eq!(recovery::check_external_fg(&s, External { decic: t, ..p }, 0, 1), Err(Refusal::Temperature));
    }
    s.charger.status[7] |= 2;
    assert_eq!(recovery::check_external_fg(&s, p, 0, 1), Err(Refusal::Protection));
    s.charger.status[7] &= !2;
    s.gauge.temp_raw = 1250; // 39.4 C: plausible, but outside the recovery window
    assert_eq!(recovery::check_external_fg(&s, p, 0, 1), Err(Refusal::Temperature));
}
#[derive(Copy, Clone, PartialEq)]
enum Fault {
    None,
    Cutoff,
    WriteAmbiguous,
    Readback,
    Clear,
    ClearEcho,
    Hot,
    PackLost,
    NoCurrent,
    OverCurrent,
    Clock,
    LostCutoff,
    SlowBaseline,
}
struct Fake {
    fault: Fault,
    ms: u64,
    raw: u8,
    steps: usize,
    writes: Vec<u8>,
}
impl Port for Fake {
    fn now_ms(&self) -> u64 {
        self.ms
    }
    fn cutoff_covers(&self, _: u64) -> bool {
        self.fault != Fault::Cutoff && !(self.fault == Fault::LostCutoff && self.steps > 1)
    }
    fn limits(&mut self) -> Result<(u8, u8), Refusal> {
        if self.fault == Fault::SlowBaseline && self.writes.is_empty() {
            self.ms += 1300
        };
        Ok(if self.fault == Fault::ClearEcho && self.writes.len() == 2 {
            (4, 4)
        } else if self.fault == Fault::Readback && self.raw != 0 {
            (1, 0)
        } else {
            (self.raw, self.raw)
        })
    }
    fn read(&mut self) -> Result<(Summary, External), Refusal> {
        let (mut s, mut p) = low();
        s.charger.fcc_raw = self.raw;
        s.charger.status[4] = self.raw;
        if self.raw > 0 {
            s.gauge.ibatt_raw = (-164i16) as u16;
            p.ma = 80;
            match self.fault {
                Fault::Hot => p.decic = 470,
                Fault::PackLost => return Err(Refusal::Pack),
                Fault::NoCurrent => p.ma = -10,
                Fault::OverCurrent => p.ma = 200,
                _ => (),
            }
        }
        Ok((s, p))
    }
    fn set_trial_100ma(&mut self) -> Result<(), Refusal> {
        self.raw = 4;
        self.writes.push(4);
        if self.fault == Fault::WriteAmbiguous { Err(Refusal::Readback) } else { Ok(()) }
    }
    fn set_zero(&mut self) -> Result<(), Refusal> {
        self.writes.push(0);
        self.raw = 0;
        if self.fault == Fault::Clear { Err(Refusal::Readback) } else { Ok(()) }
    }
    fn next_sample(&mut self) {
        if self.fault != Fault::Clock {
            self.ms += 1000
        };
        self.steps += 1;
    }
}
fn go(fault: Fault) -> (Result<(), Refusal>, Fake) {
    let mut f = Fake { fault, ms: 10, raw: 0, steps: 0, writes: Vec::new() };
    (recovery::trial(&mut f), f)
}
#[test]
fn no_cutoff_or_stale_baseline_no_positive_write() {
    for f in [Fault::Cutoff, Fault::SlowBaseline] {
        let (r, p) = go(f);
        assert!(r.is_err());
        assert!(p.writes.is_empty());
    }
}
#[test]
fn dual_gauge_inflow_and_verified_stop_required() {
    let (r, p) = go(Fault::None);
    assert_eq!(r, Ok(()));
    assert!(p.steps >= 6);
    assert_eq!(p.writes, [4, 0]);
}
#[test]
fn all_post_write_faults_attempt_clear_and_none_claim_success() {
    for f in [
        Fault::WriteAmbiguous,
        Fault::Readback,
        Fault::Hot,
        Fault::PackLost,
        Fault::NoCurrent,
        Fault::OverCurrent,
        Fault::Clock,
        Fault::LostCutoff,
    ] {
        let (r, p) = go(f);
        assert!(r.is_err());
        assert_eq!(p.writes, [4, 0]);
    }
}
#[test]
fn unsafe_stop_is_not_reported_as_charge_or_normal_refusal() {
    for f in [Fault::Clear, Fault::ClearEcho] {
        let (r, p) = go(f);
        assert_eq!(r, Err(Refusal::UncertainStop));
        assert_eq!(p.writes, [4, 0]);
    }
}
#[test]
fn full_shell_at_zero_may_use_the_existing_input_regulator_but_not_a_failing_supply() {
    let (mut s, p) = low();
    s.charger.typec_4 = 0x71; // observed original SDP attachment, debounced and valid
    s.charger.status[1] = 0x80;
    s.charger.aicl_status = 0x40;
    s.charger.status[4] = 0;
    assert_eq!(recovery::check_external_fg(&s, p, 0, 1), Err(Refusal::InputLimit));
    assert_eq!(recovery::managed_baseline(&s, p, 0, 1), Ok(()));
    for i in 0..10 {
        let mut f = s;
        match i {
            0 => f.charger.usbin_rt_sts |= 1,
            1 => f.charger.usbin_rt_sts |= 2,
            2 => f.charger.typec_4 &= !0x10,
            3 => f.charger.typec_4 |= 4,
            4 => f.charger.typec_4 |= 0x80,
            5 => f.charger.aicl_status |= 0x10,
            6 => f.charger.fcc_raw = 2,
            7 => f.charger.status[4] = 2,
            8 => f.charger.icl_status_raw = 18,
            _ => f.charger.status[7] |= 1,
        }
        assert!(recovery::managed_baseline(&f, p, 0, 1).is_err(), "case {i}");
    }
}
