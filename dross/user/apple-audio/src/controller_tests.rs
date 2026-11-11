// SPDX-License-Identifier: GPL-2.0-only
//! Actual controller-only state machine with a strict RAM write ledger.
use super::*;
use std::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Observe(Bus),
    Read(Bus, Field),
    Fence(Bus),
    Store(Bus, Action),
}
struct Fake {
    now: u64,
    states: [i2c::Snapshot; 2],
    pins: pins::Snapshot,
    power: u32,
    uncertain: bool,
    stale: bool,
    events: Vec<Event>,
    fail: Option<usize>,
    late: Option<(usize, u64)>,
    drift: Option<(usize, usize)>,
    keep_reset_bits: u32,
}
impl Fake {
    fn new() -> Self {
        Self {
            now: 100,
            states: [i2c::Snapshot {
                revision: 6,
                control: 0x904,
                status: 0x10106,
                transfer_status: 0,
                interrupt_mask: 0,
                fifo_counts: 0,
                slave_address_control: 0,
            }; 2],
            pins: pins::Snapshot {
                raw: [0x220, 0x220, 0x220, 0x220, 0x76a02],
            },
            power: 255,
            uncertain: false,
            stale: false,
            events: Vec::new(),
            fail: None,
            late: None,
            drift: None,
            keep_reset_bits: 0,
        }
    }
    fn step(&mut self, event: Event) -> Result<(), Kind> {
        self.events.push(event);
        self.now += 1;
        let at = self.events.len();
        if let Some((index, kind)) = self.drift {
            if index == at {
                match kind {
                    0 => self.pins.raw[4] |= 1,
                    1 => self.power |= 1 << 31,
                    2 => self.states[0].status ^= 1,
                    3 => self.states[1].slave_address_control = 1,
                    4 => self.states[0].control ^= 1 << 16,
                    _ => unreachable!(),
                }
            }
        }
        if let Some((index, now)) = self.late {
            if index == at {
                self.now = now;
            }
        }
        if self.fail == Some(at) {
            Err(Kind::Io)
        } else {
            Ok(())
        }
    }
    fn stores(&self) -> Vec<(Bus, Action)> {
        self.events
            .iter()
            .filter_map(|e| {
                if let Event::Store(b, a) = e {
                    Some((*b, *a))
                } else {
                    None
                }
            })
            .collect()
    }
}
fn at(bus: Bus) -> usize {
    if bus == Bus::I2c1 { 0 } else { 1 }
}
impl Hardware for Fake {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn observe(&mut self, bus: Bus, deadline: u64, clock: &mut Clock) -> Result<Admission, Kind> {
        self.step(Event::Observe(bus))?;
        clock.observe(self.now, deadline)?;
        let power = Power {
            raw: self.power,
            uncertain: self.uncertain,
            measured_ns: if self.stale { 1 } else { self.now },
        };
        Ok(Admission {
            gpio: power,
            i2c: power,
            pins: self.pins,
        })
    }
    fn read(&mut self, bus: Bus, field: Field) -> Result<u32, Kind> {
        self.step(Event::Read(bus, field))?;
        let s = self.states[at(bus)];
        Ok(match field {
            Field::Revision => s.revision,
            Field::Control => s.control,
            Field::Status => s.status,
            Field::TransferStatus => s.transfer_status,
            Field::InterruptMask => s.interrupt_mask,
            Field::FifoCounts => s.fifo_counts,
            Field::SlaveControl => s.slave_address_control,
        })
    }
    fn write(
        &mut self,
        bus: Bus,
        action: Action,
        deadline: u64,
        clock: &mut Clock,
    ) -> Result<(), Kind> {
        struct Store<'a> {
            h: &'a mut Fake,
            bus: Bus,
        }
        impl StoreIo for Store<'_> {
            fn now(&mut self) -> u64 {
                self.h.now
            }
            fn prepare_store(&mut self) -> Result<(), Kind> {
                self.h.step(Event::Fence(self.bus))
            }
            fn store(&mut self, action: Action) -> Result<(), Kind> {
                let s = &mut self.h.states[at(self.bus)];
                match action {
                    Action::MaskInterrupts => s.interrupt_mask = 0,
                    Action::ResetFifos => {
                        s.control = RESET_CONTROL & !0x600 | self.h.keep_reset_bits
                    }
                };
                // A failing store may already have affected the register.
                self.h.step(Event::Store(self.bus, action))
            }
        }
        execute_store(&mut Store { h: self, bus }, action, deadline, clock)
    }
}
const LEDGER: [(Bus, Action); 4] = [
    (Bus::I2c1, Action::MaskInterrupts),
    (Bus::I2c1, Action::ResetFifos),
    (Bus::I2c3, Action::MaskInterrupts),
    (Bus::I2c3, Action::ResetFifos),
];

