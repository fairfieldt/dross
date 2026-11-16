// SPDX-License-Identifier: GPL-2.0-or-later
//! One SMC state source, independent broker status sessions and a separate
//! supervisor control channel. No raw hardware or sleep capability is present.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println, sys,
};
use powerd::{apple::StateSource, events::Input, provider::Provider, service::Service, source::Source, suspend::Participants as _};

/// Suspend participants: bootstrap channels named `participant/NAME`, in launch order.
struct Participants(alloc::vec::Vec<Handle>);
impl powerd::suspend::Participants for Participants {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn call(&mut self, index: usize, request: powerd::participant::Request) -> Option<powerd::participant::Reply> {
        let channel = self.0[index];
        sys::channel_write(channel, &request.encode(), &[]).ok()?;
        let mut bytes = [0u8; powerd::participant::BYTES + 1];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, h) = sys::channel_read(channel, &mut bytes, &mut handles, request.deadline).ok()?;
        for handle in &handles[..h] {
            let _ = sys::close(*handle);
        }
        powerd::participant::Reply::decode(&bytes[..n], h, request)
    }
}
dross_rt::main!(main);

fn take(b: &mut Bootstrap, name: &str) -> Option<OwnedHandle> {
    let index = b.handles.iter().position(|(n, _)| n == name)?;
    let (_, handle) = b.handles.remove(index);
    // SAFETY: entry transferred these unique bootstrap slots to this process.
    Some(unsafe { OwnedHandle::from_raw(handle) })
}
fn main(boot: Handle) -> i32 {
    let mut b = Bootstrap::read(boot).expect("power bootstrap");
    // Under an init `service` line, a stop request ends this run and init starts the next with the same grants.
    let supervision = dross_rt::service::Service::from(&b);
    // The battery: the SMC owner's readings (hallow), or the PMIC's through its read-only grants (the phones); a
    // machine with neither (a Mac Pro) reports none.
    let (mut source, read_from): (alloc::boxed::Box<dyn Source>, &str) = match (b.handle("smc"), powerd::qcom::Pmic::from_bootstrap(&b)) {
        (Some(smc), _) => (alloc::boxed::Box::new(StateSource::new(smc)), "battery from the SMC owner"),
        (None, Some(pmic)) => (alloc::boxed::Box::new(powerd::qcom::PmicSource::new(pmic)), "battery from the PMI8998"),
        (None, None) => {
            let mut none = StateSource::new(Handle(0));
            none.retire();
            (alloc::boxed::Box::new(none), "no battery state")
        }
    };
    let mut service = Service::new();
    // With nothing pending, the loop waits here for a message or its next battery query.
    let wake = sys::notify_create().expect("power wake");
    service.set_wake(wake);
    // The generation clients see on each battery reading: powerd's own, rising across restarts of the SMC owner
    // (whose sampler counts from 0 again) and of powerd, since clients refuse a reading older than the last.
    let mut served_generation = 0u64;
    // The display's turn-off times a previous run had (the settings service sets them), and whether its readings
    // showed a battery.
    let mut resumed_times = None;
    let mut has_battery = None;
    // A previous run's clients: their connections and outstanding requests, so a restart doesn't drop them.
    let mut supervision = supervision;
    if let Some(handoff) = supervision.handoff() {
        let mut r = dross_rt::service::Reader::new(&handoff);
        let words = r.u64().and_then(|n| (0..n * 6).map(|_| r.u64()).collect::<Option<alloc::vec::Vec<u64>>>());
        // A handoff from a build without it ends here; its clients' watches may then be refused once.
        if let Some(revision) = r.u64() {
            service.resume_revision(revision);
        }
        if let Some(generation) = r.u64() {
            served_generation = generation;
        }
        use powerd::display_idle::Times;
        if let (Some(battery), Some(charger), Some(seen)) = (r.u64(), r.u64(), r.u64()) {
            let word = |w: u64| u32::try_from(w).ok().and_then(Times::from_word);
            if let (Some(battery), Some(charger)) = (word(battery), word(charger)) {
                resumed_times = Some(Times { battery, charger });
            }
            has_battery = match seen { 1 => Some(false), 2 => Some(true), _ => None };
        }
        let handles: alloc::vec::Vec<_> = core::iter::from_fn(|| r.handle()).collect();
        match words {
            Some(words) => match service.resume(&words, &handles) {
                (taken, None) => println!("powerd: took over {taken} client connections from the previous run"),
                (taken, Some(error)) => println!(
                    "powerd: took over {taken} of {} client connections from the previous run; one refused {error:?}",
                    handles.len()
                ),
            },
            None => println!("powerd: the previous run's handoff didn't read; clients reconnect"),
        }
    }
    // A complete, private bootstrap route is the only terminal authority. OPWR
    // status/control/Directory requests cannot obtain or select these handles.
    let mut restart = match (
        b.handle("transition"),
        b.handle("supervisor"),
        b.handle("smc-restart"),
    ) {
        (None, None, None) => None,
        (Some(control), Some(inventory), Some(smc)) => Some(
            powerd::restart::Service::new(control, inventory, smc)
                .expect("private terminal routes"),
        ),
        _ => {
            println!("powerd: incomplete terminal authority; custody retained");
            loop {
                dross_rt::thread::sleep(Duration::from_secs(1));
            }
        }
    };
    let mut retained = match (
        b.handle("terminal-control"),
        b.handle("retained-supervisor"),
        b.handle("sealed-smc-restart"),
    ) {
        (None, None, None) => None,
        (Some(control), Some(supervisor), Some(smc)) => Some(
            powerd::retained::Service::with_restart(control, supervisor, smc)
                .expect("private sealed restart route"),
        ),
        (Some(control), Some(supervisor), None) => Some(
            powerd::retained::Service::new(control, supervisor).expect("private retained routes"),
        ),
        _ => loop {
            dross_rt::thread::sleep(Duration::from_secs(1));
        },
    };
    // End-of-session restart/power-off: init's private request, the platform owner's private route. `system/initctl`
    // is init's control thread, for a root shell's `initctl reset` (powerd::system).
    // Without a platform owner's route, a System grant (`system-reset`) has the kernel do it (x86 today).
    let platform = b.handle("smc-system").map(Ok).or_else(|| b.handle("system-reset").map(Err));
    let mut system = match (b.handle("system"), b.handle("system/initctl"), platform) {
        (None, None, None) => None,
        (control, forced, Some(platform)) if control.is_some() || forced.is_some() => {
            for channel in control.iter().chain(forced.iter()) {
                sys::channel_bind(*channel, wake, 1).expect("system wake");
            }
            Some(match platform {
                Ok(smc) => powerd::system::Service::new(control, forced, smc),
                Err(system) => powerd::system::Service::with_kernel(control, forced, system),
            }.expect("private system routes"))
        }
        _ => {
            println!("powerd: incomplete system power route; restart and power-off unavailable");
            None
        }
    };
    // Power button and lid from the platform owner; a press ends the session
    // through init's `require` on the `session` channel, once.
    let events = b.handle("events");
    let mut session = b.handle("session");
    // The watchdog, told when the session ends, so a session end that hangs still resets the machine.
    let watchdog = b.handle("watchdog");
    let ending = move || {
        if let Some(channel) = watchdog {
            let _ = sys::channel_write(channel, b"ending", &[]);
        }
    };
    // unixd's `here`: traffic from another machine (at most once a minute). The watchdog lets a test session nobody
    // reaches, or nobody has reached for 10 minutes, reset to the gate.
    let mut told_reached = false;
    let reached = move || {
        if let Some(channel) = watchdog {
            let _ = sys::channel_write(channel, b"reached", &[]);
        }
    };
    // The desktop's Restart and Shut Down: `rest` or `poff`, then the session ends.
    // The launcher's menu is `power-menu`; other requesters (unixd's reboot and poweroff) are `power-menu/NAME`.
    let menus: alloc::vec::Vec<Handle> = b.handles.iter()
        .filter(|(name, _)| name == "power-menu" || name.starts_with("power-menu/"))
        .map(|(_, h)| *h)
        .collect();
    // Restarts asked for by a device's owner, `restart/NAME`: the phones' USB console (dwc3d's `done`) when the host
    // on the cable asks, `done` or `fail` to restart, `bootloader` to restart into the bootloader.
    let restarts: alloc::vec::Vec<Handle> = b.handles.iter()
        .filter(|(name, _)| name.starts_with("restart/"))
        .map(|(_, h)| *h)
        .collect();
    let mut participants = Participants(
        b.handles.iter().filter(|(name, _)| name.starts_with("participant/")).map(|(_, h)| *h).collect(),
    );
    let mut suspend = powerd::suspend::Coordinator::new();
    // The display's idle policy: the window server's input reports (`activity`), and the display owner among the
    // participants (`participant/display`).
    let activity = b.handle("activity");
    let display = b.handles.iter().filter(|(name, _)| name.starts_with("participant/"))
        .position(|(name, _)| name == "participant/display");
    let mut display_idle = powerd::display_idle::Policy::new(sys::clock());
    if let Some(times) = resumed_times {
        display_idle.set_times(times);
    }
    // The settings service's channel for the turn-off times (display_idle::settings): it alone holds the other end.
    let display_settings = b.handle("display-settings");
    // After a display request failed: when to try again.
    let mut display_retry = 0;
    // `%lid-suspend=0`: closing the lid changes nothing (an image whose suspend hasn't been qualified on hardware).
    let lid_suspend = cfg!(feature = "lid-test") || b.value("lid-suspend") != Some("0");
    // A press that resumes is followed by its release, which must not end the session.
    let mut swallow_release = false;
    for channel in events.into_iter().chain(menus.iter().copied()).chain(restarts.iter().copied())
        .chain(supervision.stop_channel()).chain(activity)
        .chain(display_settings) {
        sys::channel_bind(channel, wake, 1).expect("event wake");
    }
    if restart.is_some() && retained.is_some() {
        loop {
            dross_rt::thread::sleep(Duration::from_secs(1));
        }
    }
    if let Some(lid) = take(&mut b, "lid") {
        service
            .set_lid_source(lid)
            .expect("private fixed lid source");
    }
    if let Some(status) = take(&mut b, "status") {
        service.add_status(status).expect("power status channel");
    }
    if let Some(control) = take(&mut b, "control") {
        service
            .add_control(control)
            .expect("private power control channel");
    }
    let mut provider = take(&mut b, "services/broker-admin").map(|admin| {
        Provider::register(admin, Deadline::from_now(Duration::from_secs(2)), supervision.start() > 1)
            .expect("power registration")
    });
    assert!(
        provider.is_some() || service.count() != 0 || restart.is_some() || retained.is_some() || system.is_some()
            || events.is_some() || !menus.is_empty() || !restarts.is_empty(),
        "power endpoint required"
    );
    if let Some(provider) = &provider {
        provider.bind(wake).expect("provider wake");
    }
    let mut snapshot: Option<powerd::battery::Snapshot> = None;
    // The SMC owner's generation of the last reading taken, to tell a new batch from a repeated one.
    let mut source_generation = None;
    // Charger, charging state and percentage, logged when they change.
    let mut reported = None;
    let mut query_at = 0;
    println!("powerd: {read_from}; suspend unsupported");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).expect("power ready");
    }
    loop {
        // A terminal restart or power-off already handed to the SMC keeps this run (and its custody) to the end.
        if supervision.stop_requested() && !system.as_ref().is_some_and(|s| s.taken()) {
            if suspend.state() == powerd::suspend::State::Suspended {
                suspend.resume(&mut participants, 4_000_000_000);
            }
            let mut words = [0u64; 6 * powerd::service::MAX_SESSIONS];
            let mut handles = [Handle(0); powerd::service::MAX_SESSIONS];
            let n = service.handoff(&mut words, &mut handles);
            let mut w = dross_rt::service::Writer::default();
            w.u64(n as u64);
            for &word in &words[..n * 6] {
                w.u64(word);
            }
            w.u64(service.revision());
            w.u64(served_generation);
            let times = display_idle.times();
            use powerd::display_idle::Times;
            w.u64(Times::word(times.battery) as u64).u64(Times::word(times.charger) as u64);
            w.u64(match has_battery { None => 0, Some(false) => 1, Some(true) => 2 });
            for &handle in &handles[..n] {
                w.handle(handle);
            }
            match supervision.stopped(&w.bytes, &w.handles) {
                Ok(()) => println!("powerd: stopping for a restart; {} client connections handed over", w.handles.len()),
                Err(error) => println!("powerd: stopping for a restart; handoff refused {error:?}, clients reconnect"),
            }
            return 0;
        }
        if let Some(retained) = &mut retained {
            retained.step();
            if retained.consumed() {
                loop {
                    dross_rt::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        if let Some(restart) = &mut restart {
            restart.step();
            if restart.consumed() {
                println!(
                    "powerd: terminal request consumed; no completion or sleep proof; custody retained"
                );
                loop {
                    dross_rt::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        if let Some(system) = &mut system {
            system.step();
            if system.taken() {
                // The SMC owner takes no further commands; nothing here can be reported again.
                loop {
                    dross_rt::thread::sleep(Duration::from_secs(1));
                }
            }
        }
        if let Some(channel) = events {
            let mut bytes = [0u8; powerd::platform::EVENT_BYTES + 1];
            while let Ok((n, 0)) = sys::channel_read(channel, &mut bytes, &mut [], 0) {
                let Some(event) = powerd::platform::Event::parse(&bytes[..n]) else { continue };
                println!("powerd: {event:?}");
                use powerd::suspend::Decision;
                const BUDGET_NS: u64 = 4_000_000_000;
                let decision = if !lid_suspend && matches!(event, powerd::platform::Event::Lid { .. }) {
                    Decision::Ignore
                } else {
                    powerd::suspend::decide(suspend.state(), event)
                };
                match decision {
                    Decision::Suspend => {
                        match suspend.suspend(&mut participants, BUDGET_NS) {
                            Ok(()) => println!("powerd: suspended {} participants", participants.0.len()),
                            Err(i) => {
                                println!("powerd: participant {i} refused; suspend aborted and resumed");
                                display_idle.resumed(sys::clock());
                            }
                        }
                        continue;
                    }
                    Decision::Resume => {
                        suspend.resume(&mut participants, BUDGET_NS);
                        display_idle.resumed(sys::clock());
                        swallow_release = event == powerd::platform::Event::PowerButton { pressed: true };
                        println!("powerd: resumed");
                        continue;
                    }
                    Decision::Ignore => continue,
                    Decision::Ordinary => {}
                }
                if core::mem::take(&mut swallow_release) && event == (powerd::platform::Event::PowerButton { pressed: false }) {
                    continue;
                }
                if powerd::platform::respond(event) == powerd::platform::Response::EndSession {
                    if let Some(end) = session.take() {
                        println!("powerd: power button ends the session");
                        if let Some(system) = &mut system {
                            system.choose(powerd::system::Action::PowerOff);
                        }
                        ending();
                        let _ = sys::channel_write(end, b"done", &[]);
                    }
                }
            }
        }
        for &channel in &menus {
            let mut bytes = [0u8; 5];
            while let Ok((4, 0)) = sys::channel_read(channel, &mut bytes, &mut [], 0) {
                let action = match &bytes[..4] {
                    b"rest" => powerd::system::Action::Restart,
                    b"poff" => powerd::system::Action::PowerOff,
                    // No reply: the requester reads replies only to `rest` and `poff`.
                    b"here" => {
                        if !core::mem::replace(&mut told_reached, true) {
                            println!("powerd: a remote login reached this session");
                        }
                        reached();
                        continue;
                    }
                    _ => continue,
                };
                // Without a platform route (the phones), init restarts the machine through the kernel once the
                // session has ended, so a Shut Down restarts it too.
                if let Some(end) = session.take() {
                    println!("powerd: {action:?} requested");
                    if let Some(system) = &mut system {
                        system.choose(action);
                    }
                    ending();
                    let _ = sys::channel_write(end, b"done", &[]);
                }
                // The session is ending (now or already): the requester need not end the run itself.
                let _ = sys::channel_write(channel, b"ok", &[]);
            }
        }
        for &channel in &restarts {
            let mut bytes = [0u8; 11];
            while let Ok((n, 0)) = sys::channel_read(channel, &mut bytes, &mut [], 0) {
                // init's `wait` on the session channel hears `bootloader` as a restart into the bootloader.
                let said: &[u8] = match &bytes[..n] {
                    b"done" | b"fail" => b"done",
                    b"bootloader" => b"bootloader",
                    _ => continue,
                };
                if let Some(end) = session.take() {
                    println!("powerd: a restart{} was asked for", if said == b"bootloader" { " into the bootloader" } else { "" });
                    if let Some(system) = &mut system {
                        system.choose(powerd::system::Action::Restart);
                    }
                    ending();
                    let _ = sys::channel_write(end, said, &[]);
                }
            }
        }
        let now = sys::clock();
        if let Some(channel) = display_settings {
            use powerd::display_idle::settings;
            let mut bytes = [0u8; settings::REQUEST_BYTES + 1];
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            while let Ok((n, h)) = sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                for handle in &handles[..h] {
                    let _ = sys::close(*handle);
                }
                let status = match settings::Request::decode(&bytes[..n], h) {
                    Some(settings::Request::Query) => 0,
                    Some(settings::Request::Set(times)) => {
                        if times != display_idle.times() {
                            println!("powerd: display off after {:?} s on battery, {:?} s on the charger", times.battery, times.charger);
                        }
                        display_idle.set_times(times);
                        0
                    }
                    None => settings::REFUSED,
                };
                let flags = match has_battery {
                    None if !source.lost() => settings::NOT_KNOWN,
                    Some(true) => settings::HAS_BATTERY,
                    _ => 0,
                };
                let _ = sys::channel_write(channel, &settings::reply(status, display_idle.times(), flags), &[]);
            }
        }
        if let (Some(index), true) = (display, suspend.state() != powerd::suspend::State::Suspended) {
            let mut used = false;
            let mut bytes = [0u8; 5];
            while let Some(Ok((n, 0))) = activity.map(|channel| sys::channel_read(channel, &mut bytes, &mut [], 0)) {
                used |= &bytes[..n] == b"used";
            }
            let on_battery = snapshot.is_some_and(|s| {
                s.valid & powerd::battery::ADAPTER_ONLINE != 0 && s.flags & powerd::battery::ADAPTER_ONLINE == 0
            });
            let wanted = if used { display_idle.input(now) } else { display_idle.due(now, on_battery) };
            if let Some(kind) = wanted.filter(|_| used || now >= display_retry) {
                let request = powerd::participant::Request { kind, epoch: now, deadline: now + 1_000_000_000 };
                match participants.call(index, request) {
                    Some(reply) if reply.status == powerd::participant::Status::Done => {
                        display_idle.done(kind);
                        println!("powerd: display {kind:?}");
                    }
                    reply => {
                        display_retry = sys::clock() + 5_000_000_000;
                        println!("powerd: display {kind:?} not done ({:?})", reply.map(|r| r.status));
                    }
                }
            }
        }
        if !source.lost() {
            match source.poll(now) {
                Ok(Some(value)) => {
                    use powerd::battery::*;
                    let shown = (value.flags & (ADAPTER_ONLINE | SYSTEM_CHARGING | CHARGER_PRESENT), value.capacity_percent);
                    if value.valid & (CAPACITY | CURRENT | ADAPTER_ONLINE) == CAPACITY | CURRENT | ADAPTER_ONLINE
                        && reported != Some(shown)
                    {
                        reported = Some(shown);
                        println!(
                            "powerd: battery {}% {} mV {} mA, adapter {}, {}",
                            value.capacity_percent, value.voltage_mv, value.current_ma,
                            if value.flags & ADAPTER_ONLINE != 0 { "online" } else { "offline" },
                            if value.flags & SYSTEM_CHARGING != 0 { "charging" } else { "not charging" },
                        );
                    }
                    // An SMC owner that just restarted answers before it has sampled: keep the last reading, which
                    // the cache shows as stale once it is older than battery::MAX_AGE_NS (15 s).
                    if value.valid != 0 {
                        has_battery = Some(has_battery == Some(true) || value.valid & powerd::battery::CAPACITY != 0);
                        let mut value = value;
                        if source_generation != Some(value.generation) {
                            source_generation = Some(value.generation);
                            served_generation += 1;
                        }
                        value.generation = served_generation;
                        snapshot = Some(value);
                    }
                    query_at = sys::after_ms(1000);
                }
                // A request the SMC owner didn't answer (it may be restarting): the next second's tries again.
                Err(_) => {}
                Ok(None) => {}
            }
            if !source.lost() && !source.pending() && now >= query_at {
                match source.begin(now, sys::after_ms(1000)) {
                    Ok(()) => {}
                    Err(Error::ShouldWait) => query_at = sys::after_ms(20),
                    Err(_) => query_at = sys::after_ms(1000),
                }
            }
        }
        if let Some(provider) = &mut provider {
            provider.step(&mut service, sys::clock());
        }
        service.step_source(if source.lost() {
            Input::Lost
        } else {
            snapshot.map_or(Input::Pending, Input::Snapshot)
        });
        if service.source_failed() {
            source.retire();
        }
        // Public/provider/SMC loss never implies driver quiescence or exit.
        let idle = restart.is_none()
            && retained.is_none()
            && service.idle()
            && provider.as_ref().is_none_or(|p| p.idle())
            && !source.pending();
        if idle {
            let _ = sys::notify_wait(wake, query_at.max(sys::after_ms(5)).min(sys::after_ms(1000)));
        } else {
            dross_rt::thread::sleep(Duration::from_millis(5));
        }
    }
}
