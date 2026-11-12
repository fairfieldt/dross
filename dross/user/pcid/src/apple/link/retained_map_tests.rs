//! Same actual cold/BAR/chip Engine over synthetic state; no hardware evidence.
use super::*;
use crate::apple::link::retained_map::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum E {
    Power,
    Group,
    Prepare,
    Create,
    Map,
    ColdBegin,
    ColdCheck,
}
struct Model {
    base: BarsModel,
    events: Vec<E>,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    drift: Option<usize>,
    bad_power: Option<u8>,
    topology: retained_topology::State,
    cold_deadline: Option<u64>,
    cold_watermark: Option<u64>,
}
impl Model {
    fn identified() -> Engine<Self> {
        let mut base = BarsModel::new();
        base.masks = [0xffff0004, 0xff000004];
        base.headers[0].words[9] = 0x10001;
        base.chip_raw = 0x10074387;
        let mut e = Engine::new(Self {
            base,
            events: Vec::new(),
            fail: None,
            late: None,
            drift: None,
            bad_power: None,
            topology: retained_topology::State::new(),
            cold_deadline: None,
            cold_watermark: None,
        });
        e.bring_up(MAX_RUN_NS).unwrap();
        e.number_root_bus(MAX_RUN_NS).unwrap();
        e.size_wifi_bars(MAX_RUN_NS).unwrap();
        e.identify_chip(MAX_RUN_NS).unwrap();
        e
    }
    fn step(&mut self, event: E) -> Result<(), Fault> {
        self.events.push(event);
        self.base.core.now += 1;
        if let Some((at, time)) = self.late {
            if at == self.events.len() {
                self.base.core.now = time;
            }
        }
        if self.fail == Some(self.events.len()) {
            Err(Fault::Transport)
        } else {
            self.topology.mapping_event(event, &mut self.base.core.now)
        }
    }
    fn stores(&self) -> usize {
        self.base.stores
            + self.base.config_stores
            + self
                .base
                .core
                .events
                .iter()
                .filter(|(_, e)| matches!(e, super::super::Event::Write(_)))
                .count()
    }
}

