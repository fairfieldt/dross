//! A control-method battery (`PNP0C0A`) and the AC adapter (`ACPI0003`) as powerd's battery snapshot
//! (powerd::battery), which acpid serves on the same private request/reply as Apple's SMC owner (powerd::smc:
//! `SPQ1` asks, `SPA1` answers).
//!
//! Only what the methods say: the charge as remaining over last full capacity, the voltage, the current (from
//! `_BST`'s rate: in mA, or in mW over the voltage), negative while discharging, charging from `_BST`'s state and the
//! adapter from `_PSR`. A battery that counts in mWh has no mAh capacities to give, and none are made up.
use powerd::battery::{ADAPTER_ONLINE, CAPACITY, CURRENT, SYSTEM_CHARGING, Snapshot, VOLTAGE};
use powerd::battery::{DESIGN_CHARGE, FULL_CHARGE};

/// `_BIF`/`_BST`'s "unknown".
pub const UNKNOWN: u64 = 0xffff_ffff;

/// The numbers of `_BIF` (power unit, design capacity, last full capacity, technology, design voltage, ...).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// 0: mW and mWh; 1: mA and mAh.
    pub unit: u64,
    pub design: u64,
    pub last_full: u64,
    pub design_voltage: u64,
}
impl Info {
    /// From `_BIF`'s first five integers.
    pub fn from_bif(numbers: &[u64]) -> Option<Self> {
        let n = numbers.get(..5)?;
        (n[0] <= 1).then_some(Self { unit: n[0], design: n[1], last_full: n[2], design_voltage: n[4] })
    }
}
/// `_BST`: state (bit 0 discharging, 1 charging, 2 critical), present rate, remaining capacity, present voltage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub state: u64,
    pub rate: u64,
    pub remaining: u64,
    pub voltage: u64,
}
impl Status {
    pub fn from_bst(numbers: &[u64]) -> Option<Self> {
        let n = numbers.get(..4)?;
        Some(Self { state: n[0], rate: n[1], remaining: n[2], voltage: n[3] })
    }
}
fn known(value: u64) -> Option<u64> {
    (value != UNKNOWN).then_some(value)
}
fn charge(value: u64) -> Option<u32> {
    known(value).filter(|v| (1..u16::MAX as u64).contains(v)).map(|v| v as u32)
}

/// One reading. `battery` is None when `_STA` says no battery is in; `adapter` None when there is no `_PSR`.
pub fn snapshot(battery: Option<(Info, Status)>, adapter: Option<bool>, started_ns: u64, finished_ns: u64, generation: u64) -> Snapshot {
    let mut s = Snapshot { started_ns, finished_ns, generation, ..Snapshot::default() };
    if let Some(online) = adapter {
        s.valid |= ADAPTER_ONLINE;
        if online {
            s.flags |= ADAPTER_ONLINE;
        }
    }
    let Some((info, status)) = battery else { return s };
    if let (Some(remaining), Some(full)) = (known(status.remaining), known(info.last_full).filter(|&f| f != 0)) {
        s.valid |= CAPACITY;
        s.capacity_percent = (remaining.saturating_mul(100) / full).min(100) as u32;
    }
    let voltage = known(status.voltage).filter(|v| (1..u16::MAX as u64).contains(v));
    if let Some(mv) = voltage {
        s.valid |= VOLTAGE;
        s.voltage_mv = mv as u32;
    }
    let magnitude = match (info.unit, known(status.rate), voltage) {
        (1, Some(ma), _) => Some(ma),
        (0, Some(mw), Some(mv)) => Some(mw.saturating_mul(1000) / mv),
        _ => None,
    };
    if let Some(ma) = magnitude.filter(|&ma| ma <= i16::MAX as u64) {
        s.valid |= CURRENT;
        s.current_ma = if status.state & 1 != 0 { -(ma as i32) } else { ma as i32 };
    }
    s.valid |= SYSTEM_CHARGING;
    if status.state & 2 != 0 {
        s.flags |= SYSTEM_CHARGING;
    }
    if info.unit == 1 {
        if let Some(mah) = charge(info.last_full) {
            s.valid |= FULL_CHARGE;
            s.full_charge_mah = mah;
        }
        if let Some(mah) = charge(info.design) {
            s.valid |= DESIGN_CHARGE;
            s.design_charge_mah = mah;
        }
    }
    s
}

