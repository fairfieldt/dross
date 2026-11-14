//! Feed only the loader's already-armed 60-second T8112 recovery watchdog.
//! Expiring a session asks init to stop applications and unmount filesystems before reset.
//! Under an init `service` line a restart keeps the session: a stopping run hands its deadline, and whether
//! the session has already ended, to the next one, which feeds the same timer to the same deadline.
//! When powerd ends the session (`@ending`), feeding stops after the same 45 s drain as at a timed session's end,
//! so a session end that hangs still resets the machine. An installed start (seconds 0), whose timer nobody
//! armed, arms it then.
//! A trial start of a new installed image (`%slot=trial`, from the kernel's dross-boot-slot; stage 1 armed the
//! timer) is fed until boot-update confirms it on `@trial` (`ok`), then the timer stops as on any installed start.
//! Without a confirmation within TRIAL_SECONDS the feeding stops, the timer resets the machine, and stage 1 loads
//! the previous image. A restart keeps the trial's deadline and whether it was confirmed.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
const TRIAL_SECONDS: u64 = 180;
/// The trial's handoff to the next run: its deadline and whether it was confirmed.
fn hand_trial(service: &dross_rt::service::Service, deadline: u64, confirmed: bool) -> i32 {
    let mut handoff = dross_rt::service::Writer::default();
    handoff.u64(deadline).u64(confirmed as u64);
    let _ = service.stopped(&handoff.bytes, &[]);
    println!("watchdog: stopping for a restart; the trial continues");
    0
}
/// A trial start: feeds stage 1's timer until boot-update confirms, then stops it. Ok(deadline) once confirmed
/// (the caller carries on as any installed start); Err(code) when this run ends here.
fn trial(b: &Bootstrap, at: u64, hz: u64, wake: Handle, service: &dross_rt::service::Service,
         previous: Option<(u64, bool)>) -> Result<u64, i32> {
    let confirm = b.handle("trial");
    if let Some(channel) = confirm {
        let _ = sys::channel_bind(channel, wake, 3);
    }
    let deadline = match previous {
        Some((deadline, true)) => {
            println!("watchdog: continuing after a restart; the trial was already confirmed");
            return Ok(deadline);
        }
        Some((deadline, false)) => {
            println!("watchdog: continuing the trial after a restart, same deadline");
            deadline
        }
        None => {
            println!("watchdog: trial start; feeding for up to {TRIAL_SECONDS} s until boot-update confirms it");
            sys::after_ms(TRIAL_SECONDS * 1000)
        }
    };
    while sys::clock() < deadline {
        if service.stop_requested() {
            return Err(hand_trial(service, deadline, false));
        }
        if let Some(channel) = confirm {
            let mut message = [0u8; 8];
            if let Ok((2, 0)) = sys::channel_read(channel, &mut message, &mut [], 0) {
                if &message[..2] == b"ok" {
                    io::write32(at + 0x1c, 0);
                    io::device_fence();
                    println!("watchdog: trial confirmed; recovery timer stopped");
                    return Ok(deadline);
                }
            }
        }
        if io::read32(at + 0x1c) == 4 && io::read32(at + 0x14) == hz as u32 * 60 {
            io::write32(at + 0x10, 0);
            io::device_fence();
        }
        let _ = sys::notify_wait(wake, sys::after_ms(1000).min(deadline));
    }
    println!("watchdog: trial not confirmed in time; letting the recovery timer reset the machine");
    loop {
        let _ = sys::notify_wait(wake, dross_rt::FOREVER);
        if service.stop_requested() {
            // Still unconfirmed and past its deadline: the next run must not feed either.
            return Err(hand_trial(service, deadline, false));
        }
    }
}
enum Fed {
    Deadline,
    /// Init asked this run to stop.
    Stop,
    /// powerd is ending the session.
    Ending,
    /// An open test session that no remote login reached in REACH_NS.
    Unreached,
}
/// How long a RAM-booted open session waits for its first remote login (powerd's `reached`) before it stops
/// feeding and the timer resets the machine to the m1n1 gate: a test boot nobody can reach doesn't strand hallow.
const REACH_NS: u64 = 180_000_000_000;
/// After that, the longest it goes without remote traffic (an SSH login or bytes from one; unixd reports it at most
/// once a minute) before it does the same: a link that dies after the first login doesn't strand it either.
const SILENCE_NS: u64 = 600_000_000_000;
#[derive(PartialEq)]
enum Note {
    None,
    Ending,
    Reached,
}
/// What powerd said on `ending`: `reached` when a remote login first reached the session; anything else (`ending`)
/// is the session's end.
fn note(ending: Option<Handle>) -> Note {
    let mut bytes = [0u8; 8];
    match ending.map(|channel| sys::channel_read(channel, &mut bytes, &mut [], 0)) {
        Some(Ok((n, 0))) if bytes[..n] == *b"reached" => Note::Reached,
        Some(Ok((_, 0))) => Note::Ending,
        _ => Note::None,
    }
}
fn ending_now(ending: Option<Handle>) -> bool {
    note(ending) == Note::Ending
}
/// Feeds until `deadline`, init's stop request or powerd's session end, or the reach deadline (`reach`, cleared
/// when powerd says a remote login reached the session).
fn feed_until(at: u64, hz: u64, wake: Handle, deadline: u64, service: &dross_rt::service::Service, ending: Option<Handle>,
              reach: &mut Option<u64>, reached: &mut bool) -> Fed {
    while sys::clock() < deadline {
        if service.stop_requested() {
            return Fed::Stop;
        }
        match note(ending) {
            Note::Ending => return Fed::Ending,
            Note::Reached if reach.is_some() => {
                if !*reached {
                    println!("watchdog: a remote login reached this session");
                    *reached = true;
                }
                *reach = Some(sys::clock().saturating_add(SILENCE_NS));
            }
            _ => {}
        }
        if reach.is_some_and(|at| sys::clock() >= at) {
            return Fed::Unreached;
        }
        assert_eq!(io::read32(at + 0x1c), 4, "primary watchdog policy changed");
        assert_eq!(
            io::read32(at + 0x14),
            hz as u32 * 60,
            "primary watchdog timeout changed"
        );
        io::write32(at + 0x10, 0);
        io::device_fence();
        let _ = sys::notify_wait(wake, sys::after_ms(1000).min(deadline).min(reach.unwrap_or(u64::MAX)));
    }
    Fed::Deadline
}
/// Leaves the session's state for the next run and ends this one.
fn hand_over(service: &dross_rt::service::Service, deadline: u64, ended: bool) -> i32 {
    let mut handoff = dross_rt::service::Writer::default();
    handoff.u64(deadline).u64(ended as u64);
    let _ = service.stopped(&handoff.bytes, &[]);
    println!("watchdog: stopping for a restart; the session continues");
    0
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple watchdog bootstrap");
    let mut service = dross_rt::service::Service::from(&b);
    // A previous run's session: its deadline and whether it already asked init to end.
    let previous = service.handoff().and_then(|h| {
        let mut r = dross_rt::service::Reader::new(&h);
        Some((r.u64()?, r.u64()? != 0))
    });
    let seconds = b.value_u64("seconds").expect("watchdog session lifetime");
    // u64::MAX is an open-ended session: fed until powerd ends it. A hang still stops the feeding, and the timer resets.
    let open = seconds == u64::MAX;
    assert!(seconds <= 86400 || open, "watchdog lifetime");
    let done = b.handle("done").expect("init session completion channel");
    let wake = sys::notify_create().unwrap();
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 1);
    }
    let ending = b.handle("ending");
    if let Some(channel) = ending {
        let _ = sys::channel_bind(channel, wake, 2);
    }
    let hz = b.value_u64("hz").unwrap();
    let base = b.value_u64("base").unwrap();
    assert!(
        hz == 24_000_000 && base == 0x23d2b0000,
        "T8112 watchdog identity"
    );
    let memory = sys::mem_physical(b.handle("resource/mmio").unwrap(), base, 4096)
        .expect("primary watchdog authority");
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    // A confirmed trial carries on below as any installed start; a restart then hands over "confirmed".
    let mut confirmed = None;
    if seconds == 0 && b.value("slot") == Some("trial") {
        match trial(&b, at, hz, wake, &service, previous) {
            Ok(deadline) => confirmed = Some(deadline),
            Err(code) => return code,
        }
    }
    if seconds == 0 {
        // Keep init's completion endpoint open while the unchanged loader watchdog bounds the short probe.
        loop {
            let _ = sys::notify_wait(wake, dross_rt::FOREVER);
            if service.stop_requested() {
                return confirmed.map_or(0, |deadline| hand_trial(&service, deadline, true));
            }
            if ending_now(ending) && io::read32(at + 0x1c) != 4 {
                // Nobody armed the timer on this start: arm it, so a session end that hangs resets in 60 s.
                io::write32(at + 0x10, 0);
                io::write32(at + 0x14, hz as u32 * 60);
                io::write32(at + 0x1c, 4);
                io::device_fence();
                println!("watchdog: session ending; recovery timer armed for 60 s");
            }
        }
    }
    let (deadline, ended) = match previous {
        Some(state) => {
            println!("watchdog: continuing the session after a restart");
            state
        }
        None => {
            if open {
                println!("watchdog: open-ended session, 60-second recovery timer");
            } else {
                println!("watchdog: interactive session for {seconds} seconds, 60-second recovery timer");
            }
            (if open { u64::MAX } else { sys::after_ms(seconds * 1000) }, false)
        }
    };
    // A fresh open session is a RAM-booted test session: it must be reached remotely (an SSH login) in REACH_NS.
    // A restarted run was shipped over SSH, so it was reached.
    let mut reach = (open && previous.is_none() && ending.is_some()).then(|| sys::clock().saturating_add(REACH_NS));
    let mut reached = false;
    if !ended {
        match feed_until(at, hz, wake, deadline, &service, ending, &mut reach, &mut reached) {
            Fed::Stop => return hand_over(&service, deadline, false),
            Fed::Ending => println!("watchdog: powerd is ending the session; feeding 45 s more"),
            Fed::Unreached => {
                if reached {
                    println!("watchdog: no remote traffic for 600 s; the recovery timer resets this session to the gate");
                } else {
                    println!("watchdog: no remote login reached this session in 180 s; the recovery timer resets it to the gate");
                }
                let now = sys::clock();
                loop {
                    let _ = sys::notify_wait(wake, dross_rt::FOREVER);
                    if service.stop_requested() {
                        return hand_over(&service, now, true);
                    }
                }
            }
            Fed::Deadline => {
                println!("watchdog: session ended; requesting clean shutdown");
                sys::channel_write(done, b"done", &[]).expect("init shutdown request");
            }
        }
    }
    // Allow normal application/FS drain and the kernel's 30-second result hold. A stuck shutdown still resets.
    // A restart in this phase keeps the drain's end, so restarts can't extend it.
    let drain = if ended { deadline } else { sys::after_ms(45_000) };
    if let Fed::Stop = feed_until(at, hz, wake, drain, &service, None, &mut None, &mut false) {
        return hand_over(&service, drain, true);
    }
    println!("watchdog: the session did not end in 45 s; the recovery timer resets the machine");
    // Stay, without feeding: under a `service` line an exit would be restarted, and the new run would feed again.
    loop {
        let _ = sys::notify_wait(wake, dross_rt::FOREVER);
        if service.stop_requested() {
            return hand_over(&service, drain, true);
        }
    }
}
