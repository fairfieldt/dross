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

#[derive(Clone, Copy, PartialEq, Eq)]
struct Status {
    realm: u64,
    role: Role,
    state: State,
    cause: Option<i32>,
}

fn private_endpoint(boot: &mut Bootstrap, name: &str) -> Result<Channel, Error> {
    let mut matches = boot
        .handles
        .iter()
        .enumerate()
        .filter(|(_, (slot, _))| slot == name);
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

fn run(
    hardware: Hardware<'_>,
    endpoint: Channel,
    control: Channel,
    epoch: u64,
    event: Handle,
) -> Result<(), Error> {
    let mut broker = Broker::new(hardware, Native).map_err(|_| Error::NoMemory)?;
    let realm = broker
        .add_factory(endpoint)
        .map_err(|_| Error::AccessDenied)?;
    println!(
        "agx service: ready; restricted factory realm={}",
        realm.raw()
    );
    let mut stop = crate::owner_stop::OwnerStop::new(epoch).ok_or(Error::InvalidArgs)?;
    let mut previous = [None; crate::service::MAX_CONNECTIONS];
    let mut retirement_errors = [None; crate::service::MAX_CONNECTIONS];
    let mut next_retirement = 0;
    let mut next_diagnostics = 0;
    loop {
        let now = sys::clock();
        let mut request = [0u8; 16];
        if sys::channel_read(control.as_handle().as_raw(), &mut request, &mut [], now)
            == Ok((16, 0))
        {
            if let Some(reply) = broker.owner_stop_request(&mut stop, &request) {
                // Atomic, nonblocking send: backpressure cannot stall progress.
                // Init may retry; a dropped reply never restores admission.
                let _ = sys::channel_write(control.as_handle().as_raw(), &reply, &[]);
            }
        }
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
        broker.step(now);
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
        // The hardware path initially polls. Every pass remains bounded; no
        // client endpoint or firmware wait can block another connection.
        let _ = sys::notify_wait(event, sys::after_ms(1));
    }
}

pub(crate) fn serve(boot: &mut Bootstrap) -> Result<(), Error> {
    let event = sys::notify_create()?;
    let endpoint = private_endpoint(boot, "factory")?;
    let control = private_endpoint(boot, "owner-stop")?;
    if boot
        .values
        .iter()
        .filter(|(key, _)| key == "owner-stop-epoch")
        .count()
        != 1
    {
        return Err(Error::InvalidArgs);
    }
    let stop_epoch = boot
        .value_u64("owner-stop-epoch")
        .filter(|epoch| *epoch != 0)
        .ok_or(Error::InvalidArgs)?;
    let report = owner::preflight(boot);
    let mut epoch = report
        .error
        .is_none()
        .then(|| firmware::probe(boot, &report));
    let result = if let Some(epoch) = epoch.as_mut() {
        epoch.identity().and_then(|identity| {
            epoch.with_ready(|space, graph, kit| {
                let hardware = Hardware::new(boot, &report, identity, space, graph, kit)?;
                run(hardware, endpoint, control, stop_epoch, event)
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