#[path = "retained_topology_tests.rs"]
mod retained_topology;
impl Hardware for Model {
    fn now(&mut self) -> u64 {
        self.base.now()
    }
    fn wait_until(&mut self, d: u64) -> Result<(), Fault> {
        self.base.wait_until(d)
    }
    fn read(&mut self, r: Register) -> Result<u32, Fault> {
        self.base.read(r)
    }
    fn route(&mut self, i: usize) -> Result<u32, Fault> {
        self.base.route(i)
    }
    fn write(&mut self, a: Action, d: u64, c: &mut ClockGuard) -> Result<(), Fault> {
        self.base.write(a, d, c)
    }
    fn gpio_state(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.gpio_state(d)
    }
    fn radio_state(&mut self, d: u64) -> Result<RadioState, Fault> {
        self.base.radio_state(d)
    }
    fn ensure_pcie_on(&mut self, d: u64) -> Result<(), Fault> {
        self.base.ensure_pcie_on(d)
    }
    fn assert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.assert_reset(d)
    }
    fn ensure_radio_on(&mut self, d: u64) -> Result<RadioState, Fault> {
        self.base.ensure_radio_on(d)
    }
    fn deassert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.base.deassert_reset(d)
    }
}
impl ReadHost for Model {
    fn port32(&mut self, o: u16) -> Result<u32, apple::Error> {
        self.base.port32(o)
    }
    fn config32(&mut self, b: u16, o: u16) -> Result<u32, apple::Error> {
        self.base.config32(b, o)
    }
}
impl BarHardware for Model {
    fn size_word(&mut self, w: BarWord, d: u64, c: &mut ClockGuard) -> Result<WordSize, Fault> {
        self.base.size_word(w, d, c)
    }
}
impl RegisterHardware for Model {
    fn configure(&mut self, a: ConfigAction, d: u64, c: &mut ClockGuard) -> Result<(), Fault> {
        self.base.configure(a, d, c)
    }
    fn chip_id(&mut self, d: u64, c: &mut ClockGuard) -> Result<u32, Fault> {
        self.base.chip_id(d, c)
    }
}
impl MappingHardware for Model {
    fn mapping_power(&mut self, _: u64) -> Result<DartPower, Fault> {
        self.step(E::Power)?;
        Ok(DartPower {
            raw: if self.bad_power == Some(0) { 0 } else { 255 },
            measured_ns: if self.bad_power == Some(1) {
                0
            } else {
                self.base.core.now
            },
            uncertain: self.bad_power == Some(2),
        })
    }
    fn mapping_group(
        &mut self,
        _: u64,
        _: &mut ClockGuard,
    ) -> Result<(BarSnapshot, u32, u32), Fault> {
        self.step(E::Group)?;
        let mut group = BarSnapshot {
            root: self.base.headers[0],
            wifi: self.base.headers[1],
            bluetooth: self.base.headers[2],
            msi_config: self.base.core.words[Register::MsiConfig as usize],
            routes: self.base.core.routes,
        };
        let mut selector = self.base.selector;
        let mut chip = self.base.chip_raw;
        if let Some(at) = self.topology.group_drift(self.drift) {
            match at {
                0..16 => group.root.words[at] ^= 1,
                16..32 => group.wifi.words[at - 16] ^= 1,
                32..48 => group.bluetooth.words[at - 32] ^= 1,
                48..112 => group.routes[at - 48] ^= 1,
                112 => group.msi_config ^= 1,
                113 => selector ^= 4096,
                114 => chip ^= 1,
                _ => unreachable!(),
            }
        }
        Ok((group, selector, chip))
    }
    fn prepare_owned_memory(&mut self) -> Result<(), Fault> {
        self.step(E::Prepare)
    }
    fn create_retained_domain(&mut self) -> Result<(), Fault> {
        self.step(E::Create)
    }
    fn map_owned_memory(&mut self) -> Result<(), Fault> {
        self.step(E::Map)
    }
}
#[test]
fn existing_cold_history_and_original_deadline_gate_exact_order_without_new_mmio_stores() {
    let mut e = Model::identified();
    let stores = e.hardware.stores();
    let proof = e.map_retained_probe(MAX_RUN_NS).unwrap();
    assert_eq!(e.phase(), Phase::DmaMapped);
    assert!(e.retained());
    assert_eq!(proof.group, GROUP);
    assert_eq!(proof.iova, 0x4000);
    assert_eq!(proof.bytes, 0x4000);
    assert!(proof.finished_ns < MAX_RUN_NS);
    assert_eq!(e.hardware.stores(), stores);
    assert_eq!(
        e.hardware.events,
        [
            E::Power,
            E::Group,
            E::Prepare,
            E::Power,
            E::Group,
            E::Create,
            E::Power,
            E::Group,
            E::Map,
            E::Power,
            E::Group
        ]
    );
    assert_eq!(
        e.map_retained_probe(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
}
#[test]
fn every_injected_error_and_late_or_regressed_call_retains_and_blocks_all_later_operations() {
    for at in 1..=11 {
        for mode in 0..3 {
            let mut e = Model::identified();
            let stores = e.hardware.stores();
            if mode == 0 {
                e.hardware.fail = Some(at)
            } else {
                e.hardware.late = Some((at, if mode == 1 { MAX_RUN_NS } else { 0 }));
            }
            let error = e.map_retained_probe(MAX_RUN_NS).unwrap_err();
            assert!(error.retained);
            assert_eq!(e.hardware.events.len(), at);
            assert_eq!(e.hardware.stores(), stores);
            let before = e.hardware.events.clone();
            assert_eq!(
                e.map_retained_probe(MAX_RUN_NS).unwrap_err().fault,
                Fault::Reused
            );
            assert_eq!(e.hardware.events, before);
        }
    }
}
#[test]
fn all_known_function_route_selector_and_chip_anchors_remain_authoritative() {
    for at in 0..115 {
        let mut e = Model::identified();
        e.hardware.drift = Some(at);
        assert!(e.map_retained_probe(MAX_RUN_NS).is_err(), "word {at}");
        assert!(!e.hardware.events.contains(&E::Prepare));
        assert!(!e.hardware.events.contains(&E::Create));
    }
    for bad in 0..3 {
        let mut e = Model::identified();
        e.hardware.bad_power = Some(bad);
        assert!(e.map_retained_probe(MAX_RUN_NS).is_err());
        assert_eq!(e.hardware.events, [E::Power]);
    }
}
#[test]
fn no_borrowed_or_rebased_receipt_or_second_attempt() {
    let mut e = Model::identified();
    assert_eq!(
        e.map_retained_probe(MAX_RUN_NS + 1).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.events.is_empty());
    let mut e = Model::identified();
    e.identified = None;
    assert_eq!(
        e.map_retained_probe(MAX_RUN_NS).unwrap_err().fault,
        Fault::Reused
    );
    assert!(e.hardware.events.is_empty());
    let mut e = Model::identified();
    e.clock.observe(MAX_RUN_NS, MAX_RUN_NS).unwrap_err();
    assert_eq!(
        e.map_retained_probe(MAX_RUN_NS).unwrap_err().fault,
        Fault::Deadline
    );
    assert!(e.hardware.events.is_empty());
}
#[test]
fn exact_descriptor_rejects_missing_extra_or_rewritten_contract_fields() {
    use alloc::{format, string::String};
    use dross_rt::{Handle, bootstrap::Bootstrap};
    let text = VALUES
        .iter()
        .fold(String::new(), |s, (k, v)| s + &format!("{k} {v}\n"))
        + "@dma\n";
    assert!(descriptor(&Bootstrap::parse(text.as_bytes(), &[Handle(1)])));
    for (name, value) in VALUES {
        let changed = text.replace(&format!("{name} {value}\n"), &format!("{name} wrong\n"));
        assert!(!descriptor(&Bootstrap::parse(
            changed.as_bytes(),
            &[Handle(1)]
        )));
        let missing = text.replace(&format!("{name} {value}\n"), "");
        assert!(!descriptor(&Bootstrap::parse(
            missing.as_bytes(),
            &[Handle(1)]
        )));
    }
    assert!(!descriptor(&Bootstrap::parse(
        (text.clone() + "stop quiescent\n").as_bytes(),
        &[Handle(1)]
    )));
    assert!(!descriptor(&Bootstrap::parse(
        text.replace("@dma", "@dart0").as_bytes(),
        &[Handle(1)]
    )));
    assert_eq!(WINDOWS.len(), 6);
    assert_eq!(PROFILE, "j413-pcie-cold-link-v6");
    assert_eq!(VERSION, 6);
}

impl crate::apple::link::cold_deny::Hardware for Model {
    fn cold_now(&mut self) -> u64 {
        Hardware::now(self)
    }
    fn begin(&mut self, deadline: u64, floor: u64) -> Result<u64, dross_abi::Error> {
        assert_eq!(floor, self.base.core.now);
        self.cold_deadline = Some(deadline);
        self.step(E::ColdBegin)
            .map_err(|_| dross_abi::Error::TimedOut)?;
        Ok(self.base.core.now)
    }
    fn check(&mut self) -> Result<u64, dross_abi::Error> {
        self.step(E::ColdCheck)
            .map_err(|_| dross_abi::Error::TimedOut)?;
        Ok(self.cold_watermark.unwrap_or(self.base.core.now))
    }
}
#[test]
fn prepared_cold_deny_uses_same_identified_engine_deadline_without_create_map_or_new_mmio() {
    let mut e = Model::identified();
    let stores = e.hardware.stores();
    let deadline = e.deadline;
    assert_eq!(e.establish_cold_deny(MAX_RUN_NS), Ok(1));
    assert_eq!(e.deadline, deadline);
    assert_eq!(e.hardware.cold_deadline, deadline);
    assert_eq!(
        e.hardware.events,
        [E::Power, E::Group, E::ColdBegin, E::ColdCheck]
    );
    assert_eq!(e.hardware.stores(), stores);
    assert_eq!(e.phase(), Phase::ColdDenyRetained);
    assert!(e.mapped.is_none());
    assert!(e.mapping_session.is_none());
    let calls = e.hardware.events.clone();
    assert!(e.establish_cold_deny(MAX_RUN_NS).is_err());
    assert!(e.map_retained_probe(MAX_RUN_NS).is_err());
    assert_eq!(e.hardware.events, calls);
}
#[test]
fn prepared_cold_deny_refuses_wrong_phase_deadline_or_chip_receipt_before_any_hook() {
    for mode in 0..6 {
        let mut e = Model::identified();
        let deadline = if mode == 0 {
            MAX_RUN_NS + 1
        } else {
            MAX_RUN_NS
        };
        match mode {
            1 => e.phase = Phase::Preflight,
            2 => e.identified = None,
            3 => e.identified.as_mut().unwrap().selector ^= 4096,
            4 => e.identified.as_mut().unwrap().identity.raw ^= 1,
            5 => {
                e.map_retained_probe(MAX_RUN_NS).unwrap();
                e.hardware.events.clear();
            }
            _ => {}
        }
        let stores = e.hardware.stores();
        assert!(e.establish_cold_deny(deadline).is_err());
        assert!(e.hardware.events.is_empty());
        assert_eq!(e.hardware.stores(), stores);
    }
}
#[test]
fn prepared_cold_deny_revalidates_every_header_route_msi_selector_chip_and_power_anchor() {
    for drift in 0..115 {
        let mut e = Model::identified();
        e.hardware.drift = Some(drift);
        let stores = e.hardware.stores();
        assert!(e.establish_cold_deny(MAX_RUN_NS).is_err(), "drift{drift}");
        assert_eq!(e.hardware.events, [E::Power, E::Group]);
        assert_eq!(e.hardware.stores(), stores);
    }
    for power in 0..3 {
        let mut e = Model::identified();
        e.hardware.bad_power = Some(power);
        assert!(e.establish_cold_deny(MAX_RUN_NS).is_err());
        assert_eq!(e.hardware.events, [E::Power]);
    }
}
#[test]
fn prepared_cold_deny_every_failure_late_regressed_return_stops_without_legacy_fallback() {
    for at in 1..=4 {
        for mode in 0..3 {
            let mut e = Model::identified();
            let stores = e.hardware.stores();
            if mode == 0 {
                e.hardware.fail = Some(at)
            } else {
                e.hardware.late = Some((at, if mode == 1 { MAX_RUN_NS } else { 0 }))
            };
            assert!(e.establish_cold_deny(MAX_RUN_NS).is_err());
            let events = e.hardware.events.clone();
            assert_eq!(events.len(), at);
            assert!(e.map_retained_probe(MAX_RUN_NS).is_err());
            assert!(e.establish_cold_deny(MAX_RUN_NS).is_err());
            assert_eq!(e.hardware.events, events);
            assert_eq!(e.hardware.stores(), stores);
        }
    }
    let mut e = Model::identified();
    e.hardware.cold_watermark = Some(MAX_RUN_NS - 1);
    assert!(e.establish_cold_deny(MAX_RUN_NS).is_err());
    assert_eq!(
        e.hardware.events,
        [E::Power, E::Group, E::ColdBegin, E::ColdCheck]
    );
}
