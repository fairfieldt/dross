//! Closed private touch power protocol; no access to MMIO or public Seat here.
pub const REQUEST_LEN: usize = 16;
pub const REPLY_LEN: usize = 32;
pub const INVALID: i32 = -5; // dross InvalidArgs
pub const BUSY: i32 = -12;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    Pause = 1,
    Resume = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    Running = 0,
    Paused = 1,
    Failed = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub sequence: u64,
}
impl Request {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_LEN || &bytes[..4] != b"TIP1" {
            return None;
        }
        let op = match u32::from_le_bytes(bytes[4..8].try_into().ok()?) {
            1 => Op::Pause,
            2 => Op::Resume,
            _ => return None,
        };
        let sequence = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        if sequence == 0 {
            return None;
        }
        Some(Self { op, sequence })
    }
    pub fn encode(self) -> [u8; REQUEST_LEN] {
        let mut b = [0; REQUEST_LEN];
        b[..4].copy_from_slice(b"TIP1");
        b[4..8].copy_from_slice(&(self.op as u32).to_le_bytes());
        b[8..].copy_from_slice(&self.sequence.to_le_bytes());
        b
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub op: u32,
    pub sequence: u64,
    pub status: i32,
    pub state: State,
}
impl Reply {
    pub fn encode(self) -> [u8; REPLY_LEN] {
        let mut b = [0; REPLY_LEN];
        b[..4].copy_from_slice(b"TIA1");
        b[4..8].copy_from_slice(&self.op.to_le_bytes());
        b[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        b[16..20].copy_from_slice(&self.status.to_le_bytes());
        b[20..24].copy_from_slice(&(self.state as u32).to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != REPLY_LEN || &b[..4] != b"TIA1" || b[24..] != [0; 8] {
            return None;
        }
        Some(Self {
            op: u32::from_le_bytes(b[4..8].try_into().ok()?),
            sequence: u64::from_le_bytes(b[8..16].try_into().ok()?),
            status: i32::from_le_bytes(b[16..20].try_into().ok()?),
            state: match u32::from_le_bytes(b[20..24].try_into().ok()?) {
                0 => State::Running,
                1 => State::Paused,
                2 => State::Failed,
                _ => return None,
            },
        })
    }
}
/// A terminal asynchronous failure supersedes a cached/queued success, so it
/// cannot falsely acknowledge Running/Paused after the owner is quarantined.
pub fn quarantine_reply(bytes: &[u8]) -> Option<[u8; REPLY_LEN]> {
    let mut reply = Reply::decode(bytes)?;
    reply.state = State::Failed;
    if reply.status == 0 {
        reply.status = BUSY;
    }
    Some(reply.encode())
}

/// Same-thread callbacks. Any error quarantines this session and forbids later
/// hardware access; no rollback after uncertain device state is attempted.
pub trait Io {
    /// Keep a priority contact-up until Seat accepts it. Later input must not
    /// overwrite or pass that release, including after Resume.
    fn retain_release(&mut self) -> Result<(), i32>;
    fn idle(&mut self) -> Result<(), i32>;
    fn sleep(&mut self) -> Result<(), i32>;
    fn wake(&mut self) -> Result<(), i32>;
}
pub struct Session {
    state: State,
    last: Option<(Request, [u8; REPLY_LEN])>,
}
impl Default for Session {
    fn default() -> Self {
        Self {
            state: State::Running,
            last: None,
        }
    }
}
impl Session {
    pub fn state(&self) -> State {
        self.state
    }
    /// An ephemeral coordinator may exit after a fully delivered Resume. No
    /// held hardware pause exists in Running; detach without changing device
    /// state. Unacknowledged transitions and paused/failed owners quarantine.
    pub fn peer_closed(&mut self, undelivered_reply: bool) -> bool {
        if self.state == State::Running && !undelivered_reply {
            return true;
        }
        self.fail();
        false
    }
    pub fn fail(&mut self) {
        self.state = State::Failed;
        // A later asynchronous transport failure must never replay a stale
        // successful Running acknowledgement. Terminal failure supersedes it.
        if let Some((_, reply)) = self.last.as_mut() {
            if let Some(failed) = quarantine_reply(reply) {
                *reply = failed;
            }
        }
    }
    pub fn handle(
        &mut self,
        bytes: &[u8],
        attachments: usize,
        io: &mut impl Io,
    ) -> [u8; REPLY_LEN] {
        let Some(request) = Request::decode(bytes).filter(|_| attachments == 0) else {
            return self.invalid(bytes);
        };
        if let Some((last, reply)) = &self.last {
            if *last == request {
                return *reply;
            }
            if request.sequence <= last.sequence {
                return self.invalid(bytes);
            }
        }
        let legal = matches!(
            (self.state, request.op),
            (State::Running, Op::Pause) | (State::Paused, Op::Resume)
        );
        let status = if !legal {
            BUSY
        } else {
            let result = match request.op {
                Op::Pause => io
                    .retain_release()
                    .and_then(|_| io.idle())
                    .and_then(|_| io.sleep())
                    .and_then(|_| io.idle()),
                Op::Resume => io.wake().and_then(|_| io.idle()),
            };
            match result {
                Ok(()) => {
                    self.state = match request.op {
                        Op::Pause => State::Paused,
                        Op::Resume => State::Running,
                    };
                    0
                }
                Err(status) => {
                    self.state = State::Failed;
                    if status == 0 { BUSY } else { status }
                }
            }
        };
        let reply = Reply {
            op: request.op as u32,
            sequence: request.sequence,
            status,
            state: self.state,
        }
        .encode();
        self.last = Some((request, reply));
        reply
    }
    fn invalid(&self, b: &[u8]) -> [u8; REPLY_LEN] {
        Reply {
            op: b
                .get(4..8)
                .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())),
            sequence: b
                .get(8..16)
                .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap())),
            status: INVALID,
            state: self.state,
        }
        .encode()
    }
}
/// Common DW status meanings from i2c-designware-core.h. TFE must be set;
/// ACTIVITY, RFNE, master/slave activity, FIFO counts and enable must be clear.
pub fn controller_idle(status: u32, enable: u32, tx: u32, rx: u32) -> bool {
    status != u32::MAX
        && enable != u32::MAX
        && status & 0xed == 4
        && enable & 1 == 0
        && tx == 0
        && rx == 0
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    #[derive(Default)]
    struct Fake {
        events: Vec<&'static str>,
        fail: Option<&'static str>,
        release_pending: bool,
        fail_at: Option<usize>,
    }
    impl Fake {
        fn event(&mut self, name: &'static str) -> Result<(), i32> {
            self.events.push(name);
            if self.fail == Some(name) || self.fail_at == Some(self.events.len()) {
                Err(-9)
            } else {
                Ok(())
            }
        }
    }
    impl Io for Fake {
        fn retain_release(&mut self) -> Result<(), i32> {
            self.release_pending = true;
            self.event("release")
        }
        fn idle(&mut self) -> Result<(), i32> {
            self.event("idle")
        }
        fn sleep(&mut self) -> Result<(), i32> {
            self.event("sleep")
        }
        fn wake(&mut self) -> Result<(), i32> {
            self.event("wake")
        }
    }
    fn send(s: &mut Session, io: &mut Fake, op: Op, sequence: u64) -> Reply {
        Reply::decode(&s.handle(&Request { op, sequence }.encode(), 0, io)).unwrap()
    }
    #[test]
    fn wire_roundtrip_and_reserved_reply_bytes_are_exact() {
        let q = Request {
            op: Op::Pause,
            sequence: 0x102030405060708,
        };
        assert_eq!(Request::decode(&q.encode()), Some(q));
        let r = Reply {
            op: 1,
            sequence: q.sequence,
            status: -9,
            state: State::Failed,
        };
        assert_eq!(Reply::decode(&r.encode()), Some(r));
        assert_eq!(&r.encode()[24..], &[0; 8]);
        assert_eq!(&r.encode()[16..20], &(-9i32).to_le_bytes());
    }
    #[test]
    fn pause_proves_idle_before_sleep_and_after_sleep_while_retaining_release() {
        let mut s = Session::default();
        let mut io = Fake::default();
        assert_eq!(send(&mut s, &mut io, Op::Pause, 1).state, State::Paused);
        assert_eq!(io.events, ["release", "idle", "sleep", "idle"]);
        assert!(io.release_pending);
        assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Running);
        assert_eq!(&io.events[4..], ["wake", "idle"]);
        assert!(io.release_pending);
    }
    #[test]
    fn exact_newest_replay_has_no_callbacks_and_is_byte_identical() {
        let mut s = Session::default();
        let mut io = Fake::default();
        let q = Request {
            op: Op::Pause,
            sequence: 1,
        }
        .encode();
        let a = s.handle(&q, 0, &mut io);
        let n = io.events.len();
        assert_eq!(s.handle(&q, 0, &mut io), a);
        assert_eq!(io.events.len(), n);
        send(&mut s, &mut io, Op::Resume, 2);
        assert_eq!(
            Reply::decode(&s.handle(&q, 0, &mut io)).unwrap().status,
            INVALID
        );
    }
    #[test]
    fn altered_sequence_reuse_and_bad_messages_never_touch_hardware() {
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 7);
        let n = io.events.len();
        for q in [
            Request {
                op: Op::Resume,
                sequence: 7,
            }
            .encode(),
            Request {
                op: Op::Resume,
                sequence: 6,
            }
            .encode(),
            Request {
                op: Op::Resume,
                sequence: 0,
            }
            .encode(),
        ] {
            assert_ne!(Reply::decode(&s.handle(&q, 0, &mut io)).unwrap().status, 0);
        }
        assert_ne!(
            Reply::decode(&s.handle(b"bad", 0, &mut io)).unwrap().status,
            0
        );
        let q = Request {
            op: Op::Resume,
            sequence: 8,
        }
        .encode();
        assert_ne!(Reply::decode(&s.handle(&q, 1, &mut io)).unwrap().status, 0);
        assert_eq!(io.events.len(), n);
    }
    #[test]
    fn failed_preconditions_or_transfers_quarantine_and_never_retry_hardware() {
        for phase in ["release", "idle", "sleep"] {
            let mut s = Session::default();
            let mut io = Fake {
                fail: Some(phase),
                ..Fake::default()
            };
            let r = send(&mut s, &mut io, Op::Pause, 1);
            assert_eq!(r.state, State::Failed);
            assert_eq!(r.status, -9);
            let n = io.events.len();
            assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Failed);
            assert_eq!(io.events.len(), n);
        }
    }
    #[test]
    fn failed_resume_is_never_reported_running() {
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        io.fail = Some("wake");
        assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Failed);
        let n = io.events.len();
        send(&mut s, &mut io, Op::Resume, 3);
        assert_eq!(io.events.len(), n);
    }
    #[test]
    fn illegal_state_and_disconnected_control_cannot_resume() {
        let mut s = Session::default();
        let mut io = Fake::default();
        assert_eq!(send(&mut s, &mut io, Op::Resume, 1).status, BUSY);
        assert!(io.events.is_empty());
        s.fail();
        assert_eq!(send(&mut s, &mut io, Op::Pause, 2).state, State::Failed);
        assert!(io.events.is_empty());
    }
    #[test]
    fn idle_requires_no_enabled_engine_activity_or_fifo_backlog() {
        assert!(controller_idle(6, 0, 0, 0));
        for (status, en, tx, rx) in [
            (7, 0, 0, 0),
            (0x26, 0, 0, 0),
            (0x46, 0, 0, 0),
            (0x86, 0, 0, 0),
            (14, 0, 0, 0),
            (2, 0, 0, 0),
            (6, 1, 0, 0),
            (6, 0, 1, 0),
            (6, 0, 0, 1),
            (u32::MAX, 0, 0, 0),
        ] {
            assert!(!controller_idle(status, en, tx, rx));
        }
    }
    #[test]
    fn terminal_async_failure_cannot_replay_a_stale_successful_running_reply() {
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Running);
        s.fail();
        let n = io.events.len();
        let r = send(&mut s, &mut io, Op::Resume, 2);
        assert_eq!(r.state, State::Failed);
        assert_ne!(r.status, 0);
        assert_eq!(io.events.len(), n);
    }
    #[test]
    fn post_transfer_idle_failures_are_not_successful_pause_or_resume() {
        let mut s = Session::default();
        let mut io = Fake {
            fail_at: Some(4),
            ..Fake::default()
        };
        assert_eq!(send(&mut s, &mut io, Op::Pause, 1).state, State::Failed);
        assert_eq!(io.events, ["release", "idle", "sleep", "idle"]);
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        io.fail_at = Some(6);
        assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Failed);
        assert_eq!(&io.events[4..], ["wake", "idle"]);
    }
    #[test]
    fn queued_success_is_superseded_without_changing_request_echo() {
        let reply = Reply {
            op: 2,
            sequence: 99,
            status: 0,
            state: State::Running,
        }
        .encode();
        let failed = Reply::decode(&quarantine_reply(&reply).unwrap()).unwrap();
        assert_eq!(
            (failed.op, failed.sequence, failed.status, failed.state),
            (2, 99, BUSY, State::Failed)
        );
    }
    #[test]
    fn healthy_running_eof_detaches_without_device_callbacks_or_state_change() {
        let mut s = Session::default();
        assert!(s.peer_closed(false));
        assert_eq!(s.state(), State::Running);
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        send(&mut s, &mut io, Op::Resume, 2);
        let n = io.events.len();
        assert!(s.peer_closed(false));
        assert_eq!(s.state(), State::Running);
        assert_eq!(io.events.len(), n);
    }
    #[test]
    fn paused_failed_or_unacknowledged_eof_never_detaches_as_running() {
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        let n = io.events.len();
        assert!(!s.peer_closed(false));
        assert_eq!(s.state(), State::Failed);
        assert_eq!(io.events.len(), n);
        let mut s = Session::default();
        assert!(!s.peer_closed(true));
        assert_eq!(s.state(), State::Failed);
        assert!(!s.peer_closed(false));
        let mut s = Session::default();
        let mut io = Fake::default();
        send(&mut s, &mut io, Op::Pause, 1);
        send(&mut s, &mut io, Op::Resume, 2);
        assert!(!s.peer_closed(true));
        assert_eq!(send(&mut s, &mut io, Op::Resume, 2).state, State::Failed);
    }
}
