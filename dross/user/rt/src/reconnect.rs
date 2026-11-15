//! Connecting again to a provider that restarted (DRIVER-RESTART.md, "Clients reconnect").
//!
//! A channel a client got from the broker dies with the provider's run: the client sees `PeerClosed`. The provider's
//! next run registers its name again, and until it has, the broker answers UNAVAILABLE. `Provider` keeps the view the
//! client connected through and connects again within a bound, retrying only those answers. Each connection carries
//! the broker's `instance` for the registration it reached, which changes with every run: a client that sees a new
//! one redoes its session setup (its handshake, the windows it maps) and drops what it held from the old run, and
//! never resends a request whose outcome it didn't learn.
//!
//! Channels init wired (`@x=channel`) don't die with a provider and need none of this: there the provider's first
//! message on each run (a fresh Info, a new generation) is the client's sign of a new run.
use crate::deadline::{Deadline, Duration};
use crate::owned::OwnedHandle;
use crate::protocol::directory::{Client, ClientError, Connection};
use crate::protocol::schema::STATUS_UNAVAILABLE;
use alloc::string::String;
use dross_abi::Error;

/// How long a client keeps trying. The defaults cover a provider's restart (init allows a run 5 s to stop) with room
/// for its start: 15 s in all, a try every 200 ms, each call bounded at 3 s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub total: Duration,
    pub pause: Duration,
    pub per_call: Duration,
}
impl Default for Policy {
    fn default() -> Self {
        Self { total: Duration::from_secs(15), pause: Duration::from_millis(200), per_call: Duration::from_secs(3) }
    }
}

/// Whether an error on a provider's channel means its run has gone, so the client should connect again.
pub fn lost(error: Error) -> bool {
    matches!(error, Error::PeerClosed | Error::BadHandle)
}

/// Whether an answer from the broker may change by trying again: the provider hasn't registered (yet, or again), or
/// the view's queue was full.
pub fn retryable(error: &ClientError) -> bool {
    matches!(error, ClientError::Status(STATUS_UNAVAILABLE) | ClientError::NotSent(Error::ShouldWait))
}

/// Calls `attempt` until it succeeds, fails with an answer `retryable` says won't change, or `policy.total` has
/// passed, pausing `policy.pause` between tries. `clock` and `sleep` are the system's outside tests.
pub fn retrying<T>(
    policy: Policy,
    clock: &dyn Fn() -> u64,
    sleep: &mut dyn FnMut(Duration),
    attempt: &mut dyn FnMut(Deadline) -> Result<T, ClientError>,
) -> Result<T, ClientError> {
    let start = clock();
    let end = start.saturating_add(policy.total.as_nanos());
    loop {
        let now = clock();
        let call = Deadline::at_monotonic_ns(now.saturating_add(policy.per_call.as_nanos()).min(end.max(now)));
        match attempt(call) {
            Ok(value) => return Ok(value),
            Err(error) if retryable(&error) && clock().saturating_add(policy.pause.as_nanos()) < end => sleep(policy.pause),
            Err(error) => return Err(error),
        }
    }
}

/// A provider a client reaches through the broker, by name, which it can reach again after the provider restarts.
pub struct Provider {
    view: Client,
    name: String,
    protocol: u32,
    rights: u32,
    policy: Policy,
    instance: Option<u64>,
}

/// A connection, and whether it reached a different run of the provider than the last one did.
pub struct Reached {
    pub endpoint: OwnedHandle,
    pub instance: u64,
    /// True when an earlier connection reached another run: what the client set up with that one is gone.
    pub new_run: bool,
}

impl Provider {
    /// `view` should be made with `Client::resumed` when an earlier run of this client may have used it.
    pub fn new(view: Client, name: &str, protocol: u32, rights: u32, policy: Policy) -> Self {
        Self { view, name: String::from(name), protocol, rights, policy, instance: None }
    }
    /// Connects, retrying while the provider is between runs, within the policy. A view the broker has retired (a
    /// reply that never came, or a malformed one) can't be used again: that is `Retired`, and final.
    pub fn connect(&mut self) -> Result<Reached, ClientError> {
        let (view, name, protocol, rights) = (&mut self.view, self.name.as_str(), self.protocol, self.rights);
        let connection: Connection = retrying(
            self.policy,
            &crate::sys::clock,
            &mut |pause| crate::thread::sleep(pause),
            &mut |deadline| view.connect(name, protocol, rights, deadline),
        )?;
        let new_run = self.instance.is_some_and(|last| last != connection.instance);
        self.instance = Some(connection.instance);
        Ok(Reached { endpoint: connection.endpoint, instance: connection.instance, new_run })
    }
    /// The registration the last connection reached, if any.
    pub fn instance(&self) -> Option<u64> {
        self.instance
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    fn run(policy: Policy, answers: &[Result<u32, ClientError>]) -> (Result<u32, ClientError>, usize, u64) {
        let now = Cell::new(0u64);
        let mut tries = 0;
        let result = retrying(
            policy,
            &|| now.get(),
            &mut |pause| now.set(now.get() + pause.as_nanos()),
            &mut |_| {
                tries += 1;
                match &answers[(tries - 1).min(answers.len() - 1)] {
                    Ok(v) => Ok(*v),
                    Err(ClientError::Status(s)) => Err(ClientError::Status(*s)),
                    Err(ClientError::NotSent(e)) => Err(ClientError::NotSent(*e)),
                    Err(_) => Err(ClientError::Retired),
                }
            },
        );
        (result, tries, now.get())
    }

    #[test]
    fn retries_while_the_provider_is_between_runs() {
        let unavailable = || Err(ClientError::Status(STATUS_UNAVAILABLE));
        let (result, tries, _) = run(Policy::default(), &[unavailable(), Err(ClientError::NotSent(Error::ShouldWait)), unavailable(), Ok(7)]);
        assert!(matches!(result, Ok(7)));
        assert_eq!(tries, 4);
    }

    #[test]
    fn gives_up_at_once_on_an_answer_that_will_not_change() {
        let (result, tries, _) = run(Policy::default(), &[Err(ClientError::Status(-2)), Ok(1)]);
        assert!(matches!(result, Err(ClientError::Status(-2))));
        assert_eq!(tries, 1);
        let (result, tries, _) = run(Policy::default(), &[Err(ClientError::Retired), Ok(1)]);
        assert!(matches!(result, Err(ClientError::Retired)));
        assert_eq!(tries, 1);
    }

    #[test]
    fn stops_within_the_bound() {
        let policy = Policy::default();
        let (result, tries, elapsed) = run(policy, &[Err(ClientError::Status(STATUS_UNAVAILABLE))]);
        assert!(matches!(result, Err(ClientError::Status(STATUS_UNAVAILABLE))));
        assert!(elapsed < policy.total.as_nanos(), "{elapsed}");
        assert_eq!(tries as u64, policy.total.as_nanos() / policy.pause.as_nanos());
    }

    #[test]
    fn a_dead_channel_is_a_lost_provider() {
        assert!(lost(Error::PeerClosed));
        assert!(!lost(Error::TimedOut));
        assert!(!lost(Error::ShouldWait));
    }
}
