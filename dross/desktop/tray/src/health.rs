//! How a service connection is doing, from the answers it gives: what to show while it fails, and when to give it
//! up for a new one. A service that restarts can leave a connection that's open but answers only errors, so the tray
//! can't wait for it to close before it reconnects.

/// How long the last good answer stays shown while a connection fails, and how long the connection is kept failing
/// before a new one is made through the broker.
pub const HOLD_NS: u64 = 30_000_000_000;

#[derive(Clone, Copy, Debug)]
pub struct Health<T> {
    last: Option<(T, u64)>,
    failing_since: Option<u64>,
}
impl<T> Default for Health<T> {
    fn default() -> Self {
        Self { last: None, failing_since: None }
    }
}
impl<T: Copy> Health<T> {
    /// A good answer.
    pub fn good(&mut self, value: T, now: u64) -> Option<T> {
        self.last = Some((value, now));
        self.failing_since = None;
        Some(value)
    }
    /// A failed request. The last good answer is what to show, until it's too old. True in `.1` the first time.
    pub fn failed(&mut self, now: u64) -> (Option<T>, bool) {
        let first = self.failing_since.is_none();
        self.failing_since.get_or_insert(now);
        (self.last.filter(|(_, at)| now.saturating_sub(*at) < HOLD_NS).map(|(value, _)| value), first)
    }
    /// The connection has failed for long enough to be replaced.
    pub fn give_up(&self, now: u64) -> bool {
        self.failing_since.is_some_and(|since| now.saturating_sub(since) >= HOLD_NS)
    }
    /// The connection is gone: keep the last answer for a while, as a new one is looked for.
    pub fn lost(&mut self, now: u64) -> Option<T> {
        self.failing_since.get_or_insert(now);
        self.last.filter(|(_, at)| now.saturating_sub(*at) < HOLD_NS).map(|(value, _)| value)
    }
    /// Starts again for a new connection, keeping the last answer to show meanwhile.
    pub fn reconnected(&mut self) {
        self.failing_since = None;
    }
}
