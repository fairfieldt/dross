// SPDX-License-Identifier: GPL-2.0-or-later
//! One reader per fresh OPWR status connection. A reply timeout/protocol loss
//! retires this client; recovery explicitly obtains another Directory endpoint.
use crate::{
    battery::{self, Snapshot},
    events::{Availability, Event},
    provider, service, wire,
};
use dross_rt::{
    Error,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    protocol::{directory, frame::Frame, schema::*},
    sys,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub potential_fields: u32,
    pub operations: u32,
    pub platform: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    Frame,
    Correlation,
    Shape,
    Freshness,
    Generation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    Directory(directory::ClientError),
    NotSent(Error),
    OutcomeUnknown(Error),
    InvalidReply(ProtocolError),
    Status(i32),
    Retired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Description(Description),
    State(Snapshot),
    Event(Event),
    Lid(crate::lid::State),
    Status(i32),
}
fn parse(bytes: &[u8], handles: usize, op: u32, id: u64, now: u64) -> Result<Value, ProtocolError> {
    let frame = Frame::parse(bytes, handles).map_err(|_| ProtocolError::Frame)?;
    if handles != 0
        || !frame.header.supported(PROTOCOL_POWER, MAJOR_POWER)
        || frame.header.kind != KIND_REPLY
    {
        return Err(ProtocolError::Frame);
    }
    if frame.header.ordinal != op || frame.header.request_id != id {
        return Err(ProtocolError::Correlation);
    }
    let status = i32::from_le_bytes(
        frame
            .body
            .get(..4)
            .ok_or(ProtocolError::Shape)?
            .try_into()
            .unwrap(),
    );
    let data = &frame.body[4..];
    if status != STATUS_OK {
        if status > 0 || !data.is_empty() {
            return Err(ProtocolError::Shape);
        }
        return Ok(Value::Status(status));
    }
    match op {
        POWER_DESCRIBE if data.len() == 16 => {
            let d = |at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
            if (d(0), d(8), d(12)) != (battery::FIELDS, wire::PLATFORM_APPLE, 0) || d(4) & 3 != 3 {
                return Err(ProtocolError::Shape);
            }
            Ok(Value::Description(Description {
                potential_fields: d(0),
                operations: d(4),
                platform: d(8),
            }))
        }
        POWER_STATE => {
            let snapshot = Snapshot::decode(data).ok_or(ProtocolError::Shape)?;
            if !snapshot.usable(now) {
                return Err(ProtocolError::Freshness);
            }
            Ok(Value::State(snapshot))
        }
        POWER_WATCH => Ok(Value::Event(
            Event::decode(data, now).ok_or(ProtocolError::Freshness)?,
        )),
        POWER_LID_STATE => Ok(Value::Lid(
            crate::lid::State::decode(data, now).ok_or(ProtocolError::Freshness)?,
        )),
        _ => Err(ProtocolError::Shape),
    }
}
fn observe(previous: &mut Option<Snapshot>, snapshot: Snapshot) -> Result<(), ProtocolError> {
    if previous.is_some_and(|old| {
        if old.generation == snapshot.generation {
            old != snapshot
        } else {
            snapshot.generation < old.generation || snapshot.started_ns < old.finished_ns
        }
    }) {
        return Err(ProtocolError::Generation);
    }
    *previous = Some(snapshot);
    Ok(())
}
fn observe_event(previous: &mut Option<Event>, event: Event) -> Result<(), ProtocolError> {
    if previous.is_some_and(|old| {
        event.revision <= old.revision
            || event.observed_ns < old.observed_ns
            || matches!(
                old.availability,
                Availability::SourceLost | Availability::InvalidSource
            ) && event.availability != old.availability
    }) {
        return Err(ProtocolError::Generation);
    }
    *previous = Some(event);
    Ok(())
}
fn valid_deadline(now: u64, deadline: u64) -> Result<(), Error> {
    if deadline <= now {
        return Err(Error::TimedOut);
    }
    if deadline == u64::MAX || deadline - now > wire::MAX_DEADLINE_NS {
        return Err(Error::InvalidArgs);
    }
    Ok(())
}
pub struct Client {
    endpoint: Option<Channel>,
    next: u64,
    previous: Option<Snapshot>,
    event: Option<Event>,
}
impl Client {
    pub fn connect(
        directory: &mut directory::Client,
        deadline: Deadline,
    ) -> Result<Self, ClientError> {
        valid_deadline(sys::clock(), deadline.as_monotonic_ns()).map_err(ClientError::NotSent)?;
        let connection = directory
            .connect(
                provider::NAME,
                PROTOCOL_POWER,
                directory::ENDPOINT_RIGHTS,
                deadline,
            )
            .map_err(ClientError::Directory)?;
        Self::from_endpoint(connection.endpoint)
    }
    /// Direct private status compatibility. The supplied endpoint must be fresh,
    /// with no retained aliases/other readers or previously queued requests.
    pub fn from_endpoint(endpoint: OwnedHandle) -> Result<Self, ClientError> {
        let endpoint = service::checked_channel(endpoint).map_err(ClientError::NotSent)?;
        Ok(Self {
            endpoint: Some(endpoint),
            next: 1,
            previous: None,
            event: None,
        })
    }
    pub fn retired(&self) -> bool {
        self.endpoint.is_none()
    }
    fn call(
        &mut self,
        ordinal: u32,
        deadline: Deadline,
        wait_until: Option<Deadline>,
    ) -> Result<Value, ClientError> {
        if self.endpoint.is_none() {
            return Err(ClientError::Retired);
        }
        let started = sys::clock();
        valid_deadline(started, deadline.as_monotonic_ns()).map_err(ClientError::NotSent)?;
        if wait_until.is_some_and(|w| {
            w.as_monotonic_ns() <= started || w.as_monotonic_ns() >= deadline.as_monotonic_ns()
        }) {
            return Err(ClientError::NotSent(Error::InvalidArgs));
        }
        let Some(next) = self.next.checked_add(1) else {
            self.endpoint.take();
            return Err(ClientError::Retired);
        };
        let id = self.next;
        self.next = next;
        let mut bytes = [0; wire::MAX_REQUEST_BYTES];
        let length = if let Some(wait) = wait_until {
            bytes = wire::watch_request(
                id,
                deadline.as_monotonic_ns(),
                self.event.map_or(0, |e| e.revision),
                wait.as_monotonic_ns(),
            )
            .ok_or(ClientError::NotSent(Error::InvalidArgs))?;
            wire::MAX_REQUEST_BYTES
        } else {
            let call = wire::request(ordinal, id, deadline.as_monotonic_ns())
                .ok_or(ClientError::NotSent(Error::InvalidArgs))?;
            bytes[..call.len()].copy_from_slice(&call);
            call.len()
        };
        let endpoint = self.endpoint.as_ref().unwrap();
        loop {
            if deadline.has_elapsed() {
                return Err(ClientError::NotSent(Error::TimedOut));
            }
            match sys::channel_write(endpoint.as_handle().as_raw(), &bytes[..length], &[]) {
                Ok(()) => break,
                Err(Error::ShouldWait) => dross_rt::thread::sleep(Duration::from_millis(1)),
                Err(error) => {
                    self.endpoint.take();
                    return Err(ClientError::NotSent(error));
                }
            }
        }
        let result = (|| {
            // Allocation failure after send is outcome-unknown too. Message
            // owns/closes every attachment, including on invalid reply paths.
            let reply = owned::receive(endpoint.as_handle().as_untyped(), deadline)
                .map_err(ClientError::OutcomeUnknown)?;
            if deadline.has_elapsed() {
                return Err(ClientError::OutcomeUnknown(Error::TimedOut));
            }
            let value = parse(
                reply.bytes(),
                reply.handle_count(),
                ordinal,
                id,
                sys::clock(),
            )
            .map_err(ClientError::InvalidReply)?;
            if let Value::State(snapshot) = value {
                observe(&mut self.previous, snapshot).map_err(ClientError::InvalidReply)?;
            }
            if let Value::Event(event) = value {
                if event.observed_ns > wait_until.unwrap().as_monotonic_ns() {
                    return Err(ClientError::InvalidReply(ProtocolError::Freshness));
                }
                if let Some(snapshot) = event.snapshot {
                    observe(&mut self.previous, snapshot).map_err(ClientError::InvalidReply)?;
                }
                observe_event(&mut self.event, event).map_err(ClientError::InvalidReply)?;
            }
            if let Value::Lid(state) = value {
                if state.started_ns < started {
                    return Err(ClientError::InvalidReply(ProtocolError::Freshness));
                }
            }
            Ok(value)
        })();
        if matches!(
            result,
            Err(ClientError::OutcomeUnknown(_) | ClientError::InvalidReply(_))
        ) {
            self.endpoint.take();
        }
        match result? {
            Value::Status(status) => Err(ClientError::Status(status)),
            value => Ok(value),
        }
    }
    pub fn describe(&mut self, deadline: Deadline) -> Result<Description, ClientError> {
        match self.call(POWER_DESCRIBE, deadline, None)? {
            Value::Description(value) => Ok(value),
            _ => unreachable!(),
        }
    }
    pub fn state(&mut self, deadline: Deadline) -> Result<Snapshot, ClientError> {
        match self.call(POWER_STATE, deadline, None)? {
            Value::State(value) => Ok(value),
            _ => unreachable!(),
        }
    }
    /// Blocks only this independent status connection. TimedOut from the
    /// service leaves the cursor/endpoint intact; transport loss retires it.
    /// Reconnect starts at revision0 and cannot reuse a previous incarnation.
    pub fn watch(
        &mut self,
        wait_until: Deadline,
        deadline: Deadline,
    ) -> Result<Event, ClientError> {
        match self.call(POWER_WATCH, deadline, Some(wait_until))? {
            Value::Event(event) => Ok(event),
            _ => unreachable!(),
        }
    }
    pub fn last_event(&self) -> Option<Event> {
        self.event
    }
    pub fn lid_state(&mut self, deadline: Deadline) -> Result<crate::lid::State, ClientError> {
        match self.call(POWER_LID_STATE, deadline, None)? {
            Value::Lid(state) => Ok(state),
            _ => unreachable!(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_client_reply_contract_correlates_and_never_accepts_stale_or_attached_data() {
        let request = wire::Request {
            ordinal: POWER_STATE,
            id: 7,
            deadline: 100,
        };
        let sample = Snapshot {
            valid: battery::CAPACITY,
            generation: 1,
            started_ns: 1,
            finished_ns: 2,
            ..Snapshot::default()
        };
        let reply = wire::respond(request, Some(sample), 3, false);
        assert_eq!(
            parse(reply.bytes(), 0, POWER_STATE, 7, 3),
            Ok(Value::State(sample))
        );
        assert_eq!(
            parse(reply.bytes(), 0, POWER_STATE, 8, 3),
            Err(ProtocolError::Correlation)
        );
        assert_eq!(
            parse(reply.bytes(), 0, POWER_DESCRIBE, 7, 3),
            Err(ProtocolError::Correlation)
        );
        assert!(parse(reply.bytes(), 1, POWER_STATE, 7, 3).is_err());
        assert_eq!(
            parse(reply.bytes(), 0, POWER_STATE, 7, battery::MAX_AGE_NS + 2),
            Err(ProtocolError::Freshness)
        );
    }
    #[test]
    fn fresh_snapshot_generations_are_immutable_and_do_not_move_backwards() {
        let first = Snapshot {
            generation: 2,
            started_ns: 1,
            finished_ns: 2,
            ..Snapshot::default()
        };
        let mut previous = None;
        observe(&mut previous, first).unwrap();
        observe(&mut previous, first).unwrap();
        assert_eq!(
            observe(&mut previous, Snapshot { flags: 1, ..first }),
            Err(ProtocolError::Generation)
        );
        assert_eq!(
            observe(
                &mut previous,
                Snapshot {
                    generation: 1,
                    ..first
                }
            ),
            Err(ProtocolError::Generation)
        );
        assert_eq!(
            observe(
                &mut previous,
                Snapshot {
                    generation: 3,
                    started_ns: 1,
                    ..first
                }
            ),
            Err(ProtocolError::Generation)
        );
    }
    #[test]
    fn request_deadline_is_caller_wide_finite_and_bounded() {
        assert_eq!(valid_deadline(1, 1), Err(Error::TimedOut));
        assert_eq!(valid_deadline(1, u64::MAX), Err(Error::InvalidArgs));
        assert_eq!(
            valid_deadline(1, wire::MAX_DEADLINE_NS + 2),
            Err(Error::InvalidArgs)
        );
        assert!(valid_deadline(1, 2).is_ok());
    }
    #[test]
    fn event_revisions_are_connection_local_monotonic_and_terminal_loss_is_sticky() {
        let event = Event {
            revision: 7,
            observed_ns: 10,
            availability: Availability::NotReady,
            snapshot: None,
        };
        let mut first = None;
        let mut second = None;
        observe_event(&mut first, event).unwrap();
        observe_event(&mut second, event).unwrap();
        assert_eq!(
            observe_event(&mut first, event),
            Err(ProtocolError::Generation)
        );
        assert_eq!(
            observe_event(
                &mut first,
                Event {
                    revision: 8,
                    observed_ns: 9,
                    ..event
                }
            ),
            Err(ProtocolError::Generation)
        );
        let lost = Event {
            revision: 8,
            observed_ns: 11,
            availability: Availability::SourceLost,
            snapshot: None,
        };
        observe_event(&mut first, lost).unwrap();
        assert_eq!(
            observe_event(
                &mut first,
                Event {
                    revision: 9,
                    observed_ns: 12,
                    ..event
                }
            ),
            Err(ProtocolError::Generation)
        );
        let request = wire::WatchRequest {
            request: wire::Request {
                ordinal: POWER_WATCH,
                id: 1,
                deadline: 100,
            },
            after_revision: 0,
            wait_until: 50,
        };
        let reply = wire::watched(request, event);
        assert_eq!(
            parse(reply.bytes(), 0, POWER_WATCH, 1, 11),
            Ok(Value::Event(event))
        );
        assert!(parse(reply.bytes(), 1, POWER_WATCH, 1, 11).is_err());
        assert!(parse(reply.bytes(), 0, POWER_WATCH, 2, 11).is_err());
    }
    #[test]
    fn describe_negotiates_additive_operations_without_changing_state_shape() {
        let request = wire::Request {
            ordinal: POWER_DESCRIBE,
            id: 2,
            deadline: 100,
        };
        let reply = wire::respond(request, None, 1, false);
        let Value::Description(description) =
            parse(reply.bytes(), 0, POWER_DESCRIBE, 2, 1).unwrap()
        else {
            panic!();
        };
        assert_eq!(description.operations, 0xb);
        let mut future = reply.bytes().to_vec();
        future[40..44].copy_from_slice(&(0x8000_000b_u32).to_le_bytes());
        assert!(parse(&future, 0, POWER_DESCRIBE, 2, 1).is_ok());
    }
}
