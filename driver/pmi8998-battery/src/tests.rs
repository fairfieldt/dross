// SPDX-License-Identifier: GPL-2.0-only
use crate::decode::*;
use crate::regs::*;
use crate::status::{Battery, PERIOD_MS, Poller};
use crate::*;
use std::collections::{BTreeMap, BTreeSet};
use std::string::ToString;
use std::vec::Vec;

/// A plugged-in phone on a computer port, charging at the 500 mA the bootloader leaves: PMI8998 v2.0, SOC raw 0xd1
/// (82 %), 4110 mV, 350 mA into the battery, 34.3 C, SDP with a default Type-C advertisement, fast phase.
fn plugged() -> BTreeMap<u16, u8> {
    let mut m = BTreeMap::new();
    for (address, value) in [
        (0x0102, 0x00), (0x0103, 0x02), (0x0104, 0x51), (0x0105, 0x15),
        (0x4005, 0x10), (0x4009, 0xd1), (0x400a, 0xd1), (0x4010, 0x02), (0x4046, 0x80),
        (0x4105, 0x11), (0x4150, 0xcd), (0x4151, 0x04),
        // 33669 * 122.07 uV = 4109.97 mV; -717 * 488.281 uA = -350.1 mA.
        (0x41a0, 0x85), (0x41a1, 0x83), (0x41a2, 0x33), (0x41a3, 0xfd),
        (0x1006, 0x02), (0x100d, 0x20), (0x1042, 0x01), (0x1060, 0x06), (0x1061, 0x14), (0x1070, 0x73), (0x1090, 0x1f),
        (0x1092, 0x28),
        (0x1307, 0x01), (0x1308, 0x01), (0x130b, 0x80), (0x130e, 0x41), (0x1310, 0x10), (0x1366, 0x02), (0x1370, 0x3c),
        (0x1607, 0x14), (0x160a, 0x01), (0x160b, 0x91), (0x1653, 0x03),
    ] {
        m.insert(address, value);
    }
    m
}
fn sample(m: &BTreeMap<u16, u8>) -> Sample {
    Sample::from_fn(|a| m.get(&a).copied().unwrap_or(0))
}
fn summary(m: &BTreeMap<u16, u8>) -> Summary {
    Summary::decode(&sample(m))
}
fn with(changes: &[(u16, u8)]) -> Summary {
    let mut m = plugged();
    for &(a, v) in changes {
        m.insert(a, v);
    }
    summary(&m)
}

#[test]
fn a_plugged_in_phone_decodes() {
    let s = summary(&plugged());
    assert!(s.revision.is_pmi8998() && !s.revision.swapped_bytes());
    assert_eq!(s.problem(), None);
    let g = s.gauge;
    assert_eq!((g.percent(), g.microvolts() / 1000, g.microamps() / 1000, g.decicelsius()), (82, 4109, -350, 343));
    assert!(g.soc_ready() && g.algorithm_enabled() && !g.missing() && !g.empty());
    let c = s.charger;
    assert!(c.usb_present() && c.usb_online() && !c.dc_online() && c.attached() && !c.flipped());
    assert_eq!((c.source(), c.advertised(), c.phase(), c.state()), (Source::Sdp, Advertised::Default, Phase::Fast, State::Charging));
    assert_eq!((c.icl_mode(), c.icl_cfg_ma(), c.icl_now_ma()), (IclMode::Usb2_500, 1500, 500));
    assert_eq!((c.fcc_ma(), c.pre_ma(), c.fv_microvolts()), (500, 150, 4_350_000));
    assert_eq!((c.jeita_hard(), c.jeita_soft(), c.jeita_cc_comp_ma()), (true, 0xf, 1000));
    assert_eq!((c.watchdog_enabled(), c.bark_seconds(), c.bite_field(), c.bite_stops_charging()), (false, 16, BITE_WDOG_TIMEOUT_8S, false));
    assert_eq!(c.errors(), 0);
}

