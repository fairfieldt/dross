//! Launcher startup handshake and the queue of app activations.
//!
//! The launcher and window server share one FIFO channel. The launcher sends `LAUNCHER_ACTIVATE`
//! (`ACTV` + program), answered by `ACTV` + found, and `LAUNCHER_CLOSE_APP` (`CLOS` + program),
//! answered by `CLOS` + found. Those replies name no request, so at most one activation is in
//! flight at a time.
//!
//! On startup this launcher sends a sync request: `CLOS` with the invalid-UTF-8 marker and a
//! nonce unique to this launcher run (`SYNC_TAG` + `Nonce`). A window server from this build
//! answers it with its capability messages (including [`LAUNCHER_SYNC_CAP`], the explicit
//! SYNC-capability marker) and then `SYNC` + the echoed marker and nonce. Its first capability
//! set is sent only after its first successful present, so the matching `SYNC` reply is both a
//! readiness signal and a unique FIFO barrier: every reply to an earlier launcher run precedes
//! it and is discarded, and an older run's `SYNC` reply cannot match this run's nonce. The
//! capability resend answers a launcher that restarted against an already running server and
//! missed the first set.
//!
//! An older window server decodes the sync body to the empty app name, closes nothing, and replies
//! `CLOS`; the launcher recognizes it only by the absence of the sync-capability marker in its
//! complete capability block, and takes that `CLOS` as the fallback barrier. A `CLOS` arriving
//! before a capability block is never inferred to be from an older server: it may be a stale
//! reply from an earlier launcher run. The legacy fallback is accepted only on a launcher's first
//! service run (a fresh channel); a restarted launcher facing a server without sync capability
//! fails closed rather than open the gate on ambiguous legacy replies. `Server::name_app` refuses
//! the empty name so it can never match an app.
//!
//! Physical VAIO trials (`results/q800-storage-audio-vaio-20261227/launcher-pc-0e45/`) recorded
//! `launcher: notepad didn't start` with the error text clipped by the camera; source analysis
//! points to the old 2 s ACTIVATE read expiring before windowd's first frame (a later capture
//! change started it). The timeout is removed regardless of the exact error string.

use alloc::{collections::VecDeque, vec::Vec};

/// Window server reply to `LAUNCHER_ACTIVATE`: `ACTV` and one boolean byte.
pub const ACTIVATION_REPLY: &[u8; 4] = b"ACTV";
/// Window server reply to `LAUNCHER_CLOSE_APP`: `CLOS` and one boolean byte.
pub const CLOSE_REPLY: &[u8; 4] = b"CLOS";
/// Window server reply to the launcher's sync request: `SYNC` and the echoed request body.
pub const SYNC_REPLY: &[u8; 4] = b"SYNC";
/// A leading invalid-UTF-8 tag identifying a sync request body. An older server decodes the whole
/// body to the empty app name; a current one echoes it.
pub const SYNC_TAG: &[u8] = &[0xff, 0xfe, b's', b'y', b'n', b'c'];
/// Per-launcher-run nonce: the monotonic clock at startup and the service start count.
pub type Nonce = [u8; 16];

/// The explicit capability marker sent by a window server that answers the sync request. It is
/// an `OPEN` message with an impossible command: an older launcher's `heard` accepts it as an
/// `OPEN` and queues it, and its dispatch finds no such program and does nothing. An unknown
/// message type would instead make an older launcher's start-reply read return `InvalidArgs`.
pub const LAUNCHER_SYNC_CAP: &[u8] = b"OPEN\0dross-sync-capability";

/// The sync request: a `CLOS` prefix (which an older server answers harmlessly) with `SYNC_TAG`
/// and `nonce`.
pub fn sync_request(nonce: &Nonce) -> Vec<u8> {
    let mut request = Vec::from(*CLOSE_REPLY);
    request.extend_from_slice(SYNC_TAG);
    request.extend_from_slice(nonce);
    request
}

