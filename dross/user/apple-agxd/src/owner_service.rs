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
/// With the mailbox interrupt, firmware messages (completions included) and
/// calls end every wait; these only bound deadlines and retirement.
const IRQ_IDLE_NS: u64 = 50_000_000;
const IRQ_BUSY_NS: u64 = 1_000_000;
/// Endpoints signal bit 1 of the owner event; the mailbox interrupt bit 2.
const MAILBOX_BIT: u64 = 2;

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

fn run(
    hardware: Hardware<'_>,
    endpoint: Channel,
    event: Handle,
    mut terminal: Option<crate::terminal_owner::Endpoint>,
    mailbox: Option<(Handle, u32)>,
) -> Result<(), Error> {
    // The kernel masks the level interrupt when it fires until it is acked;
    // ack only after a pass has drained the inbox, so a message that arrives
    // meanwhile fires it again.
    let irq = mailbox
        .and_then(|(resource, source)| sys::irq_bind(resource, source, event, MAILBOX_BIT, 0).ok());
    println!(
        "agx service: completion wakeups {}",
        if irq.is_some() { "by mailbox interrupt" } else { "by polling" }
    );
    let mut fired = false;
    let mut broker = Broker::new(hardware, Native { event }).map_err(|_| Error::NoMemory)?;
    let realm = broker
        .add_factory(endpoint)
        .map_err(|_| Error::AccessDenied)?;
    println!(
        "agx service: ready; restricted factory realm={}",
        realm.raw()
    );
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
        if fired {
            fired = false;
            if let Some(irq) = irq {
                let _ = sys::irq_ack(irq);
            }
        }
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
            println!("agx service: publish phases {:?}", crate::broker::diagnostics::phases());
        }
        // Endpoints wake this wait when a call arrives, and the mailbox
        // interrupt when the firmware reports progress. Without the interrupt
        // GPU completion is polled, sooner while work is outstanding. Every
        // pass remains bounded; no client endpoint or firmware wait can block
        // another one.
        let busy = broker.has_pending_work();
        let wait = match (irq.is_some(), busy) {
            (true, true) => IRQ_BUSY_NS,
            (true, false) => IRQ_IDLE_NS,
            (false, true) => BUSY_POLL_NS,
            (false, false) => IDLE_POLL_NS,
        };
        let bits = sys::notify_wait(event, sys::clock().saturating_add(wait)).unwrap_or(0);
        fired |= bits & MAILBOX_BIT != 0;
    }
}

pub(crate) fn serve(boot: &mut Bootstrap) -> Result<(), Error> {
    let event = sys::notify_create()?;
    let terminal = crate::terminal_owner::Endpoint::from_boot(boot)?;
    let endpoint = factory(boot)?;
    let mailbox = boot
        .handle("mailbox-irq")
        .zip(boot.value_u64("mailbox-irq").and_then(|n| u32::try_from(n).ok()));
    let report = owner::preflight(boot);
    let mut epoch = report
        .error
        .is_none()
        .then(|| firmware::probe(boot, &report));
    let result = if let Some(epoch) = epoch.as_mut() {
        epoch.identity().and_then(|identity| {
            epoch.with_ready(|space, graph, kit| {
                let hardware = Hardware::new(boot, &report, identity, space, graph, kit)?;
                run(hardware, endpoint, event, terminal, mailbox)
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