/// Reuse a completed AML batch, including its timestamps, for up to five seconds (powerd asks
/// once a second). A Notify expires it sooner. This keeps the EC quiet without relying on the
/// firmware to notify us of every discharge step.
#[derive(Default)]
pub struct Samples {
    last: Option<Snapshot>,
    number: u32,
}
impl Samples {
    pub fn cached(&self, now: u64) -> Option<Snapshot> {
        self.last.filter(|s| s.usable(now) && now - s.started_ns < 5_000_000_000)
    }
    pub fn invalidate(&mut self) {
        self.last = None;
    }
    pub fn finish(&mut self, run: u64, started: u64, finished: u64, pack: Option<(Info, Status)>, adapter: Option<bool>) -> Snapshot {
        // Generation identifies a batch, not a Notify. Re-stamping the same generation violates
        // powerd's immutable-source contract even if every measured value is unchanged.
        self.number = self.number.checked_add(1).expect("battery sample count");
        let s = snapshot(pack, adapter, started, finished, dross_rt::service::generation(run, self.number));
        // A batch that exceeded powerd's sampling window is not a measurement. Reply "no batch"
        // rather than making the client retire its source; it will retry, without refreshing old data.
        self.last = s.usable(finished).then_some(s);
        self.last.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_notifies_and_owner_restart_feed_the_powerd_cache() {
        use powerd::events::{Availability::Available, Cache, Input};

        let mut client = Cache::new();
        let mut producer = Samples::default();
        let mut accept = |sample: Snapshot, now| {
            let event = client.update(Input::Snapshot(round_trip(sample)), now).unwrap();
            assert_eq!(event.availability, Available);
            event.revision
        };
        let boot = producer.finish(1, 1, 99, None, Some(true));
        let revision = accept(boot, 101);
        assert_eq!(accept(producer.cached(200).unwrap(), 200), revision, "identical cached batch");
        assert_eq!(producer.cached(5_000_000_001), None, "no Notify needed");
        let second = producer.finish(1, 5_000_000_002, 5_000_000_099, None, Some(true));
        assert!(accept(second, second.finished_ns) > revision);

        producer.invalidate();
        assert_eq!(producer.cached(second.finished_ns), None);
        let off = producer.finish(1, second.finished_ns + 1, second.finished_ns + 10, None, Some(false));
        accept(off, off.finished_ns);
        let mut next_run = Samples::default();
        let restart = next_run.finish(2, off.finished_ns, off.finished_ns + 1, None, Some(false));
        assert!(restart.generation > off.generation);
        accept(restart, restart.finished_ns);
    }

    #[test]
    fn slow_start_does_not_publish_an_out_of_window_batch() {
        let mut producer = Samples::default();
        let end = 1 + powerd::battery::MAX_WINDOW_NS + 1;
        assert_eq!(round_trip(producer.finish(1, 1, end, None, Some(true))), Snapshot::default());
        assert!(producer.cached(end).is_none());
        assert!(producer.finish(1, end + 1, end + 2, None, Some(true)).usable(end + 2));
    }

    fn round_trip(s: Snapshot) -> Snapshot {
        let wire = powerd::smc::reply(7, s);
        powerd::smc::parse_reply(&wire, 0, 7).expect("powerd takes it")
    }

    #[test]
    fn the_vaios_battery_charging_on_ac_in_mw() {
        // What the C1MSX's _BIF/_BST give for the EC values in acpi-runtime/tests/vaio_c1msx.rs.
        let info = Info::from_bif(&[0, 20000, 19000, 0, 11100, 0, 120, 0, 10]).unwrap();
        let status = Status::from_bst(&[2, 9600, 15000, 12000]).unwrap();
        let s = round_trip(snapshot(Some((info, status)), Some(true), 10, 20, 3));
        assert_eq!(s.valid, ADAPTER_ONLINE | CAPACITY | VOLTAGE | CURRENT | SYSTEM_CHARGING);
        assert_eq!(s.flags, ADAPTER_ONLINE | SYSTEM_CHARGING);
        assert_eq!((s.capacity_percent, s.voltage_mv, s.current_ma), (78, 12000, 800));
        assert_eq!(s.valid & (FULL_CHARGE | DESIGN_CHARGE), 0, "no mAh from mWh");
    }
    #[test]
    fn discharging_is_a_negative_current_and_unknowns_stay_out() {
        let info = Info::from_bif(&[0, 20000, 19000, 0, 11100]).unwrap();
        let s = round_trip(snapshot(Some((info, Status::from_bst(&[1, 10350, 9500, 11500]).unwrap())), Some(false), 1, 2, 1));
        assert_eq!((s.capacity_percent, s.current_ma, s.flags), (50, -900, 0));
        let s = round_trip(snapshot(Some((info, Status { state: 1, rate: UNKNOWN, remaining: UNKNOWN, voltage: UNKNOWN })), None, 1, 2, 1));
        assert_eq!(s.valid, SYSTEM_CHARGING, "nothing but the state is known");
    }
    #[test]
    fn a_battery_in_ma_gives_its_capacities_and_its_rate_directly() {
        let info = Info::from_bif(&[1, 4000, 3600, 1, 7400]).unwrap();
        let s = round_trip(snapshot(Some((info, Status::from_bst(&[2, 1200, 3600, 8000]).unwrap())), Some(true), 1, 2, 1));
        assert_eq!((s.capacity_percent, s.current_ma, s.full_charge_mah, s.design_charge_mah), (100, 1200, 3600, 4000));
    }
    #[test]
    fn no_battery_leaves_only_the_adapter_and_odd_values_are_refused() {
        let s = round_trip(snapshot(None, Some(true), 1, 2, 1));
        assert_eq!((s.valid, s.flags), (ADAPTER_ONLINE, ADAPTER_ONLINE));
        assert_eq!(Info::from_bif(&[2, 1, 1, 1, 1]), None, "unit 2 does not exist");
        assert_eq!(Info::from_bif(&[0, 1, 1]), None);
        // A current too large for the wire is left out rather than clipped.
        let info = Info::from_bif(&[1, 4000, 3600, 1, 7400]).unwrap();
        let s = round_trip(snapshot(Some((info, Status::from_bst(&[1, 40000, 100, 8000]).unwrap())), None, 1, 2, 1));
        assert_eq!(s.valid & CURRENT, 0);
    }
}
