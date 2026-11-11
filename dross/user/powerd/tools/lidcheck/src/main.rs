//! Bounded observation only. Accept a restricted Directory view, never SMC,
//! control, GPIO, notification-enable, suspend or raw hardware authority.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
    println,
    protocol::{directory, schema::*},
    sys,
};
use powerd::{
    client::{Client, ClientError},
    service, wire,
};
dross_rt::main!(main);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_millis(1900))
}
fn bounded(limit: u64, millis: u64) -> Result<Deadline, Failure> {
    let now = sys::clock();
    if now >= limit {
        return Err(Failure::Unavailable);
    }
    Ok(Deadline::at_monotonic_ns(
        now.saturating_add(millis * 1_000_000).min(limit),
    ))
}
#[derive(Debug)]
enum Failure {
    Native(Error),
    Client(ClientError),
    Contract(&'static str),
    Unavailable,
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Native(e)
    }
}
impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        Self::Client(e)
    }
}
fn run(boot: Handle) -> Result<(), Failure> {
    let boot: OwnedHandle = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(boot.as_handle(), soon())?;
    if seed.handle_count() != 1 {
        return Err(Failure::Contract("expected Directory view only"));
    }
    let parsed = Bootstrap::parse(seed.bytes(), &[Handle(0)]);
    if parsed.handles.len() != 1 || parsed.handles[0].0 != "services" {
        return Err(Failure::Contract("unexpected bootstrap authority"));
    }
    let view = service::checked_channel(seed.take_handle(0).unwrap())?;
    drop(seed);
    drop(boot);
    let limit = sys::clock()
        .checked_add(15_000_000_000)
        .ok_or(Failure::Unavailable)?;
    let mut directory = directory::Client::new(view.into_untyped());
    let mut a = Client::connect(&mut directory, bounded(limit, 1900)?)?;
    let mut b = Client::connect(&mut directory, bounded(limit, 1900)?)?;
    drop(directory);
    for (label, client) in [("a", &mut a), ("b", &mut b)] {
        let description = client.describe(bounded(limit, 1900)?)?;
        println!(
            "power-lidcheck: {label} Describe operations={:#x}",
            description.operations
        );
        let expected = wire::OPERATIONS | (1 << POWER_LID_STATE);
        if description.operations & expected != expected {
            return Err(Failure::Unavailable);
        }
        if description.operations & (1 << POWER_SUSPEND) != 0 {
            return Err(Failure::Contract("unexpected suspend advertisement"));
        }
        let state = match client.lid_state(bounded(limit, 1900)?) {
            Ok(state) => state,
            Err(ClientError::Status(STATUS_UNAVAILABLE | STATUS_UNSUPPORTED)) => {
                return Err(Failure::Unavailable);
            }
            Err(error) => return Err(error.into()),
        };
        println!(
            "power-lidcheck: {label} current closed={} started_ns={} finished_ns={}",
            state.closed, state.started_ns, state.finished_ns
        );
    }
    // A consumed short public wait must leave the same endpoint reusable. The
    // private intrinsic hardware deadline is never derived from this wait.
    if a.lid_state(bounded(limit, 150)?) != Err(ClientError::Status(STATUS_TIMED_OUT)) {
        return Err(Failure::Contract("unexpected short-wait result"));
    }
    if a.retired() {
        return Err(Failure::Contract("short wait retired endpoint"));
    }
    a.describe(bounded(limit, 1900)?)?;
    b.describe(bounded(limit, 1900)?)?;
    if sys::clock() >= limit {
        return Err(Failure::Unavailable);
    }
    println!(
        "power-lidcheck: PASS two independent current-state queries and reusable consumed timeout; no physical lid transition or sleep claim"
    );
    Ok(())
}
fn main(boot: Handle) -> i32 {
    match run(boot) {
        Ok(()) => 0,
        Err(Failure::Unavailable) => {
            println!("power-lidcheck: UNAVAILABLE; no fallback state");
            2
        }
        Err(Failure::Native(error)) => {
            println!("power-lidcheck: FAIL native {error:?}");
            3
        }
        Err(Failure::Client(error)) => {
            println!("power-lidcheck: FAIL client {error:?}");
            3
        }
        Err(Failure::Contract(reason)) => {
            println!("power-lidcheck: FAIL {reason}");
            3
        }
    }
}
