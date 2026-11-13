//! The LOC session flow of plan 4.2, sans I/O: callers feed QRTR packets and the time, and send what
//! comes back. One request in flight, transactions never reused within a session (as in
//! `wcn3990::session`). Flow control is the router's: this client counts `confirm_rx` but never
//! sends RESUME_TX. Requests from 0x0032 up finish only when their answer indication arrives,
//! within `ANSWER_TIMEOUT_MS` of the response. The lock and start steps are retried once.
use crate::ids::{self, event, lock, msg, nmea_mask, session_status, status};
use crate::messages::{self, Decoded, Event, InjectPosition, Undecoded, Value};
use crate::orbit::Parts;
use crate::{Error, Result};
use alloc::vec::Vec;
use wcn3990::qmi::Kind;
use wcn3990::qrtr::{Address, BROADCAST_NODE, CONTROL_PORT, Packet, Server};

pub const RESPONSE_TIMEOUT_MS: u64 = 10_000;
pub const ANSWER_TIMEOUT_MS: u64 = 10_000;

const QRTR_DATA: u32 = 1;
const QRTR_BYE: u32 = 3;
const QRTR_DEL_SERVER: u32 = 5;
const QRTR_DEL_CLIENT: u32 = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Idle,
    Revision,
    GetLock,
    SetLock,
    GetNmea,
    SetNmea,
    Register,
    Start,
    Running,
    Stop,
    Closed,
    Failed,
    Restarted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    /// Answer-indication status other than success (`ids::status`).
    Status(u32),
    /// Response result TLV other than success.
    Remote {
        result: u16,
        error: u16,
    },
    Timeout,
    /// Answer indication without its status TLV.
    Malformed,
    /// Position report session status 7 (`ids::session_status::ENGINE_LOCKED`).
    EngineLocked,
    /// Position report session status 6.
    PhoneOffline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub session: u8,
    pub interval_ms: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self { session: 1, interval_ms: 1000 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report<'a> {
    Entered(Step),
    Revision(u32),
    /// Engine lock as read before any change.
    Lock(u32),
    NmeaTypes {
        before: u32,
        after: u32,
    },
    /// A step failed and is being sent once more.
    Retrying {
        step: Step,
        cause: Cause,
    },
    /// A step that the flow can do without failed; the flow goes on.
    Skipped {
        step: Step,
        cause: Cause,
    },
    Failed {
        step: Step,
        cause: Cause,
    },
    /// The server went away (DEL_SERVER or BYE): the modem restarted. Make a new client when it returns.
    Restarted,
    /// Indications (and stale answers) for the caller: positions, satellites, NMEA, requests, state.
    Event(Decoded<'a>),
    /// Something that could not be decoded; log its ID and length.
    Undecoded(Undecoded),
    /// Result of a time or position injection the caller asked for.
    Injected {
        id: u16,
        result: core::result::Result<(), Cause>,
    },
    OrbitPart {
        id: u16,
        part: u16,
        total: u16,
    },
    /// Inject Predicted Orbits said "unsupported"; starting again with Inject XTRA Data.
    OrbitFallback,
    OrbitDone {
        id: u16,
        parts: u16,
    },
    OrbitRejected {
        id: u16,
        part: u16,
        cause: Cause,
    },
}

#[derive(Debug, Default)]
pub struct Output<'a> {
    pub transmit: Vec<Vec<u8>>,
    pub reports: Vec<Report<'a>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    Flow,
    Assist,
    Orbit,
}
#[derive(Clone, Copy, Debug)]
struct Pending {
    transaction: u16,
    id: u16,
    deadline: u64,
    responded: bool,
    purpose: Purpose,
}

struct Orbit {
    data: Vec<u8>,
    max_part: Option<u32>,
    id: u16,
    part: u16,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub requests: u32,
    /// Data packets that asked for flow-control confirmation. The router answers them, not this client.
    pub confirm_rx_seen: u32,
    pub indications: u32,
    pub undecoded: u32,
    pub stale: u32,
    pub after_close: u32,
}

pub struct Client {
    local: Address,
    server: Server,
    config: Config,
    next: u32,
    step: Step,
    pending: Option<Pending>,
    lock_retried: bool,
    start_retried: bool,
    nmea_before: u32,
    orbit: Option<Orbit>,
    counters: Counters,
}

