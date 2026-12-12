// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded independent OPWR connections. Transport rights do not select power
//! policy: only the supervisor may call the separate control admission method.
use crate::{
    battery::Snapshot,
    events::{Cache, Event, Input},
    wire,
};
use dross_abi::rights;
use dross_rt::{
    Error, Handle,
    owned::{Channel, OwnedHandle},
    sys,
};

pub const MAX_SESSIONS: usize = 16;
const REJECTION_WAIT_NS: u64 = 100_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id(u64);

pub fn checked_channel(handle: OwnedHandle) -> Result<Channel, Error> {
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    if !valid_channel(info[0], info[1]) {
        return Err(Error::AccessDenied);
    }
    // SAFETY: actual OBJECT_INFO established Channel and its operation rights.
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}
fn valid_channel(kind: u64, actual: u64) -> bool {
    let required = (rights::READ | rights::WRITE | rights::WAIT) as u64;
    kind == 2 && actual & required == required
}
enum Pending {
    Call(wire::Request),
    Watch(wire::WatchRequest),
    Lid {
        request: wire::Request,
        reply: Option<wire::Reply>,
    },
    Rejection {
        reply: wire::Reply,
        deadline: u64,
    },
}
impl Pending {
    fn deadline(&self) -> u64 {
        match self {
            Self::Call(r) => r.deadline,
            Self::Watch(r) => r.request.deadline,
            Self::Lid { request, .. } => request.deadline,
            Self::Rejection { deadline, .. } => *deadline,
        }
    }
    fn reply(&self, now: u64, event: Event, control: bool, lid: bool) -> Option<wire::Reply> {
        match self {
            Self::Call(r) => Some(wire::respond_with_lid(
                *r,
                event.snapshot,
                now,
                control,
                lid,
            )),
            Self::Watch(r) => wire::collect(*r, event, now),
            Self::Lid { request, reply } => {
                if lid {
                    reply.clone()
                } else {
                    Some(wire::Reply::status(
                        request.ordinal,
                        request.id,
                        dross_rt::protocol::schema::STATUS_UNSUPPORTED,
                    ))
                }
            }
            Self::Rejection { reply, .. } => Some(reply.clone()),
        }
    }
}
struct Session {
    id: Id,
    endpoint: Channel,
    control: bool,
    active: bool,
    pending: Option<Pending>,
    /// The pending reply is ready and the client's channel had no room for it: the next turn tries again.
    blocked: bool,
}
impl Session {
    /// One pending send and at most one receive per turn. A stalled reader does
    /// not hold a mutex or delay another connection/source/provider turn.
    fn flush(&mut self, now: u64, event: Event, lid: bool) -> bool {
        let Some(pending) = &self.pending else {
            return true;
        };
        if now >= pending.deadline() {
            return false;
        }
        let Some(reply) = pending.reply(now, event, self.control, lid) else {
            return true;
        };
        match sys::channel_write(self.endpoint.as_handle().as_raw(), reply.bytes(), &[]) {
            Ok(()) => self.pending = None,
            Err(Error::ShouldWait) => {
                self.blocked = true;
                return true;
            }
            Err(_) => return false,
        }
        self.blocked = false;
        true
    }
    fn step(&mut self, now: u64, event: Event, lid: bool) -> bool {
        if !self.active {
            return true;
        }
        if !self.flush(now, event, lid) {
            return false;
        }
        if self.pending.is_some() {
            return true;
        }
        let mut bytes = [0; wire::MAX_REQUEST_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (length, count) = match sys::channel_read(
            self.endpoint.as_handle().as_raw(),
            &mut bytes,
            &mut handles,
            0,
        ) {
            Ok(value) => value,
            Err(Error::TimedOut | Error::ShouldWait) => return true,
            Err(_) => return false,
        };
        for &handle in &handles[..count] {
            let _ = sys::close(handle);
        }
        let now = sys::clock();
        self.pending = Some(match wire::incoming(&bytes[..length], count, now) {
            Ok(wire::Incoming::Call(request))
                if request.ordinal == dross_rt::protocol::schema::POWER_LID_STATE =>
            {
                Pending::Lid {
                    request,
                    reply: None,
                }
            }
            Ok(wire::Incoming::Call(request)) => Pending::Call(request),
            Ok(wire::Incoming::Watch(request)) => Pending::Watch(request),
            Err(Some(rejection)) => Pending::Rejection {
                reply: wire::Reply::status(
                    rejection.header.ordinal,
                    rejection.header.request_id,
                    rejection.status,
                ),
                deadline: now.saturating_add(REJECTION_WAIT_NS),
            },
            Err(None) => return false,
        });
        self.flush(now, event, lid)
    }
}

pub struct Service {
    sessions: [Option<Session>; MAX_SESSIONS],
    next: u64,
    cache: Cache,
    lid: Option<crate::lid::SourceClient>,
    lid_inflight: Option<(Id, u64)>,
    /// Signalled when any connection has a message, so an idle loop can wait.
    wake: Option<Handle>,
    lid_cursor: usize,
}
impl Default for Service {
    fn default() -> Self {
        Self::new()
    }
}
impl Service {
    pub fn new() -> Self {
        Self {
            sessions: core::array::from_fn(|_| None),
            next: 1,
            cache: Cache::new(),
            lid: None,
            lid_inflight: None,
            wake: None,
            lid_cursor: 0,
        }
    }
    /// Bootstrap-only private route; ordinary provider offers cannot set it.
    pub fn set_lid_source(&mut self, endpoint: OwnedHandle) -> Result<(), Error> {
        if self.lid.is_some() {
            return Err(Error::Busy);
        }
        self.lid = Some(crate::lid::SourceClient::new(endpoint)?);
        Ok(())
    }
    /// Provider offers are staged inactive until the broker setup ACK is sent.
    /// Their authority is always read-only, irrespective of offer/packet bits.
    pub fn stage_status(&mut self, endpoint: OwnedHandle) -> Result<Id, Error> {
        self.add(endpoint, false, false)
    }
    pub fn add_status(&mut self, endpoint: OwnedHandle) -> Result<Id, Error> {
        self.add(endpoint, false, true)
    }
    /// Supervisor bootstrap only; never called from provider offer or OPWR data.
    pub fn add_control(&mut self, endpoint: OwnedHandle) -> Result<Id, Error> {
        self.add(endpoint, true, true)
    }
    fn add(&mut self, endpoint: OwnedHandle, control: bool, active: bool) -> Result<Id, Error> {
        if self.cache.failed() {
            return Err(Error::PeerClosed);
        }
        let slot = self
            .sessions
            .iter_mut()
            .find(|s| s.is_none())
            .ok_or(Error::NoResources)?;
        let next = self.next.checked_add(1).ok_or(Error::NoResources)?;
        let endpoint = checked_channel(endpoint)?;
        if let Some(wake) = self.wake {
            sys::channel_bind(endpoint.as_handle().as_raw(), wake, 1)?;
        }
        let id = Id(self.next);
        self.next = next;
        *slot = Some(Session {
            id,
            endpoint,
            control,
            active,
            pending: None,
            blocked: false,
        });
        Ok(id)
    }
    pub fn activate(&mut self, id: Id) -> Result<(), Error> {
        let s = self
            .sessions
            .iter_mut()
            .flatten()
            .find(|s| s.id == id)
            .ok_or(Error::NotFound)?;
        if s.active {
            return Err(Error::InvalidArgs);
        }
        s.active = true;
        Ok(())
    }
    pub fn remove(&mut self, id: Id) {
        if let Some(slot) = self
            .sessions
            .iter_mut()
            .find(|s| s.as_ref().is_some_and(|s| s.id == id))
        {
            *slot = None;
        }
    }
    /// Takes the clients' connections and their outstanding call or watch out, for the next run of powerd under
    /// init's `service` supervision: the clients keep their connection and never see the restart. Six words per
    /// connection (kind 0 none, 1 call, 2 watch; ordinal, id, deadline, after_revision, wait_until) and its handle.
    /// The supervisor's control connection isn't included: init gives the next run its own.
    pub fn handoff(&mut self, words: &mut [u64; 6 * MAX_SESSIONS], handles: &mut [Handle; MAX_SESSIONS]) -> usize {
        let mut n = 0;
        for slot in self.sessions.iter_mut() {
            if !slot.as_ref().is_some_and(|s| !s.control && s.active) {
                continue;
            }
            let Some(s) = slot.take() else { continue };
            let none = wire::Request { ordinal: 0, id: 0, deadline: 0 };
            let (kind, r, after, until) = match s.pending {
                Some(Pending::Call(r)) => (1, r, 0, 0),
                Some(Pending::Watch(w)) => (2, w.request, w.after_revision, w.wait_until),
                _ => (0, none, 0, 0),
            };
            words[n * 6..n * 6 + 6].copy_from_slice(&[kind, r.ordinal as u64, r.id, r.deadline, after, until]);
            handles[n] = s.endpoint.into_raw();
            n += 1;
        }
        n
    }
    /// The newest event revision, for the handoff.
    pub fn revision(&self) -> u64 {
        self.cache.revision()
    }
    /// Continues a previous run's event numbering, before its connections are resumed.
    pub fn resume_revision(&mut self, revision: u64) {
        self.cache.resume_from(revision);
    }
    /// The connections a previous run handed over (`handoff`), served from now on. How many were taken, and why
    /// the first that couldn't be wasn't.
    pub fn resume(&mut self, words: &[u64], handles: &[Handle]) -> (usize, Option<Error>) {
        let (mut taken, mut refused) = (0, None);
        for (w, &handle) in words.chunks_exact(6).zip(handles) {
            // SAFETY: the handoff moved this channel end to this process; nothing else owns its slot.
            let id = match self.add(unsafe { OwnedHandle::from_raw(handle) }, false, true) {
                Ok(id) => id,
                Err(error) => {
                    refused.get_or_insert(error);
                    continue;
                }
            };
            let request = wire::Request { ordinal: w[1] as u32, id: w[2], deadline: w[3] };
            let pending = match w[0] {
                1 => Some(Pending::Call(request)),
                2 => Some(Pending::Watch(wire::WatchRequest { request, after_revision: w[4], wait_until: w[5] })),
                _ => None,
            };
            if let Some(s) = self.sessions.iter_mut().flatten().find(|s| s.id == id) {
                s.pending = pending;
            }
            taken += 1;
        }
        (taken, refused)
    }
    /// Connections added from now on signal `wake` bit 1 when readable.
    pub fn set_wake(&mut self, wake: Handle) {
        self.wake = Some(wake);
    }
    /// Nothing waits on a deadline: no reply, watch or lid query is outstanding.
    pub fn idle(&self) -> bool {
        self.lid_inflight.is_none() && self.sessions.iter().flatten().all(|s| s.pending.is_none())
    }
    /// When only watches are outstanding, each waiting for a new observation until its own time: the earliest of
    /// those times, by which the loop must take a turn even if nothing wakes it. A new observation comes from the
    /// loop's own source turn, so a loop that waits for its wake notification until then misses nothing. None when
    /// anything else is outstanding (a call or rejection whose reply didn't fit, a lid query, a watch's reply that
    /// didn't fit), which the next turn must try again soon; and when nothing is.
    pub fn watches_due(&self) -> Option<u64> {
        if self.lid_inflight.is_some() {
            return None;
        }
        let mut due = None::<u64>;
        for session in self.sessions.iter().flatten() {
            match &session.pending {
                None => {}
                Some(Pending::Watch(watch)) if !session.blocked => {
                    let at = watch.wait_until.min(watch.request.deadline);
                    due = Some(due.map_or(at, |due| due.min(at)));
                }
                Some(_) => return None,
            }
        }
        due
    }
    pub fn count(&self) -> usize {
        self.sessions.iter().flatten().count()
    }
    pub fn step(&mut self, snapshot: Option<Snapshot>) {
        self.step_source(snapshot.map_or(Input::Pending, Input::Snapshot));
    }
    pub fn source_failed(&self) -> bool {
        self.cache.invalid_source() || self.cache.failed()
    }
    pub fn step_source(&mut self, input: Input) {
        if self.cache.update(input, sys::clock()).is_err() {
            self.sessions.fill_with(|| None);
            return;
        }
        for slot in &mut self.sessions {
            let now = sys::clock();
            let Ok(event) = self.cache.update(Input::Pending, now) else {
                self.sessions.fill_with(|| None);
                return;
            };
            if slot
                .as_mut()
                .is_some_and(|s| !s.step(now, event, self.lid.is_some()))
            {
                *slot = None;
            }
        }
        self.step_lid(sys::clock());
    }
    fn deliver_lid(&mut self, token: (Id, u64), value: Result<crate::lid::State, i32>) {
        for session in self.sessions.iter_mut().flatten() {
            if session.id != token.0 {
                continue;
            }
            if let Some(Pending::Lid { request, reply }) = &mut session.pending {
                if request.id == token.1 && reply.is_none() {
                    *reply = Some(match value {
                        Ok(state) => wire::lid_state(*request, state),
                        Err(status) => wire::Reply::status(request.ordinal, request.id, status),
                    });
                }
            }
        }
    }
    fn step_lid(&mut self, now: u64) {
        use crate::lid::SourceError;
        use dross_rt::protocol::schema::{STATUS_TIMED_OUT, STATUS_UNAVAILABLE};
        let Some(source) = self.lid.as_mut() else {
            return;
        };
        let completion = if self.lid_inflight.is_some() {
            match source.poll(now) {
                Ok(Some(state)) => Some(Ok(state)),
                Ok(None) => None,
                Err(SourceError::Status(crate::lid::Status::TimedOut)) => {
                    Some(Err(STATUS_TIMED_OUT))
                }
                Err(_) => Some(Err(STATUS_UNAVAILABLE)),
            }
        } else {
            None
        };
        if let Some(value) = completion {
            if let Some(token) = self.lid_inflight.take() {
                self.deliver_lid(token, value);
            }
        }
        let lost = self.lid.as_ref().unwrap().lost();
        if self.lid_inflight.is_some() {
            return;
        }
        // poll() observes the clock again after receiving. A subsequent caller
        // must begin from a fresh observation, never the older pre-poll time.
        let now = sys::clock();
        // Round robin selects at most one queued caller per turn. There is no
        // unbounded queue and no cached lid sample shared with a later call.
        for offset in 0..MAX_SESSIONS {
            let index = (self.lid_cursor + offset) % MAX_SESSIONS;
            let Some(session) = &self.sessions[index] else {
                continue;
            };
            let Some(Pending::Lid {
                request,
                reply: None,
            }) = session.pending.as_ref()
            else {
                continue;
            };
            let request = *request;
            let token = (session.id, request.id);
            self.lid_cursor = (index + 1) % MAX_SESSIONS;
            // A tiny public wait is answered before publication. Once sent,
            // the private operation runs to its own fixed intrinsic deadline;
            // a public timeout/disconnect cannot cancel or shorten raw I/O.
            if request.deadline.saturating_sub(now) < 250_000_000 {
                self.deliver_lid(token, Err(STATUS_TIMED_OUT));
                return;
            }
            if lost {
                self.deliver_lid(token, Err(STATUS_UNAVAILABLE));
                return;
            }
            let deadline = now.saturating_add(1_000_000_000);
            match self.lid.as_mut().unwrap().begin(now, deadline) {
                Ok(()) => self.lid_inflight = Some(token),
                Err(SourceError::Transport(Error::ShouldWait)) => (),
                Err(_) => self.deliver_lid(token, Err(STATUS_UNAVAILABLE)),
            }
            return;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_labels_and_transport_write_rights_do_not_prove_type_or_policy() {
        let all = rights::ALL as u64;
        assert!(valid_channel(2, all));
        for kind in [0, 1, 3, 4, 9] {
            assert!(!valid_channel(kind, all));
        }
        for missing in [rights::READ, rights::WRITE, rights::WAIT] {
            assert!(!valid_channel(2, all & !(missing as u64)));
        }
    }
}
