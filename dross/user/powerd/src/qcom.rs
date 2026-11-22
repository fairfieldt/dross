// SPDX-License-Identifier: GPL-2.0-or-later
//! The PMI8998's fuel gauge and charger (OnePlus 6 and 6T) as powerd's battery source, read through the kernel's three
//! read-only PMIC battery grants (`resource/qcom-pmic-{revid,charger,fg}-read`). Reads only: no charger control.
//!
//! Every PMIC register read is in `Pmic::read` (pmi8998_battery::Reader). When the SPMI bus service serves powerd a
//! range of the PMIC instead of the raw grants (ARCHITECTURE.md Phase 5.6), only that changes.
extern crate alloc;
use crate::battery::{self, Snapshot};
use crate::source::Source;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use pmi8998_battery::decode::{State, Summary};

/// A new sample at most this often; between them the last answers. Inside battery::MAX_AGE_NS, so a reading is fresh
/// until the next. The gauge's percent moves by one in minutes at a phone's currents.
const SAMPLE_NS: u64 = 10_000_000_000;

/// PMIC reads through the three battery grants, in the order of `pmi8998_battery::GRANTS`.
pub struct Pmic([Handle; 3]);
impl pmi8998_battery::Reader for Pmic {
    type Error = Error;
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Error> {
        let read = pmi8998_battery::Read { address, bytes: out.len() as u8 };
        let grant = pmi8998_battery::grant_for(read).ok_or(Error::InvalidArgs)?;
        let flat = (pmi8998_battery::SLAVE as u64) << 16 | address as u64;
        let value = sys::pmic(self.0[grant], dross_rt::abi::pmic::READ, flat, out.len() as u64)?;
        out.copy_from_slice(&value.to_le_bytes()[..out.len()]);
        Ok(())
    }
}
impl Pmic {
    /// The grants from powerd's bootstrap, if it has all three.
    pub fn from_bootstrap(b: &Bootstrap) -> Option<Self> {
        let mut grants = [Handle(0); 3];
        for (slot, (name, _, _)) in grants.iter_mut().zip(pmi8998_battery::GRANTS) {
            *slot = b.handle(&alloc::format!("resource/{name}"))?;
        }
        Some(Self(grants))
    }
}

/// A battery reading from one checked sample, or one with nothing valid when the sample fails its checks (the gauge
/// not ready, a shadow mismatch, not a PMI8998). Current is positive into the battery, as the SMC reports it.
pub fn snapshot(summary: &Summary, started_ns: u64, finished_ns: u64, generation: u64) -> Snapshot {
    let mut s = Snapshot { started_ns, finished_ns, generation, ..Snapshot::default() };
    if summary.problem().is_some() {
        return s;
    }
    let gauge = &summary.gauge;
    let charger = &summary.charger;
    s.capacity_percent = u32::from(gauge.percent());
    s.voltage_mv = gauge.microvolts() / 1000;
    s.current_ma = -(gauge.microamps() / 1000);
    s.temperature_mc = gauge.decicelsius() * 100;
    s.valid = battery::CAPACITY | battery::VOLTAGE | battery::CURRENT | battery::TEMPERATURE | battery::CHARGER_PRESENT
        | battery::ADAPTER_ONLINE | battery::SYSTEM_CHARGING | battery::SYSTEM_FULL;
    let mut flag = |bit: u32, on: bool| {
        if on {
            s.flags |= bit;
        }
    };
    flag(battery::CHARGER_PRESENT, charger.usb_present());
    flag(battery::ADAPTER_ONLINE, charger.usb_online() || charger.dc_online());
    // As the phones' status bar always took it: the stock state, and a fast-charge
    // current above zero, which the charger's taper phase reports as charging without one.
    flag(battery::SYSTEM_CHARGING, charger.state() == State::Charging && charger.fcc_ma() > 0);
    flag(battery::SYSTEM_FULL, charger.state() == State::Full);
    s
}

