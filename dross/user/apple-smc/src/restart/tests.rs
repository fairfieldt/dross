extern crate std;
use super::*;
use std::{vec, vec::Vec};
struct Model {
    ledger: Vec<Action>,
    times: Vec<u64>,
    clock: usize,
    fail: Option<Action>,
    metadata: [u8; 6],
    pmu: Vec<bool>,
}
impl Source for Model {
    fn now(&mut self) -> u64 {
        let n = self.times[self.clock.min(self.times.len() - 1)];
        self.clock += 1;
        n
    }
    fn transaction(&mut self, c: Command, _: u64) -> Result<Completion, Fault> {
        self.ledger.push(c.action());
        if self.fail == Some(c.action()) {
            return Err(Fault::Firmware(1));
        }
        Ok(if c.action() == Action::Metadata {
            Completion::Metadata(self.metadata)
        } else {
            Completion::Written
        })
    }
    fn pmu(&mut self, power_off: bool, _: u64) -> Result<(), Fault> {
        self.pmu.push(power_off);
        Ok(())
    }
}
fn model() -> Model {
    Model {
        ledger: vec![],
        times: (10..18).collect(),
        clock: 0,
        fail: None,
        metadata: [4, b'c', b'h', b'8', b'*', 0x40],
        pmu: vec![],
    }
}
fn request() -> Request {
    Request {
        epoch: 77,
        deadline: 1000,
        drained: false,
    }
}
#[test]
fn fixed_restart_warning_then_action_and_no_replay() {
    let mut source = model();
    let mut e = Engine::new();
    assert_eq!(e.run(&mut source, request()), Status::CommandAcknowledged);
    assert_eq!(
        source.ledger,
        vec![Action::Metadata, Action::Warning, Action::Restart]
    );
    assert_eq!(e.state(), State::Retained(Action::Restart));
    assert_eq!(e.run(&mut source, request()), Status::Busy);
    assert_eq!(source.ledger.len(), 3);
}
#[test]
fn source_fourcc_and_native_sram_layout_are_exact() {
    for id in 0..16 {
        for (action, op, size, payload) in [
            (Action::Metadata, 0x13, 0, None),
            (Action::Warning, 0x11, 4, Some(*b"tser")),
            (Action::Restart, 0x11, 4, Some(*b"arhp")),
        ] {
            let c = action.command();
            assert_eq!(c.payload(), payload);
            let message = c.message(id).unwrap();
            assert_eq!(message >> 32, 0x4d425345);
            assert_eq!(message & 255, op);
            assert_eq!((message >> 16) & 255, size);
            assert_eq!((message >> 12) & 15, id as u64);
            assert!(c.decode(id, (id as u64) << 12, None).is_ok() == (action != Action::Metadata));
            assert_eq!(
                c.decode(id, ((id.wrapping_add(1) & 15) as u64) << 12, None),
                Err(Fault::Correlation)
            );
        }
    }
    assert!(Action::Restart.command().message(16).is_none());
}
#[test]
fn wrong_size_or_unwritable_metadata_never_writes_mbse() {
    for info in [
        [0, 0, 0, 0, 0, 0x40],
        [8, 0, 0, 0, 0, 0x40],
        [4, 0, 0, 0, 0, 0x80],
        [4, 0, 0, 0, 0, 0],
    ] {
        let mut s = model();
        s.metadata = info;
        let mut e = Engine::new();
        assert_eq!(e.run(&mut s, request()), Status::Unsupported);
        assert_eq!(s.ledger, vec![Action::Metadata]);
        assert_eq!(e.state(), State::Retained(Action::Metadata));
    }
}
#[test]
fn every_explicit_command_failure_stops_before_next_action() {
    for (action, count) in [
        (Action::Metadata, 1),
        (Action::Warning, 2),
        (Action::Restart, 3),
    ] {
        let mut s = model();
        s.fail = Some(action);
        let mut e = Engine::new();
        assert_eq!(e.run(&mut s, request()), Status::Hardware);
        assert_eq!(s.ledger.len(), count);
        assert_eq!(e.state(), State::Retained(action));
        assert_eq!(e.run(&mut s, request()), Status::Busy);
    }
}
#[test]
fn original_deadline_or_clock_fault_at_every_boundary_stops_and_retains() {
    for index in 1..8 {
        for late in [false, true] {
            let mut s = model();
            s.times[index] = if late { 1000 } else { 0 };
            let mut e = Engine::new();
            assert_eq!(e.run(&mut s, request()), Status::TimedOut);
            let count = match index {
                1 => 0,
                2 | 3 => 1,
                // 5: before the PMU cells; 6: before the final command.
                4..=6 => 2,
                _ => 3,
            };
            assert_eq!(s.ledger.len(), count);
            assert_ne!(e.state(), State::Ready);
            assert_eq!(e.run(&mut s, request()), Status::Busy);
        }
    }
}
#[test]
fn invalid_request_or_profile_has_no_terminal_command() {
    let mut s = model();
    let mut e = Engine::new();
    assert_eq!(
        e.run(
            &mut s,
            Request {
                epoch: 0,
                ..request()
            }
        ),
        Status::Invalid
    );
    assert!(s.ledger.is_empty());
    assert_eq!(e.state(), State::Ready);
    assert!(!profile_matches(Some(0x8112), Some("apple,j415")));
    assert!(!profile_matches(Some(0x8103), Some("apple,j413")));
}
#[test]
fn expiry_between_valid_frame_and_engine_entry_still_consumes_terminal_custody() {
    let mut s = model();
    s.times = (1000..1007).collect();
    let mut e = Engine::new();
    assert_eq!(e.run(&mut s, request()), Status::TimedOut);
    assert!(s.ledger.is_empty());
    assert_ne!(e.state(), State::Ready);
    assert_eq!(e.run(&mut s, request()), Status::Busy);
}
#[test]
fn power_off_warns_then_turns_off_with_linux_fourccs() {
    let mut source = model();
    let mut e = Engine::new();
    assert_eq!(e.run_kind(&mut source, request(), Kind::PowerOff), Status::CommandAcknowledged);
    assert_eq!(source.ledger, vec![Action::Metadata, Action::OffWarning, Action::Off]);
    assert_eq!(Action::OffWarning.command().payload(), Some(*b"wffo"));
    assert_eq!(Action::Off.command().payload(), Some(*b"1ffo"));
    assert_eq!(Action::Off.command().message(3).unwrap() & 0xffff_ffff, (4 << 16) | (3 << 12) | 0x11);
    // One sequence per boot, whichever was asked for first.
    assert_eq!(e.run_kind(&mut source, request(), Kind::Restart), Status::Busy);
    assert_eq!(source.ledger.len(), 3);
}
#[test]
fn failed_off_warning_never_sends_off() {
    let mut source = model();
    source.fail = Some(Action::OffWarning);
    assert_eq!(Engine::new().run_kind(&mut source, request(), Kind::PowerOff), Status::Hardware);
    assert_eq!(source.ledger, vec![Action::Metadata, Action::OffWarning]);
}
#[test]
fn routes_name_the_sequence() {
    let r = request();
    for (kind, route) in [(Kind::Restart, Route::Smc), (Kind::PowerOff, Route::SmcOff)] {
        assert_eq!(kind.route(), route);
        assert_eq!(Request::decode(&r.encode(route), 0, route, 10), Some(r));
    }
    assert_eq!(Request::decode(&r.encode(Route::SmcOff), 0, Route::Smc, 10), None);
}
#[test]
fn pmu_cells_are_written_once_before_the_final_command() {
    for (kind, off) in [(Kind::Restart, false), (Kind::PowerOff, true)] {
        let mut source = model();
        assert_eq!(Engine::new().run_kind(&mut source, request(), kind), Status::CommandAcknowledged);
        assert_eq!(source.pmu, vec![off]);
    }
    let mut source = model();
    source.fail = Some(Action::Warning);
    assert_eq!(Engine::new().run_kind(&mut source, request(), Kind::Restart), Status::Hardware);
    assert!(source.pmu.is_empty());
}
