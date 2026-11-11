// SPDX-License-Identifier: GPL-2.0-or-later
//! OPWR major1 over the existing OSCP frame. No attachments, addresses, raw
//! register values or platform-private sleep structures cross this interface.
use crate::{
    battery::{self, Snapshot},
    events::Event,
};
use dross_rt::protocol::{
    frame::{Frame, Header},
    schema::*,
};

pub const CALL_REQUEST_BYTES: usize = 40;
pub const MAX_REQUEST_BYTES: usize = 56;
pub const MAX_REPLY_BYTES: usize = 36 + crate::events::BYTES;
pub const MAX_DEADLINE_NS: u64 = 2_000_000_000;
pub const PLATFORM_APPLE: u32 = 1;
pub const OPERATIONS: u32 = (1 << POWER_DESCRIBE) | (1 << POWER_STATE) | (1 << POWER_WATCH);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub ordinal: u32,
    pub id: u64,
    pub deadline: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchRequest {
    pub request: Request,
    pub after_revision: u64,
    pub wait_until: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incoming {
    Call(Request),
    Watch(WatchRequest),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub header: Header,
    pub status: i32,
}
/// None means an uncorrelatable malformed envelope; close the endpoint.
pub fn incoming(bytes: &[u8], handles: usize, now: u64) -> Result<Incoming, Option<Rejection>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| None)?;
    let fail = |status| {
        Some(Rejection {
            header: frame.header,
            status,
        })
    };
    if frame.header.kind != KIND_REQUEST {
        return Err(None);
    }
    if !frame.header.supported(PROTOCOL_POWER, MAJOR_POWER) {
        return Err(fail(STATUS_UNSUPPORTED));
    }
    if handles != 0 {
        return Err(fail(STATUS_MALFORMED));
    }
    if ![
        POWER_DESCRIBE,
        POWER_STATE,
        POWER_SUSPEND,
        POWER_WATCH,
        POWER_LID_STATE,
    ]
    .contains(&frame.header.ordinal)
    {
        return Err(fail(STATUS_UNSUPPORTED));
    }
    let expected = if frame.header.ordinal == POWER_WATCH {
        24
    } else {
        8
    };
    if frame.body.len() != expected {
        return Err(fail(STATUS_MALFORMED));
    }
    let deadline = u64::from_le_bytes(frame.body[..8].try_into().unwrap());
    if deadline <= now {
        return Err(fail(STATUS_TIMED_OUT));
    }
    if deadline == u64::MAX || deadline - now > MAX_DEADLINE_NS {
        return Err(fail(STATUS_MALFORMED));
    }
    let request = Request {
        ordinal: frame.header.ordinal,
        id: frame.header.request_id,
        deadline,
    };
    if request.ordinal == POWER_WATCH {
        let after_revision = u64::from_le_bytes(frame.body[8..16].try_into().unwrap());
        let wait_until = u64::from_le_bytes(frame.body[16..24].try_into().unwrap());
        if wait_until >= deadline {
            return Err(fail(STATUS_MALFORMED));
        }
        Ok(Incoming::Watch(WatchRequest {
            request,
            after_revision,
            wait_until,
        }))
    } else {
        Ok(Incoming::Call(request))
    }
}
/// Compatibility decoder for immediate calls. Watch's additional fields are
/// available only through `incoming`; this helper cannot silently drop them.
pub fn decode(bytes: &[u8], handles: usize, now: u64) -> Result<Request, Option<Rejection>> {
    match incoming(bytes, handles, now)? {
        Incoming::Call(request) => Ok(request),
        Incoming::Watch(_) => Err(Some(Rejection {
            header: Frame::parse(bytes, handles).map_err(|_| None)?.header,
            status: STATUS_UNSUPPORTED,
        })),
    }
}
pub fn request(ordinal: u32, id: u64, deadline: u64) -> Option<[u8; CALL_REQUEST_BYTES]> {
    if ordinal == POWER_WATCH {
        return None;
    }
    let header = Header::new(PROTOCOL_POWER, MAJOR_POWER, KIND_REQUEST, ordinal, id, 8, 0).ok()?;
    let mut bytes = [0; CALL_REQUEST_BYTES];
    header.encode(&mut bytes).ok()?;
    bytes[32..].copy_from_slice(&deadline.to_le_bytes());
    Some(bytes)
}
pub fn watch_request(
    id: u64,
    deadline: u64,
    after_revision: u64,
    wait_until: u64,
) -> Option<[u8; MAX_REQUEST_BYTES]> {
    if wait_until >= deadline {
        return None;
    }
    let mut bytes = [0; MAX_REQUEST_BYTES];
    Header::new(
        PROTOCOL_POWER,
        MAJOR_POWER,
        KIND_REQUEST,
        POWER_WATCH,
        id,
        24,
        0,
    )
    .ok()?
    .encode(&mut bytes)
    .ok()?;
    bytes[32..40].copy_from_slice(&deadline.to_le_bytes());
    bytes[40..48].copy_from_slice(&after_revision.to_le_bytes());
    bytes[48..56].copy_from_slice(&wait_until.to_le_bytes());
    Some(bytes)
}
#[derive(Clone, Debug)]
pub struct Reply {
    bytes: [u8; MAX_REPLY_BYTES],
    length: usize,
}
impl Reply {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    pub fn status(ordinal: u32, id: u64, status: i32) -> Self {
        Self::new(ordinal, id, status, &[])
    }
    fn new(ordinal: u32, id: u64, status: i32, payload: &[u8]) -> Self {
        assert!(status <= 0 && (status == 0 || payload.is_empty()));
        let length = 36 + payload.len();
        let mut bytes = [0; MAX_REPLY_BYTES];
        Header::new(
            PROTOCOL_POWER,
            MAJOR_POWER,
            KIND_REPLY,
            ordinal,
            id,
            4 + payload.len(),
            0,
        )
        .unwrap()
        .encode(&mut bytes)
        .unwrap();
        bytes[32..36].copy_from_slice(&status.to_le_bytes());
        bytes[36..length].copy_from_slice(payload);
        Self { bytes, length }
    }
}
/// Called only for a current, admitted observation. No queued event history or
/// physical completion proof is manufactured when a client misses revisions.
pub fn watched(request: WatchRequest, event: Event) -> Reply {
    Reply::new(POWER_WATCH, request.request.id, STATUS_OK, &event.encode())
}
/// One bounded wait, coalescing to the current observation. A separate wait
/// bound lets the server return TimedOut before the caller's transport expiry.
pub fn collect(request: WatchRequest, event: Event, now: u64) -> Option<Reply> {
    let base = request.request;
    let status = if now >= base.deadline {
        Some(STATUS_TIMED_OUT)
    } else if request.after_revision > event.revision {
        Some(STATUS_MALFORMED)
    } else if event.revision > request.after_revision
        && event.observed_ns <= request.wait_until
        && event.snapshot.is_none_or(|s| s.usable(now))
    {
        return Some(watched(request, event));
    } else if now >= request.wait_until {
        Some(STATUS_TIMED_OUT)
    } else {
        None
    };
    status.map(|s| Reply::status(base.ordinal, base.id, s))
}
/// Read-only endpoint policy is distinct from transport WRITE rights. The
/// control endpoint still cannot suspend on this unsupported Apple backend.
pub fn respond(request: Request, snapshot: Option<Snapshot>, now: u64, control: bool) -> Reply {
    respond_with_lid(request, snapshot, now, control, false)
}
pub fn lid_state(request: Request, state: crate::lid::State) -> Reply {
    Reply::new(request.ordinal, request.id, STATUS_OK, &state.encode())
}
pub fn respond_with_lid(
    request: Request,
    snapshot: Option<Snapshot>,
    now: u64,
    control: bool,
    lid: bool,
) -> Reply {
    if now >= request.deadline {
        return Reply::status(request.ordinal, request.id, STATUS_TIMED_OUT);
    }
    match request.ordinal {
        POWER_DESCRIBE => {
            let mut info = [0; 16];
            info[..4].copy_from_slice(&battery::FIELDS.to_le_bytes());
            info[4..8].copy_from_slice(
                &(OPERATIONS | if lid { 1 << POWER_LID_STATE } else { 0 }).to_le_bytes(),
            );
            info[8..12].copy_from_slice(&PLATFORM_APPLE.to_le_bytes());
            Reply::new(request.ordinal, request.id, STATUS_OK, &info)
        }
        POWER_STATE => match snapshot.filter(|s| s.usable(now)) {
            Some(snapshot) => {
                Reply::new(request.ordinal, request.id, STATUS_OK, &snapshot.encode())
            }
            None => Reply::status(request.ordinal, request.id, STATUS_UNAVAILABLE),
        },
        POWER_SUSPEND => Reply::status(
            request.ordinal,
            request.id,
            if control {
                STATUS_UNSUPPORTED
            } else {
                STATUS_DENIED
            },
        ),
        _ => Reply::status(request.ordinal, request.id, STATUS_UNSUPPORTED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn status(r: &Reply) -> i32 {
        i32::from_le_bytes(r.bytes()[32..36].try_into().unwrap())
    }
    #[test]
    fn public_frame_exact_deadline_correlation_and_out_of_order_ids() {
        for id in [7, 2, 9] {
            let b = request(POWER_STATE, id, 100).unwrap();
            let r = decode(&b, 0, 1).unwrap();
            assert_eq!(r.id, id);
            let reply = respond(r, None, 2, false);
            assert_eq!(status(&reply), STATUS_UNAVAILABLE);
            let f = Frame::parse(reply.bytes(), 0).unwrap();
            assert_eq!(f.header.request_id, id);
            assert_eq!(f.body.len(), 4);
        }
        let b = request(POWER_STATE, 1, u64::MAX).unwrap();
        assert_eq!(
            decode(&b, 0, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        let b = request(POWER_STATE, 1, 5).unwrap();
        assert_eq!(
            decode(&b, 0, 5).unwrap_err().unwrap().status,
            STATUS_TIMED_OUT
        );
        let mut b = request(POWER_STATE, 1, 100).unwrap();
        b[24] = 1;
        assert_eq!(
            decode(&b, 1, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        assert!(decode(&b[..39], 1, 1).unwrap_err().is_none());
    }
    #[test]
    fn state_requires_fresh_valid_snapshot_and_preserves_signed_units() {
        let request = Request {
            ordinal: POWER_STATE,
            id: 1,
            deadline: 100,
        };
        let snapshot = Snapshot {
            valid: battery::CURRENT,
            current_ma: -2100,
            generation: 1,
            started_ns: 1,
            finished_ns: 2,
            ..Snapshot::default()
        };
        let reply = respond(request, Some(snapshot), 3, false);
        assert_eq!(status(&reply), 0);
        assert_eq!(Snapshot::decode(&reply.bytes()[36..]), Some(snapshot));
        assert_eq!(
            status(&respond(request, Some(snapshot), 100, false)),
            STATUS_TIMED_OUT
        );
    }
    #[test]
    fn describe_cannot_advertise_sleep_and_no_control_grant_in_status() {
        let req = Request {
            ordinal: POWER_DESCRIBE,
            id: 1,
            deadline: 100,
        };
        let reply = respond(req, None, 1, false);
        assert_eq!(
            u32::from_le_bytes(reply.bytes()[40..44].try_into().unwrap()),
            0xb
        );
        let req = Request {
            ordinal: POWER_SUSPEND,
            ..req
        };
        assert_eq!(status(&respond(req, None, 1, false)), STATUS_DENIED);
        assert_eq!(status(&respond(req, None, 1, true)), STATUS_UNSUPPORTED);
    }
    #[test]
    fn lid_is_additive_and_success_has_no_battery_or_watch_fields() {
        let describe = Request {
            ordinal: POWER_DESCRIBE,
            id: 7,
            deadline: 100,
        };
        for (configured, operations) in [(false, 0xb), (true, 0x1b)] {
            let reply = respond_with_lid(describe, None, 1, false, configured);
            assert_eq!(
                u32::from_le_bytes(reply.bytes()[40..44].try_into().unwrap()),
                operations
            );
        }
        let call = Request {
            ordinal: POWER_LID_STATE,
            ..describe
        };
        assert_eq!(
            decode(&request(POWER_LID_STATE, 7, 100).unwrap(), 0, 1),
            Ok(call)
        );
        assert_eq!(status(&respond(call, None, 1, false)), STATUS_UNSUPPORTED);
        let state = crate::lid::State {
            closed: false,
            started_ns: 2,
            finished_ns: 3,
        };
        let reply = lid_state(call, state);
        assert_eq!(reply.bytes().len(), 36 + 24);
        assert_eq!(
            crate::lid::State::decode(&reply.bytes()[36..], 4),
            Some(state)
        );
        assert_eq!(battery::BYTES, 64);
        assert_eq!(crate::events::BYTES, 88);
    }
    #[test]
    fn watch_has_exact_extra_fields_and_separate_wait_transport_deadlines() {
        let bytes = watch_request(9, 100, 7, 50).unwrap();
        let Incoming::Watch(w) = incoming(&bytes, 0, 1).unwrap() else {
            panic!();
        };
        assert_eq!(
            (
                w.request.id,
                w.after_revision,
                w.wait_until,
                w.request.deadline
            ),
            (9, 7, 50, 100)
        );
        assert!(
            decode(&bytes, 0, 1).is_err(),
            "immediate-only compatibility cannot drop Watch fields"
        );
        assert!(request(POWER_WATCH, 9, 100).is_none());
        assert!(watch_request(9, 100, 7, 100).is_none());
        assert!(incoming(&bytes[..40], 0, 1).is_err());
        let mut attached = bytes;
        attached[24] = 1;
        assert_eq!(
            incoming(&attached, 1, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        let mut wrong = bytes;
        wrong[48..].copy_from_slice(&100u64.to_le_bytes());
        assert_eq!(
            incoming(&wrong, 0, 1).unwrap_err().unwrap().status,
            STATUS_MALFORMED
        );
        let mut zero = bytes;
        zero[16..24].fill(0);
        assert!(incoming(&zero, 0, 1).unwrap_err().is_none());
    }
    #[test]
    fn watch_waits_without_consuming_cursor_and_coalesces_without_replay_queue() {
        use crate::events::{Availability, Event};
        let request = WatchRequest {
            request: Request {
                ordinal: POWER_WATCH,
                id: 9,
                deadline: 100,
            },
            after_revision: 2,
            wait_until: 50,
        };
        let old = Event {
            revision: 2,
            observed_ns: 1,
            availability: Availability::NotReady,
            snapshot: None,
        };
        assert!(collect(request, old, 10).is_none());
        assert_eq!(
            status(&collect(request, old, 50).unwrap()),
            STATUS_TIMED_OUT
        );
        let newer = Event {
            revision: 5,
            observed_ns: 20,
            ..old
        };
        let reply = collect(request, newer, 49).unwrap();
        assert_eq!(status(&reply), STATUS_OK);
        assert_eq!(
            crate::events::Event::decode(&reply.bytes()[36..], 49),
            Some(newer)
        );
        let late = Event {
            observed_ns: 51,
            ..newer
        };
        assert_eq!(
            status(&collect(request, late, 51).unwrap()),
            STATUS_TIMED_OUT
        );
        assert_eq!(
            status(
                &collect(
                    WatchRequest {
                        after_revision: 6,
                        ..request
                    },
                    newer,
                    49
                )
                .unwrap()
            ),
            STATUS_MALFORMED
        );
        assert_eq!(
            status(&collect(request, newer, 100).unwrap()),
            STATUS_TIMED_OUT
        );
    }
    #[test]
    fn sample_expiring_between_cache_turn_and_send_cannot_publish_stale_success() {
        use crate::events::{Availability, Event};
        let now = battery::MAX_AGE_NS + 2;
        let request = WatchRequest {
            request: Request {
                ordinal: POWER_WATCH,
                id: 1,
                deadline: now + 100,
            },
            after_revision: 0,
            wait_until: now + 50,
        };
        let event = Event {
            revision: 1,
            observed_ns: 1,
            availability: Availability::Available,
            snapshot: Some(Snapshot {
                valid: battery::CAPACITY,
                generation: 1,
                started_ns: 1,
                finished_ns: 1,
                ..Snapshot::default()
            }),
        };
        assert!(collect(request, event, now).is_none());
        assert_eq!(
            status(&collect(request, event, now + 50).unwrap()),
            STATUS_TIMED_OUT
        );
        let stale = Event {
            revision: 2,
            observed_ns: now,
            availability: Availability::Stale,
            snapshot: None,
        };
        let reply = collect(request, stale, now).unwrap();
        assert_eq!(Event::decode(&reply.bytes()[36..], now), Some(stale));
    }
}
