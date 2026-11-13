//! Whether a microphone is in use, asked of the capture service's monitor endpoint (`audiod::capture`: CAPTURE_STATE
//! and CAPTURE_WATCH). It says how many programs are capturing and never carries audio. Nothing here waits: the first
//! request asks for the count, and each one after asks to be told when it changes, which the service answers at once
//! on a change and otherwise when the request's time is up.
use audiod::capture::{CAPTURE_STATE, CAPTURE_WATCH, MESSAGE_BYTES, Reply, Request};

/// How long the service may hold a watch: its limit is two seconds.
const WATCH_NS: u64 = 1_900_000_000;
/// And how much longer an answer is waited for before asking again.
const GRACE_NS: u64 = 1_000_000_000;

#[derive(Default)]
pub struct Monitor {
    next: u64,
    pending: Option<(u64, u64)>,
    capturing: Option<u16>,
}
impl Monitor {
    /// How many programs are capturing, as the service last said. None until it has, and after a request it refused.
    pub fn capturing(&self) -> Option<u16> {
        self.capturing
    }
    /// Whether the indicator shows.
    pub fn in_use(&self) -> bool {
        self.capturing.is_some_and(|count| count > 0)
    }
    /// Whether to ask now: nothing is awaiting an answer that could still come.
    pub fn idle(&self, now: u64) -> bool {
        self.pending.is_none_or(|(_, deadline)| now >= deadline + GRACE_NS)
    }
    pub fn request(&mut self, now: u64) -> [u8; MESSAGE_BYTES] {
        self.next += 1;
        let deadline = now + WATCH_NS;
        self.pending = Some((self.next, deadline));
        match self.capturing {
            Some(seen) => Request { op: CAPTURE_WATCH, id: self.next, deadline, value: seen as u32 },
            None => Request { op: CAPTURE_STATE, id: self.next, deadline, value: 0 },
        }
        .encode()
    }
    /// Takes a message from the service. True if it was the awaited answer.
    pub fn answer(&mut self, bytes: &[u8]) -> bool {
        let Some((reply, [])) = Reply::decode(bytes) else { return false };
        if self.pending.map(|(id, _)| id) != Some(reply.id) {
            return false;
        }
        self.pending = None;
        self.capturing = (reply.status == 0).then_some(reply.capturing);
        true
    }
}
