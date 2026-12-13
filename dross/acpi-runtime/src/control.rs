//! Private ACPI preparation protocol. This module never enters CPU sleep.
use crate::{INVALID_ARGUMENT, Result, Status, TIMEOUT};

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    PrepareS3 = 1,
    ArmRecovery = 2,
    WakeComplete = 3,
    Abort = 4,
    /// Read-only admission before any device is parked.
    Check = 5,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub seq: u64,
}
impl Request {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        if packet.len() != 16 || &packet[..4] != b"APM1" {
            return Err(INVALID_ARGUMENT);
        }
        let op = match u32::from_le_bytes(packet[4..8].try_into().unwrap()) {
            1 => Op::PrepareS3,
            2 => Op::ArmRecovery,
            3 => Op::WakeComplete,
            4 => Op::Abort,
            5 => Op::Check,
            _ => return Err(INVALID_ARGUMENT),
        };
        let seq = u64::from_le_bytes(packet[8..16].try_into().unwrap());
        if seq == 0 {
            return Err(INVALID_ARGUMENT);
        }
        Ok(Self { op, seq })
    }
    pub fn encode(self) -> [u8; 16] {
        let mut out = [0; 16];
        out[..4].copy_from_slice(b"APM1");
        out[4..8].copy_from_slice(&(self.op as u32).to_le_bytes());
        out[8..16].copy_from_slice(&self.seq.to_le_bytes());
        out
    }
}
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running = 0,
    Prepared = 1,
    Armed = 2,
    Failed = 3,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArmValues {
    pub earliest_fire_ns: u64,
    pub pm1a: u64,
    pub pm1b: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub request: Request,
    pub status: Status,
    pub state: State,
    pub values: ArmValues,
}
impl Reply {
    pub fn decode(packet: &[u8]) -> Result<Self> {
        if packet.len() != 64 || &packet[..4] != b"APA1" || packet[48..].iter().any(|&b| b != 0) {
            return Err(INVALID_ARGUMENT);
        }
        let mut request = [0; 16];
        request.copy_from_slice(&packet[..16]);
        request[..4].copy_from_slice(b"APM1");
        let request = Request::decode(&request)?;
        let status = i32::from_le_bytes(packet[16..20].try_into().unwrap());
        if status < 0 {
            return Err(INVALID_ARGUMENT);
        }
        let state = match u32::from_le_bytes(packet[20..24].try_into().unwrap()) {
            0 => State::Running,
            1 => State::Prepared,
            2 => State::Armed,
            3 => State::Failed,
            _ => return Err(INVALID_ARGUMENT),
        };
        Ok(Self {
            request,
            status,
            state,
            values: ArmValues {
                earliest_fire_ns: u64::from_le_bytes(packet[24..32].try_into().unwrap()),
                pm1a: u64::from_le_bytes(packet[32..40].try_into().unwrap()),
                pm1b: u64::from_le_bytes(packet[40..48].try_into().unwrap()),
            },
        })
    }
    pub fn encode(self) -> [u8; 64] {
        let mut out = [0; 64];
        out[..4].copy_from_slice(b"APA1");
        out[4..8].copy_from_slice(&(self.request.op as u32).to_le_bytes());
        out[8..16].copy_from_slice(&self.request.seq.to_le_bytes());
        out[16..20].copy_from_slice(&self.status.to_le_bytes());
        out[20..24].copy_from_slice(&(self.state as u32).to_le_bytes());
        out[24..32].copy_from_slice(&self.values.earliest_fire_ns.to_le_bytes());
        out[32..40].copy_from_slice(&self.values.pm1a.to_le_bytes());
        out[40..48].copy_from_slice(&self.values.pm1b.to_le_bytes());
        out
    }
}
pub trait Backend {
    fn prepare(&mut self) -> Result<()>;
    fn arm(&mut self) -> Result<ArmValues>;
    fn finish(&mut self) -> Result<()>;
    fn now_ns(&mut self) -> u64;
}
/// The serialized service owns SCI delivery and the RTC index/data interface.
/// Alarm methods must use their own bounded recovery budget, even when the
/// interpreter operation deadline has expired.
pub trait Environment {
    fn begin(&mut self);
    fn end(&mut self);
    fn pause_sci(&mut self);
    fn resume_sci(&mut self);
    fn arm_recovery(&mut self) -> Result<u64>;
    fn cancel_recovery(&mut self) -> Result<()>;
    fn now_ns(&mut self) -> u64;
}
pub struct FirmwareBackend<'a, E> {
    pub runtime: &'a mut crate::Runtime,
    pub environment: &'a mut E,
    pub wake_vector: u32,
}
impl<E: Environment> Backend for FirmwareBackend<'_, E> {
    fn prepare(&mut self) -> Result<()> {
        self.environment.begin();
        self.environment.pause_sci();
        let result = self
            .runtime
            .drain_work_bounded()
            .and_then(|()| self.runtime.prepare_s3(self.wake_vector));
        self.environment.end();
        result
    }
    fn arm(&mut self) -> Result<ArmValues> {
        self.environment.begin();
        let result = (|| {
            let sleep = self.runtime.arm_s3()?;
            // All AML/GPE clearing is done. Only RTC and the already mapped
            // fixed enable/readback may happen after the recovery alarm arm.
            let earliest_fire_ns = self.environment.arm_recovery()?;
            self.runtime.enable_rtc_wake()?;
            if self
                .environment
                .now_ns()
                .checked_add(1_000_000_000)
                .is_none_or(|guard| guard >= earliest_fire_ns)
            {
                return Err(TIMEOUT);
            }
            Ok(ArmValues {
                earliest_fire_ns,
                pm1a: sleep.a,
                pm1b: sleep.b,
            })
        })();
        if result.is_err() {
            // Leave S0/_WAK restoration to explicit Abort, but never knowingly
            // leave our recovery alarm armed after a failed arm reply.
            let cancel = self.environment.cancel_recovery();
            self.environment.begin(); // fresh budget for fixed-mask cleanup
            let masks = self.runtime.restore_sleep_enables();
            self.environment.end();
            if let Err(error) = cancel.and(masks) {
                return Err(error);
            }
        } else {
            self.environment.end();
        }
        result
    }
    fn finish(&mut self) -> Result<()> {
        self.environment.pause_sci();
        let rtc = self.environment.cancel_recovery();
        self.environment.begin();
        let firmware = self.runtime.finish_s3();
        let result = rtc
            .and(firmware)
            .and_then(|()| self.runtime.drain_work_bounded());
        self.environment.end();
        if result.is_ok() {
            self.environment.resume_sci();
        }
        result
    }
    fn now_ns(&mut self) -> u64 {
        self.environment.now_ns()
    }
}
pub struct Machine {
    state: State,
    latest: Option<Reply>,
    values: ArmValues,
}
impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}
impl Machine {
    pub const fn new() -> Self {
        Self {
            state: State::Running,
            latest: None,
            values: ArmValues {
                earliest_fire_ns: 0,
                pm1a: 0,
                pm1b: 0,
            },
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn request(&mut self, request: Request, backend: &mut impl Backend) -> Reply {
        if request.seq == 0 {
            return self.reply(request, INVALID_ARGUMENT);
        }
        if let Some(latest) = self.latest {
            if latest.request == request {
                return latest;
            }
            if request.seq <= latest.request.seq {
                return self.reply(request, INVALID_ARGUMENT);
            }
        }
        let result = match (self.state, request.op) {
            (State::Running, Op::PrepareS3) => {
                backend.prepare().map(|()| self.state = State::Prepared)
            }
            (State::Prepared, Op::ArmRecovery) => backend.arm().and_then(|values| {
                // Leave at least one second for the coordinator's final check.
                // An expired preparation is canceled immediately, never Armed.
                if backend
                    .now_ns()
                    .checked_add(1_000_000_000)
                    .is_none_or(|guard| guard >= values.earliest_fire_ns)
                {
                    let _ = backend.finish();
                    return Err(TIMEOUT);
                }
                self.values = values;
                self.state = State::Armed;
                Ok(())
            }),
            (State::Armed, Op::WakeComplete)
            | (State::Prepared | State::Armed | State::Failed, Op::Abort) => {
                backend.finish().map(|()| {
                    self.state = State::Running;
                    self.values = ArmValues::default();
                })
            }
            (State::Running, Op::Abort | Op::Check) => Ok(()),
            _ => {
                let reply = self.reply(request, INVALID_ARGUMENT);
                self.latest = Some(reply);
                return reply;
            }
        };
        let status = match result {
            Ok(()) => 0,
            Err(error) => {
                self.state = State::Failed;
                self.values = ArmValues::default();
                error
            }
        };
        let reply = self.reply(request, status);
        self.latest = Some(reply);
        reply
    }
    fn reply(&self, request: Request, status: Status) -> Reply {
        Reply {
            request,
            status,
            state: self.state,
            values: self.values,
        }
    }
    /// Transport loss has no sequence number and must not evict replay state.
    pub fn disconnect(&mut self, backend: &mut impl Backend) -> Result<()> {
        if self.state == State::Running {
            return Ok(());
        }
        match backend.finish() {
            Ok(()) => {
                self.state = State::Running;
                self.values = ArmValues::default();
                Ok(())
            }
            Err(error) => {
                self.state = State::Failed;
                self.values = ArmValues::default();
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        calls: [u8; 3],
        fail: bool,
        expired: bool,
    }
    impl Backend for Fake {
        fn prepare(&mut self) -> Result<()> {
            self.calls[0] += 1;
            Ok(())
        }
        fn arm(&mut self) -> Result<ArmValues> {
            self.calls[1] += 1;
            Ok(ArmValues {
                earliest_fire_ns: if self.expired { 1 } else { 20_000_000_000 },
                pm1a: 0x2c01,
                pm1b: 0,
            })
        }
        fn finish(&mut self) -> Result<()> {
            self.calls[2] += 1;
            if self.fail {
                Err(crate::DENIED)
            } else {
                Ok(())
            }
        }
        fn now_ns(&mut self) -> u64 {
            100
        }
    }
    fn req(op: Op, seq: u64) -> Request {
        Request { op, seq }
    }
    #[test]
    fn exact_replay_stale_and_failed_cleanup() {
        let mut machine = Machine::new();
        let mut io = Fake {
            calls: [0; 3],
            fail: false,
            expired: false,
        };
        let prep = machine.request(req(Op::PrepareS3, 1), &mut io);
        assert_eq!(machine.request(req(Op::PrepareS3, 1), &mut io), prep);
        assert_eq!(
            machine.request(req(Op::Abort, 1), &mut io).status,
            INVALID_ARGUMENT
        );
        assert_eq!(io.calls, [1, 0, 0]);
        let arm = machine.request(req(Op::ArmRecovery, 2), &mut io);
        assert_eq!(arm.state, State::Armed);
        assert_eq!(&arm.encode()[48..], &[0; 16]);
        assert_eq!(Reply::decode(&arm.encode()), Ok(arm));
        let mut corrupt = arm.encode();
        corrupt[63] = 1;
        assert_eq!(Reply::decode(&corrupt), Err(INVALID_ARGUMENT));
        io.fail = true;
        assert_eq!(
            machine.request(req(Op::WakeComplete, 3), &mut io).state,
            State::Failed
        );
        assert_eq!(
            machine.request(req(Op::PrepareS3, 4), &mut io).status,
            INVALID_ARGUMENT
        );
        io.fail = false;
        assert_eq!(
            machine.request(req(Op::Abort, 5), &mut io).state,
            State::Running
        );
        assert_eq!(io.calls, [1, 1, 2]);
    }
    #[test]
    fn expired_alarm_is_canceled_and_disconnect_is_checked() {
        let mut machine = Machine::new();
        let mut io = Fake {
            calls: [0; 3],
            fail: false,
            expired: true,
        };
        machine.request(req(Op::PrepareS3, 1), &mut io);
        assert_eq!(
            machine.request(req(Op::ArmRecovery, 2), &mut io).status,
            TIMEOUT
        );
        assert_eq!(io.calls, [1, 1, 1]);
        assert_eq!(machine.state(), State::Failed);
        io.fail = true;
        assert!(machine.disconnect(&mut io).is_err());
        assert_eq!(machine.state(), State::Failed);
        io.fail = false;
        machine.disconnect(&mut io).unwrap();
        assert_eq!(machine.state(), State::Running);
    }
    #[test]
    fn framing_is_exact() {
        let request = req(Op::Abort, 42);
        assert_eq!(Request::decode(&request.encode()), Ok(request));
        assert!(Request::decode(&request.encode()[..15]).is_err());
        assert!(Request::decode(&req(Op::Abort, 0).encode()).is_err());
    }
}
