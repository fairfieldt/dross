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
    println,
    service::{Reader, Service, Writer},
    sys,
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
/// How long a stop may take to retire every client before it gives up the handoff: init ends the process
/// five seconds after asking (RESTART.md).
const STOP_NS: u64 = 4_000_000_000;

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

/// Like `park`, after a start that cannot serve, answering each CONNECT on the factory at once with ENODEV instead
/// of never: a program asking for a renderer then falls back without waiting out its 10 s deadline (#2028 on
/// 93e95f472: the launcher's `open browser` hung 10 s on a parked agxd).
fn park_refusing<T>(event: Handle, factory: Option<Handle>, custody: &T) -> ! {
    if let Some(channel) = factory {
        let mut bytes = [0u8; 64];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        while let Ok((_, count)) =
            sys::channel_read(channel, &mut bytes, &mut handles, dross_rt::FOREVER)
        {
            core::hint::black_box(custody);
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let mut reply = [0u8; 8];
            reply[..4].copy_from_slice(&(-19i32).to_le_bytes());
            let _ = sys::channel_write(channel, &reply, &[]);
        }
    }
    park(event, custody)
}
fn park<T>(event: Handle, custody: &T) -> ! {
    loop {
        core::hint::black_box(custody);
        let _ = sys::notify_wait(event, dross_rt::FOREVER);
    }
}