#[test]
fn console_lines() {
    let s = summary(&plugged());
    assert_eq!(s.pmic_line().to_string(), "pmic type=51 subtype=15 v2.0 PMI8998 fg=10/11");
    assert_eq!(
        s.gauge_line().to_string(),
        "gauge soc=82% raw=d1/d1 ready=1 empty=0 alg=1 vbat=4109mV ibat=-350mA(in) temp=34.3C missing=0 jeita=0 sts=00/00/00"
    );
    assert_eq!(
        s.usb_line().to_string(),
        "usb present=1 online=1 source=SDP typec=default attached=1 flip=0 icl=1500mA(usb2-500) now=500mA suspended=0 \
         limited=0 aicl=01"
    );
    assert_eq!(
        s.charger_line().to_string(),
        "charger state=charging phase=fast step=0 en=1 fcc=500mA pre=150mA fv=4350.0mV jeita=hard:1 soft:f cc-1000mA \
         temp=0 err=00 wd=0 bark=16s bite=3 stop=0 wd-sts=0"
    );
    assert_eq!(s.brief().to_string(), "soc=82% vbat=4109mV ibat=-350mA(in) temp=34.3C usb=1 state=charging");
    let raw = decode::Raw(&sample(&plugged()), 0..2).to_string();
    assert_eq!(raw, "0102:00.02.51.15 4005:10");
    // Every line stays short enough for one kernel log record and one camera line.
    for line in [s.pmic_line().to_string(), s.gauge_line().to_string(), s.usb_line().to_string(), s.charger_line().to_string()] {
        assert!(line.len() < 160, "{line}");
    }
}

#[test]
fn percent_follows_fg_get_msoc() {
    let soc = |raw| with(&[(0x4009, raw), (0x400a, raw)]).gauge.percent();
    // DIV_ROUND_CLOSEST((raw - 1) * 98, 253) + 1, with 0 and 255 the ends.
    for raw in 0..=255u8 {
        let want = match raw {
            0 => 0,
            255 => 100,
            r => ((r as u32 - 1) * 98 + 126) / 253 + 1,
        };
        assert_eq!(soc(raw) as u32, want, "{raw}");
    }
    assert_eq!((soc(1), soc(128), soc(254)), (1, 50, 99));
}

#[test]
fn temperature_is_within_half_a_degree_of_fg_get_battery_temp() {
    for raw in 0..0x800u16 {
        let s = with(&[(0x4150, raw as u8), (0x4151, (raw >> 8) as u8)]);
        // Linux: DIV_ROUND_CLOSEST(raw, 4) kelvin, minus 273, times 10.
        let linux = ((raw as i32 + 2) / 4 - 273) * 10;
        assert!((s.gauge.decicelsius() - linux).abs() <= 5, "{raw}: {} vs {linux}", s.gauge.decicelsius());
    }
    // The MSB holds only three bits.
    assert_eq!(with(&[(0x4151, 0xfc)]).gauge.temp_raw, 0x4cd);
    assert_eq!(with(&[(0x4150, 0), (0x4151, 0)]).gauge.decicelsius(), -2730);
}

#[test]
fn current_is_signed_and_scaled_as_the_driver() {
    let ma = |lsb, msb| with(&[(0x41a2, lsb), (0x41a3, msb)]).gauge.microamps();
    assert_eq!(ma(0xff, 0x7f) as i64, 32767i64 * 488281 / 1000);
    assert_eq!(ma(0x00, 0x80) as i64, -32768i64 * 488281 / 1000);
    assert_eq!(ma(0x01, 0x00), 488);
    assert_eq!(ma(0xff, 0xff), -488);
    let mv = |lsb, msb| with(&[(0x41a0, lsb), (0x41a1, msb)]).gauge.microvolts();
    assert_eq!(mv(0xff, 0xff), (65535u64 * 122070 / 1000) as u32);
}

#[test]
fn v1_pmics_swap_the_voltage_and_current_bytes_only() {
    let s = with(&[(0x0103, 0x01)]);
    assert!(s.revision.swapped_bytes());
    assert_eq!(s.gauge.vbatt_raw, 0x8583);
    assert_eq!(s.gauge.ibatt_raw, 0x33fd);
    assert_eq!(s.gauge.temp_raw, 0x4cd);
}