impl Client {
    pub fn new(local: Address, server: Server, config: Config) -> Result<Self> {
        if server.service != ids::SERVICE || server.instance as u8 != ids::VERSION {
            return Err(Error::Unsupported);
        }
        if local.port == CONTROL_PORT || server.address.port == CONTROL_PORT || local.node == BROADCAST_NODE {
            return Err(Error::Range);
        }
        if config.interval_ms == 0 {
            return Err(Error::Range);
        }
        Ok(Self {
            local,
            server,
            config,
            next: 1,
            step: Step::Idle,
            pending: None,
            lock_retried: false,
            start_retried: false,
            nmea_before: 0,
            orbit: None,
            counters: Counters::default(),
        })
    }
    pub fn step(&self) -> Step {
        self.step
    }
    pub fn counters(&self) -> Counters {
        self.counters
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn begin<'a>(&mut self, now: u64) -> Result<Output<'a>> {
        if self.step != Step::Idle {
            return Err(Error::State);
        }
        let mut out = Output::default();
        self.enter(Step::Revision, now, &mut out)?;
        Ok(out)
    }

    /// Stop the session (if started) and announce DEL_CLIENT. A pending injection is abandoned.
    pub fn stop<'a>(&mut self, now: u64) -> Result<Output<'a>> {
        let mut out = Output::default();
        match self.step {
            Step::Closed | Step::Failed | Step::Restarted | Step::Stop => return Err(Error::State),
            Step::Start | Step::Running => {
                self.pending = None;
                self.orbit = None;
                self.enter(Step::Stop, now, &mut out)?;
            }
            _ => {
                self.pending = None;
                self.close(Step::Closed, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Expire the request in flight once its deadline has passed.
    pub fn tick<'a>(&mut self, now: u64) -> Result<Output<'a>> {
        let mut out = Output::default();
        if let Some(p) = self.pending {
            if now >= p.deadline {
                self.pending = None;
                self.complete(p, Err(Cause::Timeout), now, &mut out)?;
            }
        }
        Ok(out)
    }

    pub fn inject_time<'a>(&mut self, utc_ms: u64, uncertainty_ms: u32, now: u64) -> Result<Output<'a>> {
        self.ready_for_assist()?;
        let mut out = Output::default();
        let t = self.take_transaction()?;
        self.send(
            messages::inject_utc_time(t, utc_ms, uncertainty_ms)?,
            t,
            msg::INJECT_UTC_TIME,
            Purpose::Assist,
            now,
            &mut out,
        )?;
        Ok(out)
    }

    pub fn inject_position<'a>(&mut self, p: InjectPosition, now: u64) -> Result<Output<'a>> {
        self.ready_for_assist()?;
        let mut out = Output::default();
        let t = self.take_transaction()?;
        self.send(messages::inject_position(t, p)?, t, msg::INJECT_POSITION, Purpose::Assist, now, &mut out)?;
        Ok(out)
    }

    /// Inject orbit data, one part at a time, with the sizes from the modem's orbit-data request.
    pub fn inject_orbit<'a>(
        &mut self,
        data: Vec<u8>,
        max_part_size: Option<u32>,
        max_file_size: Option<u32>,
        now: u64,
    ) -> Result<Output<'a>> {
        self.ready_for_assist()?;
        Parts::new(&data, max_part_size, max_file_size)?;
        self.orbit = Some(Orbit { data, max_part: max_part_size, id: msg::INJECT_PREDICTED_ORBITS, part: 1 });
        let mut out = Output::default();
        self.send_orbit_part(now, &mut out)?;
        Ok(out)
    }

    /// The router saw our server withdrawn (DEL_SERVER or BYE): the same as receiving that record here.
    pub fn note_server_gone<'a>(&mut self, _now: u64) -> Result<Output<'a>> {
        let mut out = Output::default();
        match self.step {
            Step::Restarted => return Err(Error::State),
            // Already closed: nothing in flight to abandon.
            Step::Closed | Step::Failed => {}
            _ => self.server_gone(&mut out),
        }
        Ok(out)
    }

    pub fn receive<'a>(&mut self, bytes: &'a [u8], now: u64) -> Result<Output<'a>> {
        let packet = Packet::parse(bytes)?;
        let mut out = Output::default();
        match self.step {
            Step::Restarted => return Err(Error::State),
            // The modem may still send indications it queued before our DEL_CLIENT; drop them.
            Step::Closed | Step::Failed => {
                self.counters.after_close += 1;
                return Ok(out);
            }
            _ => {}
        }
        if packet.kind != QRTR_DATA {
            self.control(packet, &mut out)?;
            return Ok(out);
        }
        if packet.source != self.server.address || packet.destination != self.local {
            return Err(Error::Correlation);
        }
        if packet.confirm_rx {
            self.counters.confirm_rx_seen += 1;
        }
        let decoded = match messages::decode(packet.body) {
            Ok(d) => d,
            Err(u) => {
                self.counters.undecoded += 1;
                out.reports.push(Report::Undecoded(u));
                return Ok(out);
            }
        };
        if decoded.kind == Kind::Indication {
            self.counters.indications += 1;
        }
        if let Some(p) = self.pending {
            let response = decoded.kind == Kind::Response && decoded.transaction == p.transaction && decoded.id == p.id;
            // The response comes first; an answer before it belongs to an earlier, expired request.
            let answer = p.responded && decoded.kind == Kind::Indication && decoded.id == p.id && msg::two_stage(p.id);
            if response {
                if let Event::Response { result, error } = decoded.event {
                    if result != 0 || error != 0 {
                        self.pending = None;
                        self.complete(p, Err(Cause::Remote { result, error }), now, &mut out)?;
                    } else if msg::two_stage(p.id) {
                        self.pending = Some(Pending { responded: true, deadline: now + ANSWER_TIMEOUT_MS, ..p });
                    } else {
                        self.pending = None;
                        self.complete(p, Ok(Value::None), now, &mut out)?;
                    }
                }
                return Ok(out);
            }
            if answer {
                if let Event::Answer { status, value } = decoded.event {
                    self.pending = None;
                    let result = match status {
                        Some(status::SUCCESS) => Ok(value),
                        Some(s) => Err(Cause::Status(s)),
                        None => Err(Cause::Malformed),
                    };
                    self.complete(p, result, now, &mut out)?;
                    return Ok(out);
                }
            }
        }
        if decoded.kind == Kind::Response || matches!(decoded.event, Event::Answer { .. }) {
            self.counters.stale += 1;
        }
        if self.step == Step::Running {
            if let Event::Position(r) = &decoded.event {
                let cause = match r.status {
                    session_status::ENGINE_LOCKED => Some(Cause::EngineLocked),
                    session_status::PHONE_OFFLINE => Some(Cause::PhoneOffline),
                    _ => None,
                };
                if let Some(cause) = cause {
                    out.reports.push(Report::Event(decoded));
                    out.reports.push(Report::Failed { step: Step::Running, cause });
                    self.pending = None;
                    self.orbit = None;
                    self.enter(Step::Stop, now, &mut out)?;
                    return Ok(out);
                }
            }
        }
        out.reports.push(Report::Event(decoded));
        Ok(out)
    }

    // ------------------------------------------------------------ internals

    fn control(&mut self, packet: Packet<'_>, out: &mut Output<'_>) -> Result<()> {
        let restarted = match packet.kind {
            QRTR_BYE => packet.source.node == self.server.address.node,
            QRTR_DEL_SERVER => {
                let w =
                    |at: usize| packet.body.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap_or([0; 4])));
                packet.body.len() == 20
                    && w(4) == Some(self.server.service)
                    && w(8) == Some(self.server.instance)
                    && w(12) == Some(self.server.address.node)
                    && w(16) == Some(self.server.address.port)
            }
            _ => false,
        };
        if restarted {
            self.server_gone(out);
        }
        Ok(())
    }

    fn server_gone(&mut self, out: &mut Output<'_>) {
        self.pending = None;
        self.orbit = None;
        self.step = Step::Restarted;
        out.reports.push(Report::Restarted);
    }

    fn ready_for_assist(&self) -> Result<()> {
        if self.step != Step::Running {
            return Err(Error::State);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        Ok(())
    }

    fn take_transaction(&mut self) -> Result<u16> {
        if self.next > u16::MAX as u32 {
            return Err(Error::Range);
        }
        let t = self.next as u16;
        self.next += 1;
        Ok(t)
    }

    fn send(
        &mut self,
        body: Vec<u8>,
        transaction: u16,
        id: u16,
        purpose: Purpose,
        now: u64,
        out: &mut Output<'_>,
    ) -> Result<()> {
        let bytes = Packet {
            kind: QRTR_DATA,
            source: self.local,
            destination: self.server.address,
            confirm_rx: false,
            body: &body,
        }
        .encode()?;
        self.pending =
            Some(Pending { transaction, id, deadline: now + RESPONSE_TIMEOUT_MS, responded: false, purpose });
        self.counters.requests += 1;
        out.transmit.push(bytes);
        Ok(())
    }

    fn request_for(&mut self, step: Step) -> Result<(u16, u16, Vec<u8>)> {
        let t = self.take_transaction()?;
        let (id, body) = match step {
            Step::Revision => (msg::GET_SERVICE_REVISION, messages::empty(t, msg::GET_SERVICE_REVISION)?),
            Step::GetLock => (msg::GET_ENGINE_LOCK, messages::empty(t, msg::GET_ENGINE_LOCK)?),
            Step::SetLock => (msg::SET_ENGINE_LOCK, messages::set_engine_lock(t, lock::NONE)?),
            Step::GetNmea => (msg::GET_NMEA_TYPES, messages::empty(t, msg::GET_NMEA_TYPES)?),
            Step::SetNmea => (msg::SET_NMEA_TYPES, messages::set_nmea_types(t, self.nmea_before | nmea_mask::SESSION)?),
            Step::Register => (msg::REG_EVENTS, messages::register_events(t, event::SESSION)?),
            Step::Start => (
                msg::START,
                messages::start(
                    t,
                    messages::Start {
                        session: self.config.session,
                        recurrence: ids::recurrence::PERIODIC,
                        accuracy: ids::accuracy::HIGH,
                        intermediate: ids::intermediate::ON,
                        interval_ms: self.config.interval_ms,
                    },
                )?,
            ),
            Step::Stop => (msg::STOP, messages::stop(t, self.config.session)?),
            _ => return Err(Error::State),
        };
        Ok((t, id, body))
    }

    fn enter(&mut self, step: Step, now: u64, out: &mut Output<'_>) -> Result<()> {
        self.step = step;
        out.reports.push(Report::Entered(step));
        if step == Step::Running {
            return Ok(());
        }
        let (t, id, body) = self.request_for(step)?;
        self.send(body, t, id, Purpose::Flow, now, out)
    }

    fn close(&mut self, step: Step, out: &mut Output<'_>) -> Result<()> {
        let mut body = Vec::with_capacity(20);
        for word in [QRTR_DEL_CLIENT, self.local.node, self.local.port, 0, 0] {
            body.extend_from_slice(&word.to_le_bytes());
        }
        out.transmit.push(
            Packet {
                kind: QRTR_DEL_CLIENT,
                source: self.local,
                destination: Address { node: BROADCAST_NODE, port: CONTROL_PORT },
                confirm_rx: false,
                body: &body,
            }
            .encode()?,
        );
        self.step = step;
        out.reports.push(Report::Entered(step));
        Ok(())
    }

    fn fail(&mut self, step: Step, cause: Cause, out: &mut Output<'_>) -> Result<()> {
        out.reports.push(Report::Failed { step, cause });
        self.close(Step::Failed, out)
    }

    fn complete(
        &mut self,
        p: Pending,
        result: core::result::Result<Value, Cause>,
        now: u64,
        out: &mut Output<'_>,
    ) -> Result<()> {
        match p.purpose {
            Purpose::Assist => {
                out.reports.push(Report::Injected { id: p.id, result: result.map(|_| ()) });
                Ok(())
            }
            Purpose::Orbit => self.orbit_answer(result, now, out),
            Purpose::Flow => self.flow_answer(result, now, out),
        }
    }

    fn flow_answer(
        &mut self,
        result: core::result::Result<Value, Cause>,
        now: u64,
        out: &mut Output<'_>,
    ) -> Result<()> {
        let step = self.step;
        match (step, result) {
            (Step::Revision, Ok(Value::Revision(r))) => {
                out.reports.push(Report::Revision(r));
                self.enter(Step::GetLock, now, out)
            }
            (Step::Revision, Ok(_)) => self.enter(Step::GetLock, now, out),
            (Step::Revision, Err(cause)) => {
                out.reports.push(Report::Skipped { step, cause });
                self.enter(Step::GetLock, now, out)
            }
            (Step::GetLock, Ok(value)) => {
                let current = if let Value::Lock(l) = value { l } else { 0 };
                out.reports.push(Report::Lock(current));
                self.enter(if current == lock::NONE { Step::GetNmea } else { Step::SetLock }, now, out)
            }
            (Step::SetLock, Ok(_)) => self.enter(Step::GetNmea, now, out),
            (Step::GetLock | Step::SetLock, Err(cause)) => self.retry(step, cause, true, now, out),
            (Step::GetNmea, Ok(value)) => {
                self.nmea_before = if let Value::NmeaTypes(m) = value { m } else { 0 };
                if self.nmea_before & nmea_mask::SESSION == nmea_mask::SESSION {
                    out.reports.push(Report::NmeaTypes { before: self.nmea_before, after: self.nmea_before });
                    self.enter(Step::Register, now, out)
                } else {
                    self.enter(Step::SetNmea, now, out)
                }
            }
            (Step::SetNmea, Ok(_)) => {
                let after = self.nmea_before | nmea_mask::SESSION;
                out.reports.push(Report::NmeaTypes { before: self.nmea_before, after });
                self.enter(Step::Register, now, out)
            }
            // Binary reports carry the position; NMEA is only a cross-check, so its setup is not fatal.
            (Step::GetNmea | Step::SetNmea, Err(cause)) => {
                out.reports.push(Report::Skipped { step, cause });
                self.enter(Step::Register, now, out)
            }
            (Step::Register, Ok(_)) => self.enter(Step::Start, now, out),
            (Step::Register, Err(cause)) => self.fail(step, cause, out),
            (Step::Start, Ok(_)) => self.enter(Step::Running, now, out),
            (Step::Start, Err(cause)) => self.retry(step, cause, false, now, out),
            (Step::Stop, Ok(_)) => self.close(Step::Closed, out),
            (Step::Stop, Err(cause)) => {
                out.reports.push(Report::Skipped { step, cause });
                self.close(Step::Closed, out)
            }
            _ => Err(Error::State),
        }
    }

    fn retry(&mut self, step: Step, cause: Cause, lock_step: bool, now: u64, out: &mut Output<'_>) -> Result<()> {
        let used = if lock_step { &mut self.lock_retried } else { &mut self.start_retried };
        if *used {
            return self.fail(step, cause, out);
        }
        *used = true;
        out.reports.push(Report::Retrying { step, cause });
        self.enter(step, now, out)
    }

    fn send_orbit_part(&mut self, now: u64, out: &mut Output<'_>) -> Result<()> {
        let t = self.take_transaction()?;
        let o = self.orbit.as_ref().ok_or(Error::State)?;
        let parts = Parts::new(&o.data, o.max_part, None)?;
        let part = parts.get(o.part).ok_or(Error::Range)?;
        let (id, number, total) = (o.id, part.number, part.total);
        let body = messages::inject_orbit_part(t, id, &part)?;
        out.reports.push(Report::OrbitPart { id, part: number, total });
        self.send(body, t, id, Purpose::Orbit, now, out)
    }

    fn orbit_answer(
        &mut self,
        result: core::result::Result<Value, Cause>,
        now: u64,
        out: &mut Output<'_>,
    ) -> Result<()> {
        let Some(o) = self.orbit.as_mut() else { return Ok(()) };
        let (id, part) = (o.id, o.part);
        match result {
            Ok(value) => {
                if matches!(value, Value::Part(n) if n != part) {
                    self.orbit = None;
                    out.reports.push(Report::OrbitRejected { id, part, cause: Cause::Malformed });
                    return Ok(());
                }
                let total = Parts::new(&o.data, o.max_part, None)?.total();
                if part == total {
                    self.orbit = None;
                    out.reports.push(Report::OrbitDone { id, parts: total });
                    return Ok(());
                }
                o.part += 1;
                self.send_orbit_part(now, out)
            }
            Err(Cause::Status(status::UNSUPPORTED)) if id == msg::INJECT_PREDICTED_ORBITS && part == 1 => {
                o.id = msg::INJECT_XTRA_DATA;
                out.reports.push(Report::OrbitFallback);
                self.send_orbit_part(now, out)
            }
            Err(cause) => {
                self.orbit = None;
                out.reports.push(Report::OrbitRejected { id, part, cause });
                Ok(())
            }
        }
    }
}