#[test]
fn only_two_fixed_registers_and_source_reset_word_are_writable() {
    assert_eq!(
        (
            Action::MaskInterrupts.offset(),
            Action::MaskInterrupts.value()
        ),
        (0x18, 0)
    );
    assert_eq!(
        (Action::ResetFifos.offset(), Action::ResetFifos.value()),
        (0x1c, 0xf0f)
    );
    assert_eq!(STABLE_CONTROL, 0x9ff);
    assert_eq!(KNOWN_CONTROL, 0xfff);
}
#[test]
fn actual_engine_configures_both_controllers_without_status_fifo_pin_or_clock_writes() {
    for reset_bits in [0, 0x200, 0x400, 0x600] {
        let mut h = Fake::new();
        h.keep_reset_bits = reset_bits;
        let mut e = Engine::new(h);
        let p = e.run(10000).unwrap();
        assert_eq!(e.phase(), Phase::Configured);
        assert!(e.possibly_mutated());
        assert_eq!(e.custody().stores(), LEDGER);
        assert_eq!(p.before.map(|s| s.control), [0x904; 2]);
        assert_eq!(p.after.map(|s| s.control), [0x90f | reset_bits; 2]);
        assert_eq!(p.after.map(|s| s.status), [0x10106; 2]);
        assert_eq!(p.pins.raw[4], 0x76a02);
        for field in [
            Field::Revision,
            Field::Control,
            Field::Status,
            Field::TransferStatus,
            Field::InterruptMask,
            Field::FifoCounts,
            Field::SlaveControl,
        ] {
            assert!(e.custody().events.contains(&Event::Read(Bus::I2c1, field)));
        }
        let count = e.custody().events.len();
        assert_eq!(e.run(10000).unwrap_err().kind, Kind::Reused);
        assert_eq!(e.custody().events.len(), count);
    }
}
#[test]
fn every_preflight_field_mismatch_refuses_all_stores() {
    for bus in [Bus::I2c1, Bus::I2c3] {
        for field in 0..7 {
            let mut h = Fake::new();
            let s = &mut h.states[at(bus)];
            match field {
                0 => s.revision = 5,
                1 => s.control ^= 1,
                2 => s.status ^= 1,
                3 => s.transfer_status = 1,
                4 => s.interrupt_mask = 1,
                5 => s.fifo_counts = 1,
                6 => s.slave_address_control = 1,
                _ => unreachable!(),
            };
            let mut e = Engine::new(h);
            assert_eq!(e.run(10000).unwrap_err().kind, Kind::State);
            assert!(e.custody().stores().is_empty());
            assert!(!e.possibly_mutated());
        }
    }
}
#[test]
fn busy_jam_unknown_status_or_fifo_modes_cannot_be_recovered_by_reset() {
    for status in [
        0,
        0x10000,
        0x10107,
        0x10106 | (1 << 28),
        0x10106 | (1 << 24),
        u32::MAX,
    ] {
        let mut h = Fake::new();
        h.states[0].status = status;
        let mut e = Engine::new(h);
        assert_eq!(e.run(10000).unwrap_err().kind, Kind::State);
        assert!(e.custody().stores().is_empty());
    }
}
#[test]
fn shutdown_high_or_wrong_mode_mux_or_input_enable_blocks_before_controller_reads() {
    for pin in 0..5 {
        for bit in if pin == 4 {
            std::vec![0, 1, 5]
        } else {
            std::vec![5, 9]
        } {
            let mut h = Fake::new();
            h.pins.raw[pin] ^= 1 << bit;
            let mut e = Engine::new(h);
            assert_eq!(e.run(10000).unwrap_err().kind, Kind::Pins);
            assert!(
                !e.custody()
                    .events
                    .iter()
                    .any(|v| matches!(v, Event::Read(..) | Event::Store(..)))
            );
        }
    }
}
#[test]
fn power_or_stale_observation_blocks_before_any_controller_load() {
    for raw in [
        0,
        15,
        240,
        0x8f,
        255 | (1 << 31),
        255 | (1 << 28),
        255 | (1 << 11),
        255 | (1 << 10),
    ] {
        let mut h = Fake::new();
        h.power = raw;
        let mut e = Engine::new(h);
        assert_eq!(e.run(10000).unwrap_err().kind, Kind::Power);
        assert_eq!(e.custody().events.len(), 1);
    }
    let mut h = Fake::new();
    h.uncertain = true;
    assert_eq!(Engine::new(h).run(10000).unwrap_err().kind, Kind::Power);
    let mut h = Fake::new();
    h.stale = true;
    assert_eq!(Engine::new(h).run(10000).unwrap_err().kind, Kind::Stale);
}
#[test]
fn every_io_failure_stops_at_its_possible_effect_and_cannot_retry() {
    let mut reference = Engine::new(Fake::new());
    reference.run(10000).unwrap();
    let events = reference.custody().events.clone();
    for index in 1..=events.len() {
        let mut h = Fake::new();
        h.fail = Some(index);
        let mut e = Engine::new(h);
        let f = e.run(10000).unwrap_err();
        assert_eq!(f.kind, Kind::Io);
        assert_eq!(e.custody().events, &events[..index]);
        let actual = e.custody().stores();
        let expected: Vec<_> = events[..index]
            .iter()
            .filter_map(|v| {
                if let Event::Store(b, a) = v {
                    Some((*b, *a))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(actual, expected);
        if !expected.is_empty() {
            assert!(f.possibly_mutated);
        }
        assert_eq!(e.run(20000).unwrap_err().kind, Kind::Reused);
        assert_eq!(e.custody().events.len(), index);
    }
}
#[test]
fn every_read_guard_fence_and_possible_store_shares_sticky_deadline_history() {
    let mut reference = Engine::new(Fake::new());
    reference.run(10000).unwrap();
    let events = reference.custody().events.clone();
    for index in 1..=events.len() {
        for (now, kind) in [(10000, Kind::Deadline), (1, Kind::Clock)] {
            let mut h = Fake::new();
            h.late = Some((index, now));
            let mut e = Engine::new(h);
            let f = e.run(10000).unwrap_err();
            assert_eq!(f.kind, kind);
            assert_eq!(e.custody().events, &events[..index]);
            assert_eq!(e.run(20000).unwrap_err().kind, Kind::Reused);
            assert_eq!(e.custody().events.len(), index);
        }
    }
}
#[test]
fn fresh_guard_loss_before_each_controller_access_or_store_prevents_that_access() {
    let mut reference = Engine::new(Fake::new());
    reference.run(10000).unwrap();
    let events = reference.custody().events.clone();
    for (index, event) in events.iter().enumerate() {
        if matches!(event, Event::Observe(_)) {
            for (drift, kind) in [(0, Kind::Pins), (1, Kind::Power)] {
                let mut h = Fake::new();
                h.drift = Some((index + 1, drift));
                let mut e = Engine::new(h);
                assert_eq!(e.run(10000).unwrap_err().kind, kind);
                assert_eq!(e.custody().events.len(), index + 1);
            }
        }
    }
}
#[test]
fn post_reset_status_mode_and_control_drift_never_publish_proof() {
    let mut reference = Engine::new(Fake::new());
    reference.run(10000).unwrap();
    let events = reference.custody().events.clone();
    let last = events
        .iter()
        .rposition(|v| matches!(v, Event::Store(..)))
        .unwrap()
        + 1;
    for drift in [2, 3, 4] {
        let mut h = Fake::new();
        h.drift = Some((last, drift));
        let mut e = Engine::new(h);
        assert!(e.run(10000).is_err());
        assert!(e.possibly_mutated());
        assert_eq!(e.custody().stores(), LEDGER);
    }
}
#[test]
fn final_store_boundary_observes_fence_and_possible_effect_before_return() {
    struct Ram {
        now: u64,
        expire: bool,
        fail: bool,
        stores: usize,
    }
    impl StoreIo for Ram {
        fn now(&mut self) -> u64 {
            self.now
        }
        fn prepare_store(&mut self) -> Result<(), Kind> {
            if self.expire {
                self.now = 1000;
            }
            Ok(())
        }
        fn store(&mut self, _: Action) -> Result<(), Kind> {
            self.stores += 1;
            if self.fail {
                self.now = 1000;
                Err(Kind::Io)
            } else {
                Ok(())
            }
        }
    }
    let mut ram = Ram {
        now: 1,
        expire: true,
        fail: false,
        stores: 0,
    };
    let mut clock = Clock::new();
    assert_eq!(
        execute_store(&mut ram, Action::ResetFifos, 1000, &mut clock),
        Err(Kind::Deadline)
    );
    assert_eq!(ram.stores, 0);
    assert_eq!(clock.observe(10, 2000), Err(Kind::Deadline));
    let mut ram = Ram {
        now: 1,
        expire: false,
        fail: true,
        stores: 0,
    };
    assert_eq!(
        execute_store(&mut ram, Action::ResetFifos, 1000, &mut Clock::new()),
        Err(Kind::Deadline)
    );
    assert_eq!(ram.stores, 1);
}