/// The PMIC as powerd's source: a request is answered at once, from a sample at most SAMPLE_NS old.
pub struct PmicSource {
    pmic: Option<Pmic>,
    last: Option<Snapshot>,
    generation: u64,
    answer: Option<Snapshot>,
}
impl PmicSource {
    pub fn new(pmic: Pmic) -> Self {
        Self { pmic: Some(pmic), last: None, generation: 0, answer: None }
    }
}
impl Source for PmicSource {
    fn lost(&self) -> bool {
        self.pmic.is_none()
    }
    fn retire(&mut self) {
        self.pmic = None;
        self.last = None;
        self.answer = None;
    }
    fn begin(&mut self, now: u64, _deadline: u64) -> Result<(), Error> {
        let pmic = self.pmic.as_mut().ok_or(Error::PeerClosed)?;
        let reading = match self.last {
            Some(last) if now.saturating_sub(last.started_ns) < SAMPLE_NS => last,
            _ => {
                let started = sys::clock();
                let sample = pmi8998_battery::Sample::take(pmic).map_err(|_| Error::NoResources)?;
                self.generation += 1;
                let reading = snapshot(&Summary::decode(&sample), started, sys::clock(), self.generation);
                self.last = Some(reading);
                reading
            }
        };
        self.answer = Some(reading);
        Ok(())
    }
    fn pending(&self) -> bool {
        self.answer.is_some()
    }
    fn poll(&mut self, _now: u64) -> Result<Option<Snapshot>, Error> {
        Ok(self.answer.take())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use pmi8998_battery::Sample;

    /// pmi8998-battery's own "plugged" capture (its tests.rs): a phone on a computer port charging at 500 mA, PMI8998
    /// v2.0, SOC 82 %, 4110 mV, 350 mA into the battery, 34.3 C.
    const PLUGGED: &[(u16, u8)] = &[
        (0x0102, 0x00), (0x0103, 0x02), (0x0104, 0x51), (0x0105, 0x15),
        (0x4005, 0x10), (0x4009, 0xd1), (0x400a, 0xd1), (0x4010, 0x02), (0x4046, 0x80),
        (0x4105, 0x11), (0x4150, 0xcd), (0x4151, 0x04),
        (0x41a0, 0x85), (0x41a1, 0x83), (0x41a2, 0x33), (0x41a3, 0xfd),
        (0x1006, 0x02), (0x100d, 0x20), (0x1042, 0x01), (0x1060, 0x06), (0x1061, 0x14), (0x1070, 0x73), (0x1090, 0x1f),
        (0x1092, 0x28),
        (0x1307, 0x01), (0x1308, 0x01), (0x130b, 0x80), (0x130e, 0x41), (0x1310, 0x10), (0x1366, 0x02), (0x1370, 0x3c),
        (0x1607, 0x14), (0x160a, 0x01), (0x160b, 0x91), (0x1653, 0x03),
    ];
    fn reading(registers: &[(u16, u8)]) -> Snapshot {
        let sample = Sample::from_fn(|a| registers.iter().find(|(r, _)| *r == a).map_or(0, |(_, v)| *v));
        snapshot(&Summary::decode(&sample), 1, 2, 7)
    }

    #[test]
    fn a_checked_sample_reads_as_the_smc_would_report_it() {
        let r = reading(PLUGGED);
        assert_eq!(r.capacity_percent, 82);
        assert_eq!(r.voltage_mv, 4109);
        // Into the battery, positive, as the SMC's B0AC.
        assert_eq!(r.current_ma, 350);
        assert!((r.temperature_mc - 34_300).abs() <= 500, "{}", r.temperature_mc);
        assert_ne!(r.valid & battery::CAPACITY, 0);
        assert_ne!(r.flags & battery::CHARGER_PRESENT, 0);
        assert_eq!((r.generation, r.started_ns, r.finished_ns), (7, 1, 2));
    }

    fn with(changes: &[(u16, u8)]) -> Snapshot {
        let mut registers: std::vec::Vec<(u16, u8)> = PLUGGED.iter().filter(|(a, _)| changes.iter().all(|(c, _)| c != a)).copied().collect();
        registers.extend_from_slice(changes);
        reading(&registers)
    }

    #[test]
    fn charging_is_the_chargers_state_with_a_current() {
        let charging = |r: Snapshot| r.flags & battery::SYSTEM_CHARGING != 0;
        assert!(charging(reading(PLUGGED)));
        // Plugged in but full is not charging.
        let full = with(&[(0x1006, 0x05)]);
        assert!(!charging(full) && full.flags & battery::SYSTEM_FULL != 0 && full.flags & battery::ADAPTER_ONLINE != 0);
        // Unplugged: no adapter, not charging.
        let unplugged = with(&[(0x160b, 0x00), (0x1310, 0x00)]);
        assert!(!charging(unplugged) && unplugged.flags & battery::ADAPTER_ONLINE == 0);
        assert_eq!(unplugged.capacity_percent, 82);
        // The taper phase, which the stock state calls charging, with no fast-charge current (the OnePlus 6 at 100 %).
        assert!(!charging(with(&[(0x1061, 0x00)])));
    }

    #[test]
    fn a_sample_that_fails_its_checks_gives_nothing() {
        // All zeros: the revision isn't a PMI8998.
        assert_eq!(reading(&[]).valid, 0);
        // The SOC and its shadow differ.
        let mut changed: std::vec::Vec<(u16, u8)> = PLUGGED.to_vec();
        changed.retain(|(a, _)| *a != 0x400a);
        changed.push((0x400a, 0xd0));
        assert_eq!(reading(&changed).valid, 0);
    }
}