#[test]
fn state_follows_smblib_get_prop_batt_status() {
    let state = |changes: &[(u16, u8)]| with(changes).charger.state();
    // Off line: full when terminated or inhibited, else discharging.
    for (phase, want) in [(0, State::Discharging), (2, State::Discharging), (5, State::Full), (6, State::Full), (7, State::Discharging)] {
        assert_eq!(state(&[(0x160b, 0x00), (0x1006, phase)]), want, "offline phase {phase}");
    }
    // A valid source not in use is off line too.
    assert_eq!(state(&[(0x160b, 0x01)]), State::Discharging);
    // DCIN counts.
    assert_eq!(state(&[(0x160b, 0x09)]), State::Charging);
    for (phase, want) in [
        (0, State::Charging), (1, State::Charging), (2, State::Charging), (3, State::Charging), (4, State::Charging),
        (5, State::Full), (6, State::Full), (7, State::NotCharging),
    ] {
        assert_eq!(state(&[(0x1006, phase)]), want, "online phase {phase}");
    }
    // The step field and higher bits do not change the phase.
    assert_eq!(state(&[(0x1006, 0xfa)]), State::Charging);
    // Charging with every stage disabled is not charging, unless Qnovo is on.
    assert_eq!(state(&[(0x100d, 0x0f)]), State::NotCharging);
    assert_eq!(state(&[(0x100d, 0x0f), (0x1044, 0x01)]), State::Charging);
}

#[test]
fn source_follows_smblib_get_apsd_result() {
    let source = |status, result| with(&[(0x1307, status), (0x1308, result)]).charger.source();
    assert_eq!(source(0x00, 0x01), Source::Pending);
    for (result, want) in [
        (0x00, Source::Unknown), (0x01, Source::Sdp), (0x02, Source::Ocp), (0x04, Source::Cdp), (0x08, Source::Dcp),
        (0x10, Source::Float), (0x28, Source::Hvdcp2), (0x48, Source::Hvdcp3), (0x03, Source::Unknown),
        // The override latch (bit 7) is masked off.
        (0x81, Source::Sdp),
    ] {
        assert_eq!(source(0x01, result), want, "{result:#x}");
    }
    // A QC charger is HVDCP2 unless already HVDCP3.
    assert_eq!(source(0x03, 0x08), Source::Hvdcp2);
    assert_eq!(source(0x03, 0x48), Source::Hvdcp3);
}

#[test]
fn type_c_advertisement_is_an_exact_compare() {
    let adv = |v| with(&[(0x130b, v)]).charger.advertised();
    assert_eq!((adv(0x80), adv(0x40), adv(0x20), adv(0x00), adv(0x81), adv(0xc0)),
               (Advertised::Default, Advertised::Medium, Advertised::High, Advertised::None, Advertised::None, Advertised::None));
}

#[test]
fn input_limit_modes() {
    let mode = |v| with(&[(0x1366, v)]).charger.icl_mode();
    assert_eq!([mode(0), mode(4), mode(2), mode(6), mode(1), mode(7)],
               [IclMode::Usb2_100, IclMode::Usb3_150, IclMode::Usb2_500, IclMode::Usb3_900, IclMode::Register, IclMode::Register]);
}

#[test]
fn watchdog_fields() {
    let c = with(&[(0x1651, 0x42), (0x1653, 0x8f), (0x160c, 0x01)]).charger;
    assert!(c.watchdog_enabled() && c.bite_stops_charging());
    assert_eq!((c.bark_seconds(), c.bite_field(), c.wdog_status & 1), (128, 3, 1));
    assert!(with(&[(0x1651, 0x01)]).charger.watchdog_enabled());
    assert!(!with(&[(0x1651, 0x60)]).charger.watchdog_enabled());
}

#[test]
fn problems_in_order() {
    assert_eq!(with(&[(0x0105, 0x14)]).problem(), Some(Problem::NotPmi8998));
    assert_eq!(with(&[(0x0104, 0x00)]).problem(), Some(Problem::NotPmi8998));
    assert_eq!(with(&[(0x4105, 0x0d)]).problem(), Some(Problem::GaugeSubtype));
    assert_eq!(with(&[(0x400a, 0xd2)]).problem(), Some(Problem::ShadowMismatch));
    assert_eq!(with(&[(0x4010, 0x00)]).problem(), Some(Problem::SocNotReady));
    assert_eq!(with(&[(0x41a1, 0x40)]).problem(), Some(Problem::Voltage));
    assert_eq!(with(&[(0x4151, 0x06)]).problem(), Some(Problem::Temperature));
    assert_eq!(with(&[(0x4151, 0x03)]).problem(), Some(Problem::Temperature));
}

