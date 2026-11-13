extern crate std;
use super::radio::*;
use std::{collections::VecDeque, vec, vec::Vec};

const INFO: [u8; 6] = [4, b'u', b'i', b'3', b'2', 0xc0];
struct Fake {
    now: u64,
    script: VecDeque<(Action, Result<Completion, Fault>, u64)>,
    commands: Vec<Command>,
}
impl Fake {
    fn new(script: Vec<(Action, Result<Completion, Fault>, u64)>) -> Self {
        Self {
            now: 1,
            script: script.into(),
            commands: Vec::new(),
        }
    }
    fn run(&mut self, engine: &mut Engine) -> Reply {
        for _ in 0..8 {
            let before = self.commands.len();
            let step = engine.step(self);
            assert!(self.commands.len() - before <= 1);
            assert_eq!(step.transaction, self.commands.len() != before);
            if let Some((_, reply)) = step.reply {
                return reply;
            }
        }
        panic!("bounded operation did not finish")
    }
}
impl Source for Fake {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
        assert!(self.now < deadline);
        self.commands.push(command);
        let (action, result, finished) = self
            .script
            .pop_front()
            .expect("unexpected native transaction");
        assert_eq!(command.action(), action);
        self.now = finished;
        result
    }
}
fn request(operation: Operation) -> Request {
    Request {
        operation,
        id: 1,
        deadline: 1000,
    }
}
fn preflight(mode: u32, level: u32) -> Vec<(Action, Result<Completion, Fault>, u64)> {
    vec![
        (Action::Metadata, Ok(Completion::Metadata(INFO)), 2),
        (Action::QueryMode, Ok(Completion::Value(mode)), 3),
        (
            if mode & 1 != 0 {
                Action::QueryOutput
            } else {
                Action::QueryInput
            },
            Ok(Completion::Value(level)),
            4,
        ),
    ]
}