/// The reply to `sync_request(nonce)`.
pub fn sync_ack(nonce: &Nonce) -> Vec<u8> {
    let mut reply = Vec::from(*SYNC_REPLY);
    reply.extend_from_slice(SYNC_TAG);
    reply.extend_from_slice(nonce);
    reply
}

/// Whether `message` is the reply to `sync_request(nonce)`.
pub fn sync_reply(message: &[u8], nonce: &Nonce) -> bool {
    message.len() == SYNC_REPLY.len() + SYNC_TAG.len() + nonce.len()
        && &message[..4] == &SYNC_REPLY[..]
        && &message[4..4 + SYNC_TAG.len()] == SYNC_TAG
        && &message[4 + SYNC_TAG.len()..] == nonce
}

/// The found flag of an `ACTV` reply, or None for any other message.
pub fn activation_reply(message: &[u8]) -> Option<bool> {
    if message.len() == 5 && &message[..4] == &ACTIVATION_REPLY[..] { Some(message[4] != 0) } else { None }
}

/// The found flag of a `CLOS` reply, or None for any other message.
pub fn close_reply(message: &[u8]) -> Option<bool> {
    if message.len() == 5 && &message[..4] == &CLOSE_REPLY[..] { Some(message[4] != 0) } else { None }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    SendSync,
    WaitSync,
    WaitFence,
    Ready,
}

/// One-outstanding-ACTIVATE queue, gated by the startup sync barrier.
pub struct Activations<T> {
    waiting: VecDeque<T>,
    active: Option<T>,
    phase: Phase,
    older: bool,
    nonce: Nonce,
}

impl<T> Activations<T> {
    pub fn new(nonce: Nonce) -> Self {
        Self { waiting: VecDeque::new(), active: None, phase: Phase::SendSync, older: false, nonce }
    }

    /// The sync request still has to be written to the channel.
    pub fn barrier_needed(&self) -> bool {
        self.phase == Phase::SendSync
    }

    /// The sync request for this run, carrying its unique nonce.
    pub fn barrier_request(&self) -> Vec<u8> {
        sync_request(&self.nonce)
    }

    /// The barrier request is now on the channel.
    pub fn barrier_sent(&mut self) {
        if self.phase == Phase::SendSync {
            self.phase = if self.older { Phase::WaitFence } else { Phase::WaitSync };
        }
    }

    /// The capability block showed an older server (no `LAUNCHER_SYNC_CAP`): its reply to the sync
    /// request is the `CLOS` fallback barrier instead of `SYNC`.
    pub fn older_server(&mut self) {
        self.older = true;
        if self.phase == Phase::WaitSync {
            self.phase = Phase::WaitFence;
        }
    }

    pub fn sync_waiting(&self) -> bool {
        self.phase == Phase::WaitSync
    }

    /// A message from the window server; `true` only for the `SYNC` reply matching this run's
    /// nonce. A `SYNC` echoed for an earlier run's nonce is ignored.
    pub fn sync_reply(&mut self, message: &[u8]) -> bool {
        if self.phase == Phase::WaitSync && sync_reply(message, &self.nonce) {
            self.phase = Phase::Ready;
            true
        } else {
            false
        }
    }

    /// The older server's `CLOS` fallback reply arrived, after its capability block showed no
    /// sync marker. Returns false (no gate opened) for a stale `CLOS` before that capability block.
    pub fn fence_reply(&mut self) -> bool {
        if self.phase == Phase::WaitFence {
            self.phase = Phase::Ready;
            true
        } else {
            false
        }
    }

