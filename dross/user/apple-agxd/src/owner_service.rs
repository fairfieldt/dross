// SPDX-License-Identifier: GPL-2.0-or-later
//! Native owner entry. The broker and its borrowed firmware epoch stay alive
//! after every post-start failure; channel closure never authorizes DMA release.
use crate::{
    broker::{Broker, Native, Role, State},
    firmware,
    hardware::Hardware,
    owner,
};
use dross_abi::Error;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    owned::{Channel, OwnedHandle, Untyped},
    println, sys,
};

/// Longest wait between passes with nothing outstanding; arriving calls end it early.
const IDLE_POLL_NS: u64 = 1_000_000;
/// Wait between passes while calls are deferred or GPU jobs are in flight.
const BUSY_POLL_NS: u64 = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Status {
    realm: u64,
    role: Role,
    state: State,
    cause: Option<i32>,
}

fn factory(boot: &mut Bootstrap) -> Result<Channel, Error> {
    let mut matches = boot
        .handles
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| name == "factory");
    let (index, (_, handle)) = matches.next().ok_or(Error::NotFound)?;
    if matches.next().is_some()
        || handle.0 == 0
        || boot
            .handles
            .iter()
            .enumerate()
            .any(|(other, (_, value))| other != index && value == handle)
    {
        return Err(Error::InvalidArgs);
    }
    let (_, handle) = boot.handles.swap_remove(index);
    // SAFETY: this is the unique received bootstrap slot, removed from the raw
    // attachment list. Native::adopt checks its actual object type and rights.
    let handle = unsafe { OwnedHandle::<Untyped>::from_raw(handle) };
    Native::adopt(handle).map_err(|_| Error::AccessDenied)
}

fn park<T>(event: Handle, custody: &T) -> ! {
    loop {
        core::hint::black_box(custody);
        let _ = sys::notify_wait(event, dross_rt::FOREVER);
    }
}

fn run(hardware: Hardware<'_>, endpoint: Channel, event: Handle, mut terminal: Option<crate::terminal_owner::Endpoint>) -> Result<(), Error> {
    let mut broker = Broker::new(hardware, Native { event }).map_err(|_| Error::NoMemory)?;
    let realm = broker
        .add_factory(endpoint)
        .map_err(|_| Error::AccessDenied)?;
    println!(
        "agx service: ready; restricted factory realm={}",
        realm.raw()
    );
    #[cfg(feature="private-owner-latency")]
    crate::owner_latency::init();
    let mut previous = [None; crate::service::MAX_CONNECTIONS];
    let mut retirement_errors = [None; crate::service::MAX_CONNECTIONS];
    let mut next_retirement = 0;
    let mut next_diagnostics = 0;
    loop {
        if terminal.as_mut().is_some_and(|control|control.step(&mut broker)) {
            sys::log("agx: terminal admission sealed; all custody retained; no stop proof");
            park(event,&(&broker,&terminal));
        }
        let now = sys::clock();
        #[cfg(feature="private-owner-latency")]
        crate::owner_latency::begin(now);
        if let Err(error) = broker.backend_mut().owner_step(now) {
            println!(
                "agx service: owner progress {error:?}; retaining broker and firmware until reset"
            );
            println!(
                "agx service: retained {:?}",
                broker.backend_mut().diagnostics()
            );
            park(event, &broker);
        }
        #[cfg(feature="private-owner-latency")]
        crate::owner_latency::owner_end();
        broker.step(now);
        #[cfg(feature="private-owner-latency")]
        crate::owner_latency::broker_end();
        let mut current = [None; crate::service::MAX_CONNECTIONS];
        for (entry, peer) in current.iter_mut().zip(broker.peers()) {
            let status = Status {
                realm: peer.realm.raw(),
                role: peer.role,
                state: peer.state,
                cause: peer.cause,
            };
            if !previous.contains(&Some(status)) {
                println!(
                    "agx service: realm={} role={:?} state={:?} jobs={} cause={:?}",
                    status.realm, status.role, status.state, peer.active_jobs, status.cause
                );
            }
            *entry = Some(status);
        }
        previous = current;
        if now >= next_retirement {
            next_retirement = now.saturating_add(10_000_000);
            let mut candidates = [None; crate::service::MAX_CONNECTIONS];
            for (entry, peer) in candidates.iter_mut().zip(broker.peers()) {
                if peer.state == State::Quarantined {
                    *entry = Some(peer.realm);
                }
            }
            for (slot, realm) in candidates.into_iter().enumerate() {
                let Some(realm) = realm else {
                    retirement_errors[slot] = None;
                    continue;
                };
                match broker.owner_release_after_quiescence(realm) {
                    Ok(()) => {
                        retirement_errors[slot] = None;
                        #[cfg(feature="private-owner-latency")]
                        crate::owner_latency::emit(realm.raw());
                        println!(
                            "agx service: realm={} retired after owner quiescence proof; admitted={} rpc-bytes={}",
                            realm.raw(),
                            broker.admitted(),
                            broker.retained_rpc_bytes()
                        );
                    }
                    Err(error) => {
                        let deferred = (realm.raw(), error);
                        if retirement_errors[slot] != Some(deferred) {
                            println!(
                                "agx service: realm={} retirement pending ({error}); custody retained",
                                realm.raw()
                            );
                            retirement_errors[slot] = Some(deferred);
                        }
                    }
                }
            }
        }
        if now >= next_diagnostics {
            next_diagnostics = now.saturating_add(5_000_000_000);
            println!(
                "agx service: diagnostics {:?}",
                broker.backend_mut().diagnostics()
            );
            println!("agx service: broker timing {:?}", broker.timings());
        }
        // Endpoints wake this wait when a call arrives. GPU completion is still
        // polled, so poll sooner while work is outstanding. Every pass remains
        // bounded; no client endpoint or firmware wait can block another one.
        let wait = if broker.has_pending_work() { BUSY_POLL_NS } else { IDLE_POLL_NS };
        let wait_deadline = sys::clock().saturating_add(wait);
        #[cfg(feature="private-owner-latency")]
        {crate::owner_latency::sleep_begin(wait_deadline);
         let wait_result=sys::notify_wait(event,wait_deadline);
         crate::owner_latency::sleep_end(wait_result.as_ref().err().map(|e|*e as u64).unwrap_or(0));
         let _=wait_result;}
        #[cfg(not(feature="private-owner-latency"))]
        let _ = sys::notify_wait(event, wait_deadline);
    }
}

pub(crate) fn serve(boot: &mut Bootstrap) -> Result<(), Error> {
    let event = sys::notify_create()?;
    let terminal = crate::terminal_owner::Endpoint::from_boot(boot)?;
    let endpoint = factory(boot)?;
    let report = owner::preflight(boot);
    let mut epoch = report
        .error
        .is_none()
        .then(|| firmware::probe(boot, &report));
    let result = if let Some(epoch) = epoch.as_mut() {
        epoch.identity().and_then(|identity| {
            epoch.with_ready(|space, graph, kit| {
                let hardware = Hardware::new(boot, &report, identity, space, graph, kit)?;
                run(hardware, endpoint, event, terminal)
            })
        })
    } else {
        Err(report.error.unwrap_or(Error::Busy))
    };
    if report.asc_may_be_running {
        println!("agx service: startup {result:?}; retaining firmware and live views until reset");
        park(event, &(report, epoch));
    }
    result
}