#[test]
fn exact_profile_is_required_without_guessing_board_or_pin_alias() {
    assert!(profile_matches(
        Some(0x8112),
        Some("apple,j413"),
        Some(PROFILE)
    ));
    for (chip, board, profile) in [
        (None, Some(BOARD), Some(PROFILE)),
        (Some(0x8112), Some("apple,j415"), Some(PROFILE)),
        (Some(CHIP), Some(BOARD), Some("gP13")),
        (Some(CHIP), Some(BOARD), None),
    ] {
        assert!(!profile_matches(chip, board, profile));
    }
}
#[test]
fn native_transcripts_use_decimal13_rw_query_and_exact_little_endian_selectors() {
    for (action, operation, size, write_size, payload) in [
        (Action::Metadata, 0x13, 0, 0, None),
        (Action::QueryMode, 0x20, 4, 4, Some([0, 0, 0, 3])),
        (Action::QueryInput, 0x20, 4, 4, Some([0, 0, 0, 2])),
        (Action::QueryOutput, 0x20, 4, 4, Some([0, 0, 0, 1])),
        (Action::WriteHigh, 0x11, 4, 0, Some([1, 0, 0, 1])),
    ] {
        let command = action.command();
        let message = command.message(9).unwrap();
        assert_eq!(message >> 32, 0x67503064); // gP0d; gP13 would be 0x67503133.
        assert_eq!(message & 255, operation);
        assert_eq!((message >> 12) & 15, 9);
        assert_eq!((message >> 16) & 255, size);
        assert_eq!((message >> 24) & 255, write_size);
        assert_eq!(command.payload(), payload);
        assert_eq!(command.message(16), None);
    }
}
#[test]
fn native_query_count_and_identity_are_checked_but_write_reply_is_status_only() {
    let query = Action::QueryOutput.command();
    let reply = (1 << 32) | (4 << 16) | (3 << 12);
    assert_eq!(query.decode(3, reply, None), Ok(Completion::Value(1)));
    // Reply WSIZE is not part of the eight-bit SMC_SIZE byte count.
    assert_eq!(
        query.decode(3, reply | (4 << 24), None),
        Ok(Completion::Value(1))
    );
    assert_eq!(query.decode(2, reply, None), Err(Fault::Correlation));
    for size in [0, 1, 3, 5, 255] {
        assert_eq!(
            query.decode(3, (1 << 32) | (size << 16) | (3 << 12), None),
            Err(Fault::Length)
        );
    }
    assert_eq!(
        query.decode(3, reply | 0x84, None),
        Err(Fault::Firmware(0x84))
    );
    assert_eq!(
        Action::Metadata.command().decode(3, 3 << 12, None),
        Err(Fault::Metadata)
    );
    assert_eq!(
        Action::Metadata.command().decode(3, 3 << 12, Some(INFO)),
        Ok(Completion::Metadata(INFO))
    );
    assert_eq!(
        Action::WriteHigh.command().decode(3, 3 << 12, None),
        Ok(Completion::Written)
    );
    assert_eq!(
        Action::WriteHigh
            .command()
            .decode(3, (7 << 16) | (3 << 12), None),
        Ok(Completion::Written)
    );
}
#[test]
fn read_state_queries_actual_direction_then_input_or_output_without_level_write() {
    for (mode, level) in [(0, 0), (2, 1), (1, 0), (3, 1)] {
        let mut engine = Engine::new();
        engine.begin(request(Operation::ReadState), 1).unwrap();
        let mut fake = Fake::new(preflight(mode, level));
        let reply = fake.run(&mut engine);
        assert_eq!(reply.status, Status::Ok);
        let observation = reply.observation.unwrap();
        assert_eq!((observation.raw_mode, observation.raw_level), (mode, level));
        assert_eq!((observation.started_ns, observation.finished_ns), (1, 4));
        assert!(
            !fake
                .commands
                .iter()
                .any(|c| c.action() == Action::WriteHigh)
        );
    }
}
#[test]
fn ensure_on_writes_high_once_then_requires_fresh_mode_and_latch() {
    let mut script = preflight(1, 0);
    script.extend([
        (Action::WriteHigh, Ok(Completion::Written), 5),
        (Action::QueryMode, Ok(Completion::Value(3)), 6),
        (Action::QueryOutput, Ok(Completion::Value(1)), 7),
    ]);
    let mut fake = Fake::new(script);
    let mut engine = Engine::new();
    engine.begin(request(Operation::EnsureOn), 1).unwrap();
    for _ in 0..5 {
        assert!(engine.step(&mut fake).reply.is_none());
    }
    let (_, reply) = engine.step(&mut fake).reply.unwrap();
    assert_eq!(reply.status, Status::Ok);
    assert!(reply.observation.unwrap().output());
    assert!(reply.observation.unwrap().high());
    assert_eq!(
        fake.commands
            .iter()
            .filter(|c| c.action() == Action::WriteHigh)
            .count(),
        1
    );
    assert!(!engine.poisoned());
    // Monotonic idempotence still reobserves, without another write.
    engine
        .begin(
            Request {
                id: 2,
                ..request(Operation::EnsureOn)
            },
            8,
        )
        .unwrap();
    fake.script = preflight(1, 1).into();
    fake.now = 8;
    for step in &mut fake.script {
        step.2 += 10;
    }
    assert_eq!(fake.run(&mut engine).status, Status::Ok);
    assert_eq!(
        fake.commands
            .iter()
            .filter(|c| c.action() == Action::WriteHigh)
            .count(),
        1
    );
}
#[test]
fn input_mode_is_not_changed_to_output_by_ensure_on() {
    let mut fake = Fake::new(vec![
        (Action::Metadata, Ok(Completion::Metadata(INFO)), 2),
        (Action::QueryMode, Ok(Completion::Value(0)), 3),
    ]);
    let mut engine = Engine::new();
    engine.begin(request(Operation::EnsureOn), 1).unwrap();
    assert_eq!(
        fake.run(&mut engine),
        Reply {
            status: Status::NotOutput,
            observation: None,
            uncertain: false
        }
    );
    assert_eq!(fake.commands.len(), 2);
}
#[test]
fn missing_mismatched_metadata_is_sticky_unavailable_without_guessing_formats() {
    for info in [
        [8, b'u', b'i', b'3', b'2', 0xc0],
        [4, b'i', b'o', b'f', b't', 0xc0],
        [4, b'u', b'i', b'3', b'2', 0x80],
        [4, b'u', b'i', b'3', b'2', 0x40],
    ] {
        let mut fake = Fake::new(vec![(Action::Metadata, Ok(Completion::Metadata(info)), 2)]);
        let mut engine = Engine::new();
        engine.begin(request(Operation::EnsureOn), 1).unwrap();
        assert_eq!(fake.run(&mut engine).status, Status::UnavailableMetadata);
        assert!(engine.poisoned());
        assert_eq!(
            engine
                .begin(
                    Request {
                        id: 2,
                        ..request(Operation::ReadState)
                    },
                    3
                )
                .unwrap_err()
                .status,
            Status::Poisoned
        );
        assert!(!engine.step(&mut fake).transaction);
        assert_eq!(fake.commands.len(), 1);
    }
    let mut fake = Fake::new(vec![(Action::Metadata, Err(Fault::Firmware(0x84)), 2)]);
    let mut engine = Engine::new();
    engine.begin(request(Operation::ReadState), 1).unwrap();
    assert_eq!(fake.run(&mut engine).status, Status::UnavailableMetadata);
}
#[test]
fn unknown_mode_level_or_reply_count_cannot_become_a_state_or_high_write() {
    for (mode, level) in [(4, 0), (1, 2), (u32::MAX, 1)] {
        let mut fake = Fake::new(preflight(mode, level));
        let mut engine = Engine::new();
        engine.begin(request(Operation::EnsureOn), 1).unwrap();
        assert_eq!(fake.run(&mut engine).status, Status::Hardware);
        assert!(engine.poisoned());
        assert!(
            !fake
                .commands
                .iter()
                .any(|c| c.action() == Action::WriteHigh)
        );
    }
    for fault in [Fault::Correlation, Fault::Length] {
        let mut fake = Fake::new(vec![
            (Action::Metadata, Ok(Completion::Metadata(INFO)), 2),
            (Action::QueryMode, Err(fault), 3),
        ]);
        let mut engine = Engine::new();
        engine.begin(request(Operation::EnsureOn), 1).unwrap();
        assert_eq!(fake.run(&mut engine).status, Status::Hardware);
        assert!(engine.poisoned());
    }
}
#[test]
fn every_post_write_failure_retains_uncertainty_and_has_no_rollback_retry_or_off() {
    for stage in 0..3 {
        let mut script = preflight(1, 0);
        let mut after = [
            (Action::WriteHigh, Ok(Completion::Written), 5),
            (Action::QueryMode, Ok(Completion::Value(1)), 6),
            (Action::QueryOutput, Ok(Completion::Value(1)), 7),
        ];
        after[stage].1 = Err(Fault::Firmware(0x84));
        script.extend(after);
        let mut fake = Fake::new(script);
        let mut engine = Engine::new();
        engine.begin(request(Operation::EnsureOn), 1).unwrap();
        let reply = fake.run(&mut engine);
        assert!(reply.uncertain);
        assert!(engine.poisoned());
        assert_eq!(
            engine
                .begin(
                    Request {
                        id: 2,
                        ..request(Operation::ReadState)
                    },
                    8
                )
                .unwrap_err()
                .status,
            Status::Poisoned
        );
        let count = fake.commands.len();
        assert!(!engine.step(&mut fake).transaction);
        assert_eq!(fake.commands.len(), count);
        assert_eq!(
            fake.commands
                .iter()
                .filter(|c| c.action() == Action::WriteHigh)
                .count(),
            1
        );
    }
    let mut script = preflight(1, 0);
    script.extend([
        (Action::WriteHigh, Ok(Completion::Written), 5),
        (Action::QueryMode, Ok(Completion::Value(1)), 6),
        (Action::QueryOutput, Ok(Completion::Value(0)), 7),
    ]);
    let mut fake = Fake::new(script);
    let mut engine = Engine::new();
    engine.begin(request(Operation::EnsureOn), 1).unwrap();
    let reply = fake.run(&mut engine);
    assert_eq!(reply.status, Status::Hardware);
    assert!(reply.uncertain);
}
#[test]
fn before_and_after_every_transaction_obeys_one_caller_deadline_and_monotonic_clock() {
    for (before, after, expected) in [
        (1000, 1000, Status::TimedOut),
        (1, 1000, Status::TimedOut),
        (1, 0, Status::Hardware),
    ] {
        let mut fake = Fake::new(vec![(
            Action::Metadata,
            Ok(Completion::Metadata(INFO)),
            after,
        )]);
        let mut engine = Engine::new();
        engine.begin(request(Operation::ReadState), 1).unwrap();
        fake.now = before;
        assert_eq!(fake.run(&mut engine).status, expected);
        assert!(engine.poisoned());
        assert_eq!(fake.commands.len(), usize::from(before < 1000));
    }
    let mut script = preflight(1, 0);
    script.push((Action::WriteHigh, Ok(Completion::Written), 1000));
    let mut fake = Fake::new(script);
    let mut engine = Engine::new();
    engine.begin(request(Operation::EnsureOn), 1).unwrap();
    let reply = fake.run(&mut engine);
    assert_eq!(reply.status, Status::TimedOut);
    assert!(reply.uncertain);
}
#[test]
fn exact_private_wire_rejects_handles_operands_replays_and_expired_requests() {
    let request = request(Operation::ReadState);
    let bytes = request.encode().unwrap();
    assert_eq!(Request::decode(&bytes, 0, 1), Some(request));
    assert_eq!(Request::decode(&bytes, 1, 1), None);
    assert_eq!(Request::decode(&bytes[..31], 0, 1), None);
    assert_eq!(Request::decode(&bytes, 0, 1000), None);
    for (at, value) in [(0, 0), (4, 3), (6, 1), (8, 0), (24, 13)] {
        let mut b = bytes;
        b[at] = value;
        assert_eq!(Request::decode(&b, 0, 1), None);
    }
    let mut engine = Engine::new();
    engine.begin(request, 1).unwrap();
    assert_eq!(
        engine
            .begin(Request { id: 2, ..request }, 2)
            .unwrap_err()
            .status,
        Status::Busy
    );
    let mut fake = Fake::new(preflight(1, 1));
    fake.run(&mut engine);
    assert_eq!(
        engine.begin(request, 5).unwrap_err().status,
        Status::Malformed
    );
    assert_eq!(
        engine
            .begin(
                Request {
                    id: 2,
                    deadline: u64::MAX,
                    ..request
                },
                5
            )
            .unwrap_err()
            .status,
        Status::TimedOut
    );
}
#[test]
fn replies_bind_id_operation_time_shape_and_do_not_forge_high_or_quiescence() {
    let request = request(Operation::EnsureOn);
    let reply = Reply {
        status: Status::Ok,
        observation: Some(Observation {
            raw_mode: 1,
            raw_level: 1,
            started_ns: 1,
            finished_ns: 4,
        }),
        uncertain: false,
    };
    let bytes = reply.encode(request);
    assert_eq!(Reply::decode(&bytes, 0, request, 5), Some(reply));
    assert_eq!(
        Reply::decode(&bytes, 0, Request { id: 2, ..request }, 5),
        None
    );
    assert_eq!(
        Reply::decode(
            &bytes,
            0,
            Request {
                operation: Operation::ReadState,
                ..request
            },
            5
        ),
        None
    );
    assert_eq!(Reply::decode(&bytes, 1, request, 5), None);
    assert_eq!(Reply::decode(&bytes, 0, request, 3), None);
    assert_eq!(Reply::decode(&bytes, 0, request, 1000), None);
    for (at, value) in [(20, 1), (24, 5), (40, 0), (44, 0)] {
        let mut b = bytes;
        b[at] = value;
        assert_eq!(Reply::decode(&b, 0, request, 5), None);
    }
    let error = Reply {
        status: Status::Hardware,
        observation: None,
        uncertain: true,
    };
    assert_eq!(
        Reply::decode(&error.encode(request), 0, request, 5),
        Some(error)
    );
}