    pub fn awaiting_fence(&self) -> bool {
        self.phase == Phase::WaitFence
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    pub fn push(&mut self, item: T) {
        self.waiting.push_back(item);
    }

    /// The active or queued request matching `same`, to merge a duplicate into it.
    pub fn find_mut(&mut self, mut same: impl FnMut(&T) -> bool) -> Option<&mut T> {
        if self.active.as_ref().is_some_and(|item| same(item)) {
            return self.active.as_mut();
        }
        for item in self.waiting.iter_mut() {
            if same(item) {
                return Some(item);
            }
        }
        None
    }

    pub fn pop_waiting(&mut self) -> Option<T> {
        self.waiting.pop_front()
    }

    pub fn restore_front(&mut self, item: T) {
        self.waiting.push_front(item);
    }

    pub fn active(&self) -> Option<&T> {
        self.active.as_ref()
    }

    pub fn set_active(&mut self, item: T) {
        debug_assert!(self.active.is_none());
        self.active = Some(item);
    }

    /// Resolve the ACTIVATE in flight. None when no activation is outstanding (a stale reply,
    /// ignored).
    pub fn reply(&mut self, found: bool) -> Option<(T, bool)> {
        self.active.take().map(|item| (item, found))
    }

    /// Drop every queued and in-flight activation, handing each to `f`.
    pub fn cancel(&mut self, mut f: impl FnMut(T)) {
        if let Some(item) = self.active.take() {
            f(item);
        }
        for item in self.waiting.drain(..) {
            f(item);
        }
    }
}

impl<T> Default for Activations<T> {
    fn default() -> Self {
        Self::new([0; 16])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn nonce(seed: u8) -> Nonce {
        [seed; 16]
    }

    #[test]
    fn sync_messages_are_distinct_and_an_invalid_name_decodes_to_empty() {
        let tag = core::hint::black_box(SYNC_TAG);
        assert!(core::str::from_utf8(tag).is_err());
        let request = sync_request(&nonce(1));
        assert_eq!(&request[..4], &CLOSE_REPLY[..]);
        assert_eq!(&request[4..], [SYNC_TAG, &nonce(1)].concat());
        let mut ack = Vec::from(*SYNC_REPLY);
        ack.extend_from_slice(&request[4..]);
        assert!(sync_reply(&ack, &nonce(1)));
        assert!(!sync_reply(&ack, &nonce(2)));
        assert!(!sync_reply(&[b'C', b'L', b'O', b'S', 0], &nonce(1)));
        // Short messages (the capability markers are four bytes) must not be indexed past their end.
        assert!(!sync_reply(b"SURF", &nonce(1)));
        assert_eq!(close_reply(b"SURF"), None);
        assert_eq!(activation_reply(b"SURF"), None);
        assert_eq!(close_reply(&[b'C', b'L', b'O', b'S', 0]), Some(false));
        assert_eq!(activation_reply(&[b'A', b'C', b'T', b'V', 1]), Some(true));
        assert_eq!(activation_reply(&[b'C', b'L', b'O', b'S', 0]), None);
        assert!(LAUNCHER_SYNC_CAP.starts_with(b"OPEN"));
        let command = core::str::from_utf8(&LAUNCHER_SYNC_CAP[4..]).expect("older heard parses OPEN command");
        assert!(command.starts_with('\0'));
    }

    #[test]
    fn a_stale_sync_reply_from_an_earlier_run_is_ignored() {
        let mut q: Activations<&str> = Activations::new(nonce(1));
        q.barrier_sent();
        assert!(!q.sync_reply(&sync_ack(&nonce(2))));
        assert!(q.sync_waiting());
        assert!(!q.ready());
        assert!(q.sync_reply(&sync_ack(&nonce(1))));
        assert!(q.ready());
        assert!(!q.sync_reply(&sync_ack(&nonce(1))));
    }

    #[test]
    fn starts_send_the_sync_barrier_and_keep_one_activation_in_flight() {
        let mut q = Activations::new(nonce(1));
        q.push("a");
        q.push("b");
        assert!(q.barrier_needed());
        assert_eq!(q.barrier_request(), sync_request(&nonce(1)));
        q.barrier_sent();
        assert!(!q.ready());
        assert!(q.sync_reply(&sync_ack(&nonce(1))));
        assert!(q.ready());
        assert!(!q.sync_reply(&sync_ack(&nonce(1)))); // an extra sync reply is ignored
        let first = q.pop_waiting().unwrap();
        q.set_active(first);
        // Second request is not sent until the first is resolved.
        assert_eq!(q.reply(false), Some(("a", false)));
        let second = q.pop_waiting().unwrap();
        q.set_active(second);
        assert_eq!(q.reply(true), Some(("b", true)));
        assert_eq!(q.reply(false), None);
    }

    #[test]
    fn an_older_server_takes_the_clos_barrier() {
        let mut q: Activations<&str> = Activations::new(nonce(1));
        q.barrier_sent();
        // A `CLOS` before the old capability block is not accepted as its fence.
        assert!(!q.fence_reply());
        assert!(q.sync_waiting());
        q.older_server(); // the complete capability block had no sync marker
        // The sync request already sent is the older server's `CLOS` fence, so nothing more is written.
        assert!(!q.barrier_needed());
        assert!(q.awaiting_fence());
        assert!(!q.sync_reply(&sync_ack(&nonce(1))));
        assert!(q.fence_reply());
        assert!(q.ready());
    }

    #[test]
    fn mixed_stale_replies_before_capabilities_never_open_the_gate() {
        let mut q: Activations<&str> = Activations::new(nonce(1));
        q.push("notepad");
        q.barrier_sent();
        // A previous run's queued replies arrive before the capability block: CLOS, ACTV, old SYNC.
        assert!(!q.fence_reply());
        assert_eq!(q.reply(false), None);
        assert!(!q.sync_reply(&sync_ack(&nonce(2))));
        assert!(q.sync_waiting());
        assert!(!q.ready());
        assert_eq!(q.pop_waiting(), Some("notepad"));
        q.restore_front("notepad");
        // The new server's capability block has the marker (so older_server is not called), then
        // its SYNC echoes this run's nonce.
        assert!(q.sync_reply(&sync_ack(&nonce(1))));
        assert!(q.ready());
        let pending = q.pop_waiting().unwrap();
        q.set_active(pending);
        // The stale ACTV was already discarded and cannot resolve this new activation.
        assert_eq!(q.active(), Some(&"notepad"));
    }

    #[test]
    fn duplicate_requests_merge_into_the_active_or_queued_one() {
        struct Request {
            program: &'static str,
            argument: Option<&'static str>,
            replies: Vec<&'static str>,
        }
        let same = |request: &Request, program, argument| {
            request.program == program && request.argument == argument
        };
        let mut q = Activations::new(nonce(1));
        q.push(Request { program: "notepad", argument: None, replies: vec!["start"] });
        q.push(Request { program: "browser", argument: Some("a"), replies: vec!["open a"] });
        assert!(q.find_mut(|r| same(r, "notepad", None)).map(|r| { r.replies.push("tap"); true }).unwrap_or(false));
        assert!(q.find_mut(|r| same(r, "browser", Some("a"))).map(|r| { r.replies.push("open a again"); true }).unwrap_or(false));
        assert!(q.find_mut(|r| same(r, "browser", Some("b"))).is_none());
        q.barrier_sent();
        q.sync_reply(&sync_ack(&nonce(1)));
        let first = q.pop_waiting().unwrap();
        assert_eq!(first.replies, ["start", "tap"]);
        q.set_active(first);
        assert_eq!(q.find_mut(|r| same(r, "notepad", None)).unwrap().replies, ["start", "tap"]);
        let second = q.pop_waiting().unwrap();
        assert_eq!(second.replies, ["open a", "open a again"]);
    }

    #[test]
    fn stale_activation_replies_are_ignored_and_cancel_drains_everything() {
        let mut q = Activations::new(nonce(1));
        q.barrier_sent();
        assert_eq!(q.reply(false), None); // a stale ACTV before the sync barrier reply
        q.sync_reply(&sync_ack(&nonce(1)));
        q.push("a");
        q.push("b");
        let active = q.pop_waiting().unwrap();
        q.set_active(active);
        let mut canceled = Vec::new();
        q.cancel(|item| canceled.push(item));
        assert_eq!(canceled, ["a", "b"]);
        assert!(q.pop_waiting().is_none());
        assert!(q.active().is_none());
    }
}