/// Serves until init asks the service to stop. Then every client is retired and the owner's own part of the
/// handoff comes back; the epoch's part is the caller's, once the hardware no longer borrows it.
fn run(
    hardware: Hardware<'_>,
    endpoint: Channel,
    event: Handle,
    mut terminal: Option<crate::terminal_owner::Endpoint>,
    mailbox: Option<(Handle, u32)>,
    service: &Service,
) -> Result<Writer, Error> {
    // The kernel masks the level interrupt when it fires until it is acked;
    // ack only after a pass has drained the inbox, so a message that arrives
    // meanwhile fires it again.
    let irq = mailbox
        .and_then(|(resource, source)| sys::irq_bind(resource, source, event, MAILBOX_BIT, 0).ok());
    println!(
        "agx service: completion wakeups {}",
        if irq.is_some() {
            "by mailbox interrupt"
        } else {
            "by polling"
        }
    );
    let mut fired = false;
    let mut measure_waits = (0u64, 0u64, 0u64, 0u64);
    let mut broker = Broker::new(hardware, Native { event }).map_err(|_| Error::NoMemory)?;
    let realm = broker
        .add_factory(endpoint)
        .map_err(|_| Error::AccessDenied)?;
    println!(
        "agx service: ready; restricted factory realm={} source={}",
        realm.raw(),
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    let mut previous = [None; crate::service::MAX_CONNECTIONS];
    let mut retirement_errors = [None; crate::service::MAX_CONNECTIONS];
    let mut next_retirement = 0;
    let mut next_diagnostics = 0;
    let mut stopping: Option<u64> = None;
    let mut waiting_for: Option<&'static str> = None;
    loop {
        if terminal
            .as_mut()
            .is_some_and(|control| control.step(&mut broker))
        {
            sys::log("agx: terminal admission sealed; all custody retained; no stop proof");
            park(event, &(&broker, &terminal));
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
        while let Some(realm) = broker.backend_mut().take_faulted() {
            broker.lose_faulted(realm);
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
        // Each retirement attempt advances one firmware round trip. During a stop every pass tries, so the realms of
        // a busy desktop retire within its deadline (results/apple-m2/m2-gpu/agxd-restart/slot-20261113-1949: five
        // realms, 1143 buffers, two not retired in 4 s at one attempt per 10 ms).
        // Each retirement attempt advances one firmware round trip, and a retiring realm holds the one exclusive
        // operation, so other realms' calls wait behind it and fail after DRAIN_NS. While a realm awaits
        // retirement every pass tries: at one attempt per 10 ms, Quake's realm took 4.8 s and the browser's and
        // another realm's Submits failed (results/apple-m2/servo-network/hallow-9bf999d21-browser-cache).
        let retiring = broker.peers().any(|peer| peer.state == State::Quarantined);
        if stopping.is_some() || retiring || now >= next_retirement {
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
        if stopping.is_none() && service.stop_requested() {
            println!(
                "agx service: stop requested; retiring {} realms",
                broker.peers_left()
            );
            broker.stop();
            stopping = Some(now.saturating_add(STOP_NS));
        }
        if let Some(deadline) = stopping {
            if broker.peers_left() == 0 {
                // Retiring the last realm can leave work a few passes behind it; wait for it, up to the deadline.
                let not_ready = broker.backend_mut().not_ready_to_hand_over();
                if not_ready != waiting_for {
                    if let Some(why) = not_ready {
                        println!("agx service: stop: handoff waits: {why}");
                    }
                    waiting_for = not_ready;
                }
                if let Some(why) = not_ready {
                    if now >= deadline {
                        println!("agx service: stop: no handoff in time: {why}");
                        return Err(Error::TimedOut);
                    }
                    let bits = sys::notify_wait(event, sys::clock().saturating_add(IRQ_BUSY_NS))
                        .unwrap_or(0);
                    fired |= bits & MAILBOX_BIT != 0;
                    continue;
                }
                let mut out = Writer::default();
                match broker.backend_mut().hand_over(&mut out) {
                    Ok(()) => {
                        // The kernel masks the interrupt once its binding closes; the next run binds again.
                        if let Some(binding) = irq {
                            let _ = sys::close(binding);
                        }
                        return Ok(out);
                    }
                    Err(error) if now >= deadline => return Err(error),
                    Err(_) => {}
                }
            } else if now >= deadline {
                println!(
                    "agx service: stop: {} realms not retired in time; no handoff",
                    broker.peers_left()
                );
                return Err(Error::TimedOut);
            }
        }
        // Endpoints wake this wait when a call arrives, and the mailbox
        // interrupt when the firmware reports progress. Without the interrupt
        // GPU completion is polled, sooner while work is outstanding. Every
        // pass remains bounded; no client endpoint or firmware wait can block
        // another one.
        // A realm waiting for retirement advances one firmware round trip per pass: it is work too.
        let busy = stopping.is_some()
            || broker.has_pending_work()
            || broker.peers().any(|peer| peer.state == State::Quarantined);
        let wait = match (irq.is_some(), busy) {
            // Not every round trip of a retirement is known to raise the mailbox interrupt: poll as a polling build would.
            // So too for an ordinary close's teardown: its TLB flushes don't, and at one 1 ms wait per round trip the
            // browser's QueueDestroy took 532 ms over 176 passes and failed at DRAIN_NS, where a realm's retirement
            // of 277 buffers took 70 ms (results/apple-m2/servo-network/hallow-592f73b3b-slot, 213.5-214.5 s).
            _ if retiring || broker.backend_mut().tearing_down() => BUSY_POLL_NS,
            (true, true) => IRQ_BUSY_NS,
            (true, false) => IRQ_IDLE_NS,
            (false, true) => BUSY_POLL_NS,
            (false, false) => IDLE_POLL_NS,
        };
        let bits = sys::notify_wait(event, sys::clock().saturating_add(wait)).unwrap_or(0);
        fired |= bits & MAILBOX_BIT != 0;
        // Measurement only (m2/agxd-fence-measure): waits, and those the mailbox interrupt ended, per 5 s.
        measure_waits.0 += 1;
        measure_waits.1 += (bits & MAILBOX_BIT != 0) as u64;
        measure_waits.2 += (bits == 0) as u64;
        let at = sys::clock();
        if at >= measure_waits.3 {
            println!(
                "agx measure: waits {} by mailbox {} timed out {}",
                measure_waits.0, measure_waits.1, measure_waits.2
            );
            measure_waits = (0, 0, 0, at + 5_000_000_000);
        }
    }
}

pub(crate) fn serve(boot: &mut Bootstrap) -> Result<(), Error> {
    let event = sys::notify_create()?;
    let mut service = Service::from(boot);
    // An earlier run's epoch, if it handed one over (RESTART.md); else this run starts the firmware.
    let handoff = service.handoff();
    let mut from = handoff.as_ref().map(Reader::new);
    let terminal = crate::terminal_owner::Endpoint::from_boot(boot)?;
    // Kept here, not moved into the start: a run that cannot serve still answers the factory (park_refusing).
    let mut endpoint = Some(factory(boot)?);
    let mailbox = boot.handle("mailbox-irq").zip(
        boot.value_u64("mailbox-irq")
            .and_then(|n| u32::try_from(n).ok()),
    );
    let report = if from.is_some() {
        owner::preflight_adopted(boot)
    } else {
        owner::preflight(boot)
    };
    let mut epoch = report.error.is_none().then(|| match from.as_mut() {
        Some(from) => firmware::adopt(boot, &report, from),
        None => firmware::probe(boot, &report),
    });
    let result = if let Some(epoch) = epoch.as_mut() {
        epoch.identity().and_then(|identity| {
            epoch.with_ready(|space, graph, kit| {
                let mut hardware = Hardware::new(boot, &report, identity, space, graph, kit)?;
                if let Some(from) = from.as_mut() {
                    hardware.resume(from)?;
                    if !from.done() {
                        return Err(Error::InvalidArgs);
                    }
                    println!("agx service: resumed the epoch an earlier run handed over");
                }
                run(
                    hardware,
                    endpoint.take().ok_or(Error::NotFound)?,
                    event,
                    terminal,
                    mailbox,
                    &service,
                )
            })
        })
    } else {
        Err(report.error.unwrap_or(Error::Busy))
    };
    // Stopped with every client retired: the epoch, then the owner's part, go to the next run.
    if let (Ok(owner), Some(epoch)) = (&result, epoch.as_ref()) {
        let mut out = Writer::default();
        // Every Writer's bytes start with its header (the typed marker and its handle count); only the owner's
        // fields after it join the epoch's, so the next run reads them where they follow (slot-20261114-1301: the
        // appended header was read as the owner's first field and the adoption ended with InvalidArgs).
        let header = Writer::default().bytes.len();
        let sent = epoch.hand_over(&mut out).and_then(|()| {
            if !owner.handles.is_empty() || owner.bytes.len() < header {
                return Err(Error::InvalidArgs);
            }
            out.bytes.extend_from_slice(&owner.bytes[header..]);
            service.stopped(&out.bytes, &out.handles)
        });
        match sent {
            Ok(()) => {
                println!(
                    "agx service: stopped; epoch handed over, {} bytes, {} handles",
                    out.bytes.len(),
                    out.handles.len()
                );
                return Ok(());
            }
            Err(error) => println!("agx service: stopped but not handed over: {error:?}"),
        }
    }
    if report.asc_may_be_running {
        println!(
            "agx service: startup {:?}; retaining firmware and live views until reset",
            result.as_ref().map(|_| ())
        );
        let factory = endpoint
            .as_ref()
            .map(|channel| channel.as_handle().as_raw());
        park_refusing(event, factory, &(report, epoch, endpoint));
    }
    result.map(|_| ())
}