#[test]
fn reads_are_bounded_named_and_granted() {
    let mut covered = BTreeSet::new();
    for read in READS {
        assert!((1..=8).contains(&read.bytes), "{read:?}");
        // Inside one 256-register peripheral, as the arbiter requires.
        assert_eq!(read.address >> 8, (read.address + read.bytes as u16 - 1) >> 8, "{read:?}");
        assert!(grant_for(read).is_some(), "{read:?} has no grant");
        for a in read.address..read.address + read.bytes as u16 {
            assert!(covered.insert(a), "{a:#06x} read twice");
        }
    }
    let named: BTreeSet<u16> = READ_NAMES.iter().map(|n| n.0).collect();
    assert_eq!(named.len(), READ_NAMES.len());
    assert_eq!(covered, named, "the read table and READ_NAMES differ");
    // Never the OTG, battery-interface, DCIN or Qnovo peripherals, the gauge's memory interface or the RRADC.
    for page in [0x11u16, 0x12, 0x14, 0x15, 0x44, 0x45] {
        assert!(covered.iter().all(|a| a >> 8 != page), "page {page:#x}");
    }
    // The grants are whole peripherals and do not overlap.
    for (i, &(name, first, length)) in GRANTS.iter().enumerate() {
        assert!(first & 0xff == 0 && length & 0xff == 0 && length > 0, "{name}");
        for &(_, f2, l2) in &GRANTS[i + 1..] {
            assert!(first + length <= f2 || f2 + l2 <= first);
        }
    }
}

#[test]
fn every_named_constant_used_for_a_read_is_in_the_names() {
    for a in [REVID_REVISION3, REVID_REVISION4, REVID_TYPE, REVID_SUBTYPE, BATT_SOC_FG_MONOTONIC_SOC_CP, BATT_INFO_BATT_TEMP_MSB,
              BATT_INFO_VBATT_MSB, BATT_INFO_IBATT_MSB, CHG_OPTION, BATTERY_CHARGER_STATUS_3, BATTERY_CHARGER_STATUS_4,
              BATTERY_CHARGER_STATUS_5, BATTERY_CHARGER_STATUS_6, ALLOW_FAST_CHARGING_CMD, CHGR_CFG1, CHARGER_ENABLE_CFG, CFG,
              USBIN_INPUT_STATUS, QC_CHANGE_STATUS, QC_PULSE_COUNT_STATUS, TYPE_C_STATUS_2, TYPE_C_STATUS_3, TYPE_C_STATUS_5,
              ADAPTER_5V_ICL_STATUS, ADAPTER_9V_ICL_STATUS, SYSOK_REASON_STATUS, MISC_CFG, REVISION1, REVISION4] {
        assert!(READ_NAMES.iter().any(|n| n.0 == a), "{a:#06x}");
    }
}

/// A reader over a register image that records each read and can fail one.
struct Fake {
    regs: BTreeMap<u16, u8>,
    log: Vec<(u16, usize)>,
    fail_at: Option<u16>,
}
impl Reader for Fake {
    type Error = u8;
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), u8> {
        self.log.push((address, out.len()));
        if self.fail_at == Some(address) {
            return Err(7);
        }
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.regs.get(&(address + i as u16)).copied().unwrap_or(0);
        }
        Ok(())
    }
}

#[test]
fn take_reads_the_table_in_order_and_stops_at_a_failure() {
    let mut fake = Fake { regs: plugged(), log: Vec::new(), fail_at: None };
    let s = Sample::take(&mut fake).unwrap();
    assert_eq!(s, sample(&plugged()));
    assert_eq!(fake.log, READS.iter().map(|r| (r.address, r.bytes as usize)).collect::<Vec<_>>());
    let mut fake = Fake { regs: plugged(), log: Vec::new(), fail_at: Some(0x1306) };
    let failure = Sample::take(&mut fake).unwrap_err();
    assert_eq!((failure.read, failure.error), (Read { address: 0x1306, bytes: 8 }, 7));
    assert_eq!(fake.log.last(), Some(&(0x1306, 8)));
    assert_eq!(fake.log.len(), READS.iter().position(|r| r.address == 0x1306).unwrap() + 1);
}