#[test]
fn ensure_off_writes_low_once_then_requires_output_and_low_latch() {
    let mut script = preflight(1, 1);
    script.extend([
        (Action::WriteLow, Ok(Completion::Written), 5),
        (Action::QueryMode, Ok(Completion::Value(3)), 6),
        (Action::QueryOutput, Ok(Completion::Value(0)), 7),
    ]);
    let mut fake = Fake::new(script);
    let mut engine = Engine::new();
    engine.begin(request(Operation::EnsureOff), 1).unwrap();
    let reply = fake.run(&mut engine);
    assert_eq!(reply.status, Status::Ok);
    assert!(reply.observation.unwrap().output());
    assert!(!reply.observation.unwrap().high());
    let low = |f: &Fake| f.commands.iter().filter(|c| c.action() == Action::WriteLow).count();
    assert_eq!(low(&fake), 1);
    assert_eq!(fake.commands.iter().filter(|c| c.action() == Action::WriteHigh).count(), 0);
    assert_eq!(Action::WriteLow.command().payload(), Some((1u32 << 24).to_le_bytes()));
    // Already low: reobserve without writing.
    engine.begin(Request { id: 2, ..request(Operation::EnsureOff) }, 8).unwrap();
    fake.script = preflight(1, 0).into();
    fake.now = 8;
    for step in &mut fake.script {
        step.2 += 10;
    }
    assert_eq!(fake.run(&mut engine).status, Status::Ok);
    assert_eq!(low(&fake), 1);
    // The reply must show the low latch it promised.
    let off = Request { id: 3, ..request(Operation::EnsureOff) };
    let high = Reply { status: Status::Ok, observation: Some(Observation { raw_mode: 3, raw_level: 1, started_ns: 1, finished_ns: 2 }), uncertain: false };
    assert_eq!(Reply::decode(&high.encode(off), 0, off, 5), None);
    let low_reply = Reply { observation: Some(Observation { raw_level: 0, ..high.observation.unwrap() }), ..high };
    assert_eq!(Reply::decode(&low_reply.encode(off), 0, off, 5), Some(low_reply));
}
