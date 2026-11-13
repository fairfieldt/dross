//! The system volume, asked of the audio service's control endpoint (`audiod::stream`: VOLUME_GET and VOLUME_SET).
//! Nothing here waits: a request goes out, and its answer is taken when it comes, since the service answers only
//! once its speakers are safely up, which can be a while after the desktop.
pub use audiod::stream::Volume;
use audiod::stream::{MESSAGE_BYTES, Request, VERSION, VOLUME_GET, VOLUME_SET};

/// How long the service has for each request: its limit is two seconds.
const DEADLINE_NS: u64 = 1_500_000_000;

#[derive(Default)]
pub struct Client {
    next: u64,
    /// The request awaiting its answer, and when it stops being worth one.
    pending: Option<(u64, u64)>,
    known: Option<Volume>,
}
impl Client {
    /// The volume as the service last said. None until it has, and after a request it refused.
    pub fn volume(&self) -> Option<Volume> {
        self.known
    }
    /// Whether to ask now: nothing is awaiting an answer that could still come.
    pub fn idle(&self, now: u64) -> bool {
        self.pending.is_none_or(|(_, deadline)| now >= deadline)
    }
    /// The bytes of a request for the volume, or to set it. An answer to any earlier request is no longer wanted.
    pub fn request(&mut self, set: Option<Volume>, now: u64) -> [u8; MESSAGE_BYTES] {
        // Numbers that only go up, across a tray that was replaced too: the endpoint outlives each tray.
        self.next = (self.next + 1).max(now);
        let deadline = now + DEADLINE_NS;
        self.pending = Some((self.next, deadline));
        let request = match set {
            Some(volume) => {
                // Shown at once, as the slider is; the answer says what the service made of it.
                self.known = Some(volume);
                Request { op: VOLUME_SET, id: self.next, deadline, value: volume.level.min(100) as u32, flag: volume.muted as u32 }
            }
            None => Request { op: VOLUME_GET, id: self.next, deadline, value: 0, flag: 0 },
        };
        request.encode()
    }
    /// Takes a message from the service. True if it was the awaited answer.
    pub fn answer(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() != MESSAGE_BYTES {
            return false;
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let id = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        if word(0) != VERSION || self.pending.map(|(id, _)| id) != Some(id) {
            return false;
        }
        self.pending = None;
        self.known = (word(4) == 0 && word(20) <= 100 && word(24) <= 1).then(|| Volume { level: word(20) as u8, muted: word(24) == 1 });
        true
    }
}