/// The raw lines of the OnePlus 6's sample 3 (results/oneplus-6/battery-20261112/console-1.log, lines 97-100).
const ONEPLUS6_SAMPLE3: [&str; 4] = [
    "0102:01.02.51.15 4005:10 4006:80 4009:ff.ff 4010:c2 4046:80 4105:11 4106:01.00 4109:00 4110:00 4150:a8.04 41a0:9c.8a.c8.00",
    "1004:02.61 1006:44.00.00.73.00.9f.16.f0 1010:00 1042:01.00.00 1050:38.02.3f.40 1060:0a.00.03 1070:73 1090:1f.0e.28",
    "1304:02.63 1306:02.11.01.01.00.40.10.80 130e:51.00 1310:10 1340:00 1366:03 1370:14 1380:c4",
    "1600:00.01.01.01.02.65 1606:02.14.00.00.00.95.01.00 1610:80 1651:00.00.0f",
];
fn parse_raw(lines: &[&str]) -> BTreeMap<u16, u8> {
    let mut m = BTreeMap::new();
    for item in lines.iter().flat_map(|l| l.split(' ')) {
        let (address, bytes) = item.split_once(':').unwrap();
        let address = u16::from_str_radix(address, 16).unwrap();
        for (i, b) in bytes.split('.').enumerate() {
            m.insert(address + i as u16, u8::from_str_radix(b, 16).unwrap());
        }
    }
    m
}

#[test]
fn the_oneplus_6_boot_decodes_as_it_printed() {
    let regs = parse_raw(&ONEPLUS6_SAMPLE3);
    let s = summary(&regs);
    // The raw lines round-trip.
    let n = READS.len();
    let raw: Vec<_> = [0..12, 12..20, 20..28, 28..n].into_iter().map(|r| decode::Raw(&sample(&regs), r).to_string()).collect();
    assert_eq!(raw, ONEPLUS6_SAMPLE3);
    assert_eq!(s.problem(), None);
    assert_eq!(s.gauge_line().to_string(),
               "gauge soc=100% raw=ff/ff ready=1 empty=0 alg=1 vbat=4331mV ibat=97mA(out) temp=25.0C missing=0 jeita=0 sts=80/00/00");
    assert_eq!(s.brief().to_string(), "soc=100% vbat=4331mV ibat=97mA(out) temp=25.0C usb=1 state=charging");
    // Taper phase, so "charging" to the stock rule, but FAST_CHARGE_CURRENT_CFG is 0 and so is the post-JEITA current.
    let c = s.charger;
    assert_eq!((c.phase(), c.state(), c.fcc_ma(), c.status[4]), (Phase::Taper, State::Charging, 0, 0));
    // The watchdog timer is off; WDOG_STATUS bit 0 is set.
    assert_eq!((c.watchdog_enabled(), c.wdog_status), (false, 0x01));
    // The status bar does not call that charging.
    assert_eq!(Battery::from_summary(&s), Some(Battery { percent: 100, charging: false }));
}

#[test]
fn the_shell_poller_caches_and_refuses_doubtful_samples() {
    let mut poller = Poller::new(Fake { regs: plugged(), log: Vec::new(), fail_at: None });
    assert_eq!(poller.answer(1_000), Some(Battery { percent: 82, charging: true }));
    // Within the period: the cached answer, no reads.
    assert_eq!(poller.answer(1_000 + PERIOD_MS - 1), Some(Battery { percent: 82, charging: true }));
    let mut failing = Poller::new(Fake { regs: plugged(), log: Vec::new(), fail_at: Some(0x4009) });
    assert_eq!(failing.answer(0), None);
    let mut doubtful = plugged();
    doubtful.insert(0x400a, 0x00);
    assert_eq!(Poller::new(Fake { regs: doubtful, log: Vec::new(), fail_at: None }).answer(0), None);
    // Plugged in but full is not charging.
    assert_eq!(Battery::from_summary(&with(&[(0x1006, 0x05)])), Some(Battery { percent: 82, charging: false }));
    // Unplugged.
    assert_eq!(Battery::from_summary(&with(&[(0x160b, 0x00), (0x1310, 0x00)])), Some(Battery { percent: 82, charging: false }));
}

#[test]
fn the_poller_samples_again_after_a_period() {
    let mut poller = Poller::new(Fake { regs: plugged(), log: Vec::new(), fail_at: None });
    poller.answer(0);
    poller.answer(PERIOD_MS - 1);
    assert_eq!(poller.reader().log.len(), READS.len());
    poller.answer(PERIOD_MS);
    assert_eq!(poller.reader().log.len(), 2 * READS.len());
}
