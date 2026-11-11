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
    Rejection { reply: wire::Reply, deadline: u64 },
}
impl Pending {
    fn deadline(&self) -> u64 {
        match self {
            Self::Call(r) => r.deadline,
            Self::Watch(r) => r.request.deadline,
            Self::Rejection { deadline, .. } => *deadline,
        }
    }
    fn reply(&self, now: u64, event: Event, control: bool) -> Option<wire::Reply> {
        match self {
            Self::Call(r) => Some(wire::respond(*r, event.snapshot, now, control)),
            Self::Watch(r) => wire::collect(*r, event, now),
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
}
impl Session {
    /// One pending send and at most one receive per turn. A stalled reader does
    /// not hold a mutex or delay another connection/source/provider turn.
    fn flush(&mut self, now: u64, event: Event) -> bool {
        let Some(pending) = &self.pending else {
            return true;
        };
        if now >= pending.deadline() {
            return false;
        }
        let Some(reply) = pending.reply(now, event, self.control) else {
            return true;
        };
        match sys::channel_write(self.endpoint.as_handle().as_raw(), reply.bytes(), &[]) {
            Ok(()) => self.pending = None,
            Err(Error::ShouldWait) => (),
            Err(_) => return false,
        }
        true
    }
    fn step(&mut self, now: u64, event: Event) -> bool {
        if !self.active {
            return true;
        }
        if !self.flush(now, event) {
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
        self.flush(now, event)
    }
}

pub struct Service {
    sessions: [Option<Session>; MAX_SESSIONS],
    next: u64,
    cache: Cache,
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
        }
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
        let id = Id(self.next);
        self.next = next;
        *slot = Some(Session {
            id,
            endpoint,
            control,
            active,
            pending: None,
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
            if slot.as_mut().is_some_and(|s| !s.step(now, event)) {
                *slot = None;
            }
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
