// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed J413 MSLD metadata/read engine within the sole serialized SMC owner.
//! No notification enable, GPIO, write-key or caller-selected key is available.
use dross_rt::{Error, Handle, sys};
use powerd::lid::{Reply, Request, Sample, Status, valid_deadline};

pub fn profile_matches(chip: Option<u64>, board: Option<&str>) -> bool {
    chip == Some(0x8112) && board == Some("apple,j413")
}
const KEY: u32 = u32::from_be_bytes(*b"MSLD");
/// Linux routes SMC_NOTIFICATION data[31:16]=0x7203 separately from command
/// replies and reads the state byte in data[15:8]. Here it is only discarded:
/// no sample, policy or extended deadline can arise from a notification.
pub fn known_notification(message: u64) -> bool {
    message & 0xffff_ffff & !0xf000 == 0x18 && message >> 48 == 0x7203
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Metadata,
    Read,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command(Action);
impl Command {
    pub const fn action(self) -> Action {
        self.0
    }
    pub const fn message(self, id: u8) -> Option<u64> {
        if id >= 16 {
            return None;
        }
        let (operation, size) = match self.0 {
            Action::Metadata => (0x13, 0),
            Action::Read => (0x10, 1),
        };
        Some(((KEY as u64) << 32) | (size << 16) | ((id as u64) << 12) | operation)
    }
    pub fn decode(
        self,
        id: u8,
        message: u64,
        metadata: Option<[u8; 6]>,
    ) -> Result<Completion, Fault> {
        if id >= 16 || (message >> 12) & 15 != id as u64 {
            return Err(Fault::Correlation);
        }
        if message & 255 != 0 {
            return Err(Fault::Firmware(message as u8));
        }
        match self.0 {
            Action::Metadata => metadata.map(Completion::Metadata).ok_or(Fault::Shape),
            Action::Read => {
                if metadata.is_some() || (message >> 16) & 0xff != 1 {
                    return Err(Fault::Shape);
                }
                Ok(Completion::Value((message >> 32) as u8))
            }
        }
    }
}
impl Action {
    pub const fn command(self) -> Command {
        Command(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    Metadata([u8; 6]),
    Value(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Firmware(u8),
    Shape,
    Correlation,
    Clock,
    Deadline,
}
pub trait Source {
    fn now(&mut self) -> u64;
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault>;
}
#[derive(Clone, Copy)]
struct Pending {
    request: Request,
    started: u64,
    last: u64,
    action: Action,
}
pub struct Step {
    pub transaction: bool,
    pub reply: Option<(Request, Reply)>,
}
pub struct Engine {
    pending: Option<Pending>,
    last_id: u64,
    unavailable: bool,
    poisoned: bool,
}
impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
impl Engine {
    pub const fn new() -> Self {
        Self {
            pending: None,
            last_id: 0,
            unavailable: false,
            poisoned: false,
        }
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn begin(&mut self, request: Request, now: u64) -> Result<(), Reply> {
        if self.pending() {
            return Err(Reply::error(Status::Busy));
        }
        if request.id == 0 || request.id <= self.last_id {
            return Err(Reply::error(Status::Malformed));
        }
        self.last_id = request.id;
        if self.unavailable {
            return Err(Reply::error(Status::Unavailable));
        }
        if self.poisoned {
            return Err(Reply::error(Status::Poisoned));
        }
        if !valid_deadline(now, request.deadline) {
            return Err(Reply::error(Status::TimedOut));
        }
        self.pending = Some(Pending {
            request,
            started: now,
            last: now,
            action: Action::Metadata,
        });
        Ok(())
    }
    fn fail(&mut self, pending: Pending, fault: Fault, transaction: bool) -> Step {
        let status = match fault {
            Fault::Firmware(_) => {
                self.unavailable = true;
                Status::Unavailable
            }
            Fault::Deadline => {
                self.poisoned = true;
                Status::TimedOut
            }
            _ => {
                self.poisoned = true;
                Status::Hardware
            }
        };
        Step {
            transaction,
            reply: Some((pending.request, Reply::error(status))),
        }
    }
    /// At most one actual SMC transaction per owner turn. The original caller
    /// deadline spans both metadata and value, including pre/post-I/O checks.
    pub fn step(&mut self, source: &mut impl Source) -> Step {
        let Some(mut p) = self.pending.take() else {
            return Step {
                transaction: false,
                reply: None,
            };
        };
        let now = source.now();
        if now < p.last {
            return self.fail(p, Fault::Clock, false);
        }
        if now >= p.request.deadline {
            return self.fail(p, Fault::Deadline, false);
        }
        let completion = source.transaction(p.action.command(), p.request.deadline);
        let finished = source.now();
        if finished < now {
            return self.fail(p, Fault::Clock, true);
        }
        if finished >= p.request.deadline {
            return self.fail(p, Fault::Deadline, true);
        }
        let completion = match completion {
            Ok(value) => value,
            Err(error) => return self.fail(p, error, true),
        };
        match (p.action, completion) {
            (Action::Metadata, Completion::Metadata(info)) => {
                let scalar = info[1..5] == *b"ui8 " || info[1..5] == *b"flag";
                if info[0] != 1 || !scalar || info[5] & 0x80 == 0 {
                    self.unavailable = true;
                    return Step {
                        transaction: true,
                        reply: Some((p.request, Reply::error(Status::Unavailable))),
                    };
                }
                p.action = Action::Read;
                p.last = finished;
                self.pending = Some(p);
                Step {
                    transaction: true,
                    reply: None,
                }
            }
            (Action::Read, Completion::Value(raw)) => Step {
                transaction: true,
                reply: Some((
                    p.request,
                    Reply {
                        status: Status::Ok,
                        sample: Some(Sample {
                            raw,
                            started_ns: p.started,
                            finished_ns: finished,
                        }),
                    },
                )),
            },
            _ => self.fail(p, Fault::Shape, true),
        }
    }
}
/// The endpoint is routed only to powerd, never registered as a public SMC
/// service. Disconnect loses the reply route, not accepted work or raw owner.
pub struct Service {
    channel: Option<Handle>,
    engine: Engine,
}
impl Service {
    pub fn new(channel: Handle) -> Result<Self, Error> {
        crate::radio::check_channel(channel)?;
        Ok(Self {
            channel: Some(channel),
            engine: Engine::new(),
        })
    }
    fn disconnect(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = sys::close(channel);
        }
    }
    fn reply(&mut self, request: Request, reply: Reply) {
        if let Some(channel) = self.channel {
            if sys::channel_write(channel, &reply.encode(request), &[]).is_err() {
                self.disconnect();
            }
        }
    }
    pub fn step(&mut self, source: &mut impl Source) -> bool {
        if !self.engine.pending() {
            if let Some(channel) = self.channel {
                let mut bytes = [0; powerd::lid::REQUEST_BYTES];
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                let request = match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((length, count)) => {
                        for handle in &handles[..count] {
                            let _ = sys::close(*handle);
                        }
                        Request::decode(&bytes[..length], count, source.now())
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => return false,
                    Err(_) => None,
                };
                let Some(request) = request else {
                    self.disconnect();
                    return false;
                };
                if let Err(reply) = self.engine.begin(request, source.now()) {
                    self.reply(request, reply);
                    return false;
                }
            }
        }
        let step = self.engine.step(source);
        if let Some((request, reply)) = step.reply {
            self.reply(request, reply);
        }
        step.transaction
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    struct Fake {
        now: u64,
        raw: u8,
        metadata: [u8; 6],
        commands: alloc::vec::Vec<Action>,
        late: bool,
    }
    impl Source for Fake {
        fn now(&mut self) -> u64 {
            self.now
        }
        fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
            self.commands.push(command.action());
            self.now = if self.late { deadline } else { self.now + 1 };
            Ok(match command.action() {
                Action::Metadata => Completion::Metadata(self.metadata),
                Action::Read => Completion::Value(self.raw),
            })
        }
    }
    fn source(raw: u8) -> Fake {
        Fake {
            now: 1,
            raw,
            metadata: [1, b'u', b'i', b'8', b' ', 0x80],
            commands: alloc::vec::Vec::new(),
            late: false,
        }
    }
    fn request() -> Request {
        Request {
            id: 1,
            deadline: 100,
        }
    }
    #[test]
    fn only_fixed_metadata_and_one_byte_read_are_projected() {
        for action in [Action::Metadata, Action::Read] {
            for id in 0..16 {
                let word = action.command().message(id).unwrap();
                assert_eq!(word >> 32, KEY as u64);
                assert_eq!((word >> 12) & 15, id as u64);
                assert_eq!((word >> 24) & 255, 0);
                assert_eq!(
                    word & 255,
                    if action == Action::Metadata {
                        0x13
                    } else {
                        0x10
                    }
                );
            }
            assert!(action.command().message(16).is_none());
        }
        assert_eq!(
            Action::Read
                .command()
                .decode(2, (255u64 << 32) | (1 << 16) | (2 << 12), None),
            Ok(Completion::Value(255))
        );
        // Pinned SMC_SIZE is the byte at23:16, not reply WSIZE at31:24.
        assert_eq!(
            Action::Read
                .command()
                .decode(2, (4 << 24) | (1 << 16) | (2 << 12), None),
            Ok(Completion::Value(0))
        );
        assert_eq!(
            Action::Read
                .command()
                .decode(2, (2 << 16) | (2 << 12), None),
            Err(Fault::Shape)
        );
        assert_eq!(
            Action::Read
                .command()
                .decode(2, (1 << 16) | (3 << 12), None),
            Err(Fault::Correlation)
        );
        assert!(profile_matches(Some(0x8112), Some("apple,j413")));
        assert!(!profile_matches(Some(0x8112), Some("apple,j415")));
    }
    #[test]
    fn source_nonzero_semantics_and_one_transaction_per_turn() {
        for raw in [0, 1, 2, 255] {
            let mut source = source(raw);
            let mut engine = Engine::new();
            engine.begin(request(), source.now).unwrap();
            assert!(engine.step(&mut source).reply.is_none());
            let (_, reply) = engine.step(&mut source).reply.unwrap();
            assert_eq!(reply.status, Status::Ok);
            assert_eq!(reply.sample.unwrap().state().closed, raw != 0);
            assert_eq!(source.commands, [Action::Metadata, Action::Read]);
        }
    }
    #[test]
    fn only_source_qualified_notifications_are_demultiplexed() {
        for id in 0..16 {
            for data in [0, 1, 0x100, 0xffff] {
                let message = (0x7203u64 << 48) | (data << 32) | (id << 12) | 0x18;
                assert!(known_notification(message));
                // Commands, unrelated notifications and reserved low bits are
                // never excused as a known asynchronous lid notification.
                assert!(!known_notification(message ^ (1 << 48)));
                assert!(!known_notification(message | (1 << 16)));
                assert!(!known_notification(message ^ 0x18));
            }
        }
    }
    #[test]
    fn flag_scalar_is_admitted_but_stage_mismatch_poison_is_sticky() {
        let mut source = source(255);
        source.metadata = [1, b'f', b'l', b'a', b'g', 0x80];
        let mut engine = Engine::new();
        engine.begin(request(), 1).unwrap();
        assert!(engine.step(&mut source).reply.is_none());
        assert!(
            engine
                .step(&mut source)
                .reply
                .unwrap()
                .1
                .sample
                .unwrap()
                .state()
                .closed
        );

        struct Wrong;
        impl Source for Wrong {
            fn now(&mut self) -> u64 {
                1
            }
            fn transaction(&mut self, _: Command, _: u64) -> Result<Completion, Fault> {
                Ok(Completion::Value(0))
            }
        }
        let mut engine = Engine::new();
        engine.begin(request(), 1).unwrap();
        assert_eq!(
            engine.step(&mut Wrong).reply.unwrap().1,
            Reply::error(Status::Hardware)
        );
        assert_eq!(
            engine.begin(Request { id: 2, ..request() }, 1),
            Err(Reply::error(Status::Poisoned))
        );
    }
    #[test]
    fn wrong_metadata_stays_unavailable_without_value_or_fallback() {
        for info in [
            [2, b'u', b'i', b'8', b' ', 0x80],
            [1, b'u', b'i', b'3', b'2', 0x80],
            [1, b'u', b'i', b'8', b' ', 0],
        ] {
            let mut source = source(0);
            source.metadata = info;
            let mut engine = Engine::new();
            engine.begin(request(), 1).unwrap();
            let (_, reply) = engine.step(&mut source).reply.unwrap();
            assert_eq!(reply, Reply::error(Status::Unavailable));
            assert_eq!(
                engine.begin(Request { id: 2, ..request() }, source.now),
                Err(Reply::error(Status::Unavailable))
            );
            assert_eq!(source.commands, [Action::Metadata]);
        }
    }
    #[test]
    fn late_or_regressed_capture_never_becomes_open_or_retries() {
        for late in [false, true] {
            let mut source = source(0);
            let mut engine = Engine::new();
            engine.begin(request(), 1).unwrap();
            if late {
                source.late = true;
            } else {
                source.now = 0;
            }
            let step = engine.step(&mut source);
            assert!(step.reply.unwrap().1.sample.is_none());
            assert_eq!(
                engine.begin(Request { id: 2, ..request() }, source.now),
                Err(Reply::error(Status::Poisoned))
            );
        }
    }
}
