//! Bounded observer of two independent read-only OPWR sessions. No raw source,
//! control, device, policy or suspend authority is accepted or requested.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_rt::{
    Error, Handle, Lock,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
    println,
    protocol::{directory, schema::STATUS_TIMED_OUT},
    sys, thread,
};
use powerd::{
    battery::Snapshot,
    client::{Client, ClientError},
    events::{Availability, Event},
    service, wire,
};
dross_rt::main!(main);

const OBSERVATION_NS: u64 = 30_000_000_000;
const CALL_NS: u64 = 1_900_000_000;
const WAIT_NS: u64 = 1_400_000_000;
#[derive(Debug)]
enum Failure {
    Native(Error),
    Client(ClientError),
    Contract(&'static str),
    Unavailable,
}
impl core::fmt::Display for Failure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Native(error) => write!(f, "native {error:?}"),
            Self::Client(error) => write!(f, "client {error:?}"),
            Self::Contract(reason) => write!(f, "{reason}"),
            Self::Unavailable => write!(f, "bounded telemetry unavailable"),
        }
    }
}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Native(error)
    }
}
impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        Self::Client(error)
    }
}
type Result<T> = core::result::Result<T, Failure>;
struct Bound {
    last: u64,
    limit: u64,
}
impl Bound {
    fn new() -> Result<Self> {
        let now = sys::clock();
        Ok(Self {
            last: now,
            limit: now
                .checked_add(OBSERVATION_NS)
                .ok_or(Failure::Unavailable)?,
        })
    }
    fn now(&mut self) -> Result<u64> {
        let now = sys::clock();
        if now < self.last {
            return Err(Failure::Contract("clock regressed"));
        }
        self.last = now;
        if now >= self.limit {
            return Err(Failure::Unavailable);
        }
        Ok(now)
    }
    fn call(&mut self) -> Result<Deadline> {
        Ok(Deadline::at_monotonic_ns(
            self.now()?.saturating_add(CALL_NS).min(self.limit),
        ))
    }
    fn window(&mut self, wait_ns: u64) -> Result<(Deadline, Deadline)> {
        let now = self.now()?;
        let deadline = now.saturating_add(CALL_NS).min(self.limit);
        let wait = now.saturating_add(wait_ns);
        if wait >= deadline {
            return Err(Failure::Unavailable);
        }
        Ok((
            Deadline::at_monotonic_ns(wait),
            Deadline::at_monotonic_ns(deadline),
        ))
    }
}
fn describe(client: &mut Client, bound: &mut Bound, label: &str) -> Result<()> {
    let description = client.describe(bound.call()?)?;
    if description.operations & wire::OPERATIONS != wire::OPERATIONS {
        return Err(Failure::Contract("Watch not advertised"));
    }
    println!(
        "power-watchcheck: {label} Describe fields={:#x} operations={:#x} platform={}",
        description.potential_fields, description.operations, description.platform
    );
    Ok(())
}
fn next(client: &mut Client, bound: &mut Bound) -> Result<Event> {
    loop {
        let (wait, deadline) = bound.window(WAIT_NS)?;
        match client.watch(wait, deadline) {
            Ok(event) => match event.availability {
                Availability::Available => return Ok(event),
                Availability::NotReady => (),
                _ => {
                    println!(
                        "power-watchcheck: unavailable revision={} availability={:?}; no measurement payload",
                        event.revision, event.availability
                    );
                    return Err(Failure::Unavailable);
                }
            },
            Err(ClientError::Status(STATUS_TIMED_OUT)) if !client.retired() => (),
            Err(error) => return Err(error.into()),
        }
    }
}
fn paired(a: &mut Client, b: &mut Client, bound: &mut Bound) -> Result<Event> {
    let mut left = next(a, bound)?;
    let mut right = next(b, bound)?;
    loop {
        if left == right {
            return Ok(left);
        }
        // Independent cursors must converge on the same current observation.
        // Never infer an unobserved intermediate event from a revision gap.
        if left.revision < right.revision {
            left = next(a, bound)?;
        } else if right.revision < left.revision {
            right = next(b, bound)?;
        } else {
            return Err(Failure::Contract("same revision changed between sessions"));
        }
    }
}
fn report(event: Event, bound: &mut Bound) -> Result<Snapshot> {
    let now = bound.now()?;
    let s = event
        .snapshot
        .ok_or(Failure::Contract("available payload absent"))?;
    if !s.usable(now) {
        return Err(Failure::Contract("sample became stale"));
    }
    println!(
        "power-watchcheck: shared revision={} observed_ns={} generation={} valid={:#x} flags={:#x} started_ns={} finished_ns={} oldest_age_ns={}",
        event.revision,
        event.observed_ns,
        s.generation,
        s.valid,
        s.flags,
        s.started_ns,
        s.finished_ns,
        now - s.started_ns
    );
    println!(
        "power-watchcheck: received capacity={} voltage_mv={} current_ma={} temperature_mc={} full_mah={} design_mah={} (validity mask above)",
        s.capacity_percent,
        s.voltage_mv,
        s.current_ma,
        s.temperature_mc,
        s.full_charge_mah,
        s.design_charge_mah
    );
    Ok(s)
}
fn check_state(client: &mut Client, bound: &mut Bound, minimum: Snapshot) -> Result<()> {
    let actual = client.state(bound.call()?)?;
    if actual.generation < minimum.generation
        || actual.generation == minimum.generation && actual != minimum
    {
        return Err(Failure::Contract("State diverged from Watch generation"));
    }
    Ok(())
}
fn run(boot: Handle) -> Result<()> {
    let boot: OwnedHandle = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2)))?;
    if seed.handle_count() != 1 {
        return Err(Failure::Contract("expected restricted Directory view only"));
    }
    let parsed = Bootstrap::parse(seed.bytes(), &[Handle(0)]);
    if parsed.handles.len() != 1 || parsed.handles[0].0 != "services" {
        return Err(Failure::Contract("unexpected bootstrap capability"));
    }
    let services = service::checked_channel(seed.take_handle(0).unwrap())?;
    drop(seed);
    drop(boot);
    let mut bound = Bound::new()?;
    let mut directory = directory::Client::new(services.into_untyped());
    let mut a = Client::connect(&mut directory, bound.call()?)?;
    let mut b = Client::connect(&mut directory, bound.call()?)?;
    drop(directory);
    describe(&mut a, &mut bound, "a")?;
    describe(&mut b, &mut bound, "b")?;
    let first_event = paired(&mut a, &mut b, &mut bound)?;
    let first = report(first_event, &mut bound)?;
    check_state(&mut a, &mut bound, first)?;
    check_state(&mut b, &mut bound, first)?;
    let second_event = paired(&mut a, &mut b, &mut bound)?;
    let second = report(second_event, &mut bound)?;
    if second.generation <= first.generation {
        return Err(Failure::Contract("no successive source generation"));
    }
    println!(
        "power-watchcheck: independent cursors received two identical fresh observations PASS"
    );

    // One caller waits while the other makes real requests. The worker returns
    // its Client intact; there is never a second reader on either connection.
    for _ in 0..4 {
        let (wait, deadline) = bound.window(150_000_000)?;
        let previous = a.last_event();
        let entered = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Lock::new(None));
        let worker_entered = entered.clone();
        let worker_result = result.clone();
        let mut worker = thread::spawn_joinable(thread::ANY_CPU, move || {
            let started = sys::clock();
            worker_entered.store(true, Ordering::Release);
            let reply = a.watch(wait, deadline);
            let finished = sys::clock();
            worker_result.with(|slot| *slot = Some((a, reply, started, finished)));
        })?;
        while !entered.load(Ordering::Acquire) {
            bound.now()?;
            thread::sleep(Duration::from_millis(1));
        }
        describe(&mut b, &mut bound, "b-during-a-watch")?;
        check_state(&mut b, &mut bound, second)?;
        let peer_finished = bound.now()?;
        worker.wait_until(deadline.as_monotonic_ns())?;
        let (returned, reply, started, finished) = result
            .with(Option::take)
            .ok_or(Failure::Contract("watch worker did not return"))?;
        a = returned;
        if finished < started || finished >= deadline.as_monotonic_ns() {
            return Err(Failure::Contract("watch exceeded call bound"));
        }
        match reply {
            Err(ClientError::Status(STATUS_TIMED_OUT)) => {
                if a.retired()
                    || a.last_event() != previous
                    || finished < wait.as_monotonic_ns()
                    || peer_finished < started
                    || peer_finished >= finished
                {
                    return Err(Failure::Contract("timeout/cursor/peer overlap proof"));
                }
                describe(&mut a, &mut bound, "a-after-timeout")?;
                check_state(&mut a, &mut bound, second)?;
                println!(
                    "power-watchcheck: consumed wait timeout retained cursor; peer finished={} within call={}..{}; same session reusable PASS",
                    peer_finished, started, finished
                );
                return Ok(());
            }
            // A real refresh won the short wait. Keep that actual observation
            // and try another bounded wait, never fabricate a timeout.
            Ok(event) if event.availability == Availability::Available => {
                report(event, &mut bound)?;
            }
            Ok(_) => return Err(Failure::Unavailable),
            Err(error) => return Err(error.into()),
        }
    }
    Err(Failure::Unavailable)
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => {
            println!(
                "power-watchcheck: PASS two independent OPWR sessions, fresh successive generations and reusable wait timeout; no physical transition or sleep claim"
            );
            0
        }
        Err(Failure::Unavailable) => {
            println!(
                "power-watchcheck: UNAVAILABLE within fixed observation bound; no fallback data"
            );
            2
        }
        Err(error) => {
            println!("power-watchcheck: FAIL {error}");
            3
        }
    }
}
