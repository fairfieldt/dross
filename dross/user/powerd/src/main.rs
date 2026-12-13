// SPDX-License-Identifier: GPL-2.0-or-later
//! Battery state from the SMC owner or the phone's read-only PMIC grants,
//! independent broker status sessions and a separate supervisor control channel.
#![no_std]
#![no_main]
extern crate alloc;
#[cfg(target_arch = "x86")]
mod vaio_s3;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println, sys,
};
use powerd::{
    apple::StateSource, events::Input, provider::Provider, qcom::{Pmic, PmicSource}, service::Service,
    source::Source, suspend::Participants as _,
};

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
// Its main thread reached at most 6.1 KiB of stack on the VAIO (the memory census, 2026-12-12): 64 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);

/// Sets the CPU's window when the policy wants another (cpu_performance.rs).
fn steer_cpu(
    resource: Option<Handle>,
    policy: &mut powerd::cpu_performance::Policy,
    logged: &mut powerd::cpu_performance::Logged,
    power: Option<powerd::cpu_performance::Power>,
    now: u64,
) {
    let (Some(resource), Some(window)) = (resource, policy.due(power, now)) else { return };
    let result = sys::set_cpu_performance(resource, window.low, window.high, window.preference);
    policy.done(window, result);
    if !logged.wanted(window, result) {
        return;
    }
    let (low, high, leaning) = window.describe();
    let reason = if window == powerd::cpu_performance::Window::INTERACTIVE {
        "in use".into()
    } else {
        power.map_or(alloc::string::String::from("power source not known"), |p| alloc::format!("on {p:?}"))
    };
    match (result, sys::cpu_performance()) {
        (Ok(()), Ok(s)) => println!("powerd: cpu window {low}-{high}% {leaning}, {reason}; {} MHz {} mV", s.mhz, s.millivolts),
        (result, state) => println!("powerd: cpu window {low}-{high}% {leaning}, {reason}: {result:?}; now {state:?}"),
    }
}

fn take(b: &mut Bootstrap, name: &str) -> Option<OwnedHandle> {
    let index = b.handles.iter().position(|(n, _)| n == name)?;
    let (_, handle) = b.handles.remove(index);
    // SAFETY: entry transferred these unique bootstrap slots to this process.
    Some(unsafe { OwnedHandle::from_raw(handle) })
}
fn main(boot: Handle) -> i32 {
    let mut b = Bootstrap::read(boot).expect("power bootstrap");
    #[cfg(target_arch = "x86_64")]
    if b.value("deck-s3-cycles").is_some() {
        let _ = sys::close(boot);
        return powerd::deck::qualify(&b);
    }
    // Under an init `service` line, a stop request ends this run and init starts the next with the same grants.
    let supervision = dross_rt::service::Service::from(&b);
    let (mut source, source_name): (alloc::boxed::Box<dyn Source>, &str) = if let Some(channel) = b.handle("smc") {
        (alloc::boxed::Box::new(StateSource::new(channel)), if cfg!(target_arch = "x86") { "read-only ACPI state" } else { "read-only Apple state" })
    } else if let Some(pmic) = Pmic::from_bootstrap(&b) {
        (alloc::boxed::Box::new(PmicSource::new(pmic)), "read-only PMI8998 state")
    } else {
        let mut none = StateSource::new(Handle(0));
        none.retire();
        (alloc::boxed::Box::new(none), "no battery state")
    };
    // The 6T's charge owner, when its image hands powerd both spmid's battery window and the pack gauge.
    let mut charging = powerd::fajita_charge::from_boot(&b);
    if charging.is_some() {
        println!("powerd: native charge owner over spmid and qcom-gauged");
    }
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
    // Power button and lid from the platform owner; a press opens the launcher's power dialog, or ends the session
    // through init's `require` on the `session` channel, once.
    let events = b.handle("events");
    let mut session = b.handle("session");
    // The watchdog, told when the session ends, so a session end that hangs still resets the machine.
    let watchdog = b.handle("watchdog");
    // The display owners (`session-end`, `session-end/NAME`), told how the session ends as it starts to, so the screen
    // says so through the drain (bootinfo::splash::Ending: `restart` or `off`).
    let session_ends: alloc::vec::Vec<Handle> = b.handles.iter()
        .filter(|(name, _)| name == "session-end" || name.starts_with("session-end/"))
        .map(|(_, h)| *h)
        .collect();
    let ending = |action: powerd::system::Action| {
        if let Some(channel) = watchdog {
            let _ = sys::channel_write(channel, b"ending", &[]);
        }
        let message: &[u8] = match action {
            powerd::system::Action::Restart => b"restart",
            powerd::system::Action::PowerOff => b"off",
        };
        for &channel in &session_ends {
            let _ = sys::channel_write(channel, message, &[]);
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
    // The launcher's own route also shows the power button's dialog (platform::Prompt): asked with `pwrb`, it answers
    // `show`, then `poff`, `rest` or `cncl`.
    let dialog = b.handle("power-menu");
    let mut prompt = powerd::platform::Prompt::new();
    // The button ends the session with power-off: no dialog to ask, or it didn't answer in time.
    let button_ends = |session: &mut Option<Handle>, system: &mut Option<powerd::system::Service>| {
        if let Some(end) = session.take() {
            println!("powerd: power button ends the session");
            if let Some(system) = system {
                system.choose(powerd::system::Action::PowerOff);
            }
            ending(powerd::system::Action::PowerOff);
            let _ = sys::channel_write(end, b"done", &[]);
        }
    };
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
    let lid_suspend = b.value("s3-profile").is_none() && (cfg!(feature = "lid-test") || b.value("lid-suspend") != Some("0"));
    #[cfg(target_arch="x86")]
    if let Some(ch)=b.handle("init-s3"){sys::channel_bind(ch,wake,1).expect("init S3 wake");}
    // A press that resumes is followed by its release, which must not end the session.
    let mut swallow_release = false;
    for channel in events.into_iter().chain(menus.iter().copied()).chain(supervision.stop_channel()).chain(activity)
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
            || events.is_some() || !menus.is_empty(),
        "power endpoint required"
    );
    if let Some(provider) = &provider {
        provider.bind(wake).expect("provider wake");
    }
    let mut snapshot: Option<powerd::battery::Snapshot> = None;
    // The source's generation of the last reading taken, to tell a new batch from a repeated one.
    let mut source_generation = None;
    // After a restart, an owner can still answer with the batch our previous run published.
    // Don't assign a new public generation to those same (overlapping) measurement times.
    let oldest_batch = if supervision.start() > 1 { sys::clock() } else { 0 };
    #[cfg(target_arch = "x86")]
    let mut report_at = 0;
    // Charger, charging state and percentage, logged when they change.
    let mut reported = None;
    let mut query_at = 0;
    if b.value("s3-profile").is_some() {
        println!("powerd: {source_name}; private init S3 route; requires live preflight");
    } else {
        println!("powerd: {source_name}; suspend unsupported");
    }
    // The CPU's performance window, held at the top while the machine is in use (`activity`) and otherwise by power
    // source (cpu_performance.rs), where the graph grants it.
    let cpu_performance = b.handle("cpu-performance");
    let mut cpu_policy = powerd::cpu_performance::Policy::new();
    let mut cpu_logged = powerd::cpu_performance::Logged::default();
    // Input the display's idle policy hasn't seen yet: it looks only while the machine isn't suspended.
    let mut display_used = false;
    if cpu_performance.is_some() {
        let state = sys::cpu_performance();
        cpu_policy.started(state);
        match state {
            Ok(s) => println!(
                "powerd: cpu {} MHz {} mV ({}%) in {}-{}% {}, {} speeds from {} to {} MHz",
                s.mhz, s.millivolts, s.percent, s.low, s.high, if s.performance { "performance" } else { "economy" },
                s.levels, s.lowest_mhz, s.highest_mhz
            ),
            Err(e) => println!("powerd: the CPU's speed isn't the kernel's to set here ({e:?})"),
        }
    }
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).expect("power ready");
    }
    loop {
        // A terminal restart or power-off already handed to the SMC keeps this run (and its custody) to the end.
        if supervision.stop_requested() && !system.as_ref().is_some_and(|s| s.taken()) {
            if let Some(owner) = &mut charging {
                owner.quiesce();
            }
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
        // The window server's reports first, and the CPU's window with them, before anything slower this turn: the
        // window server reports an input before it hands the input on, so this runs before the program it goes to.
        if let Some(channel) = activity {
            let mut bytes = [0u8; 5];
            let mut used = false;
            while let Ok((n, 0)) = sys::channel_read(channel, &mut bytes, &mut [], 0) {
                display_used |= &bytes[..n] == b"used";
                used |= matches!(&bytes[..n], b"used" | b"drew");
            }
            if used {
                let now = sys::clock();
                cpu_policy.used(now);
                let power = snapshot.as_ref().and_then(powerd::cpu_performance::Power::of);
                steer_cpu(cpu_performance, &mut cpu_policy, &mut cpu_logged, power, now);
            }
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
        #[cfg(target_arch="x86")]
        if let Some(ch)=b.handle("init-s3"){vaio_s3::step(&b,ch,session.is_some());}
        if let Some(channel) = events {
            let mut bytes = [0u8; powerd::platform::MAX_EVENT_BYTES + 1];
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
                if powerd::platform::respond(event) == powerd::platform::Response::EndSession && session.is_some() {
                    use powerd::platform::Step;
                    match prompt.released(sys::clock(), dialog.is_some()) {
                        Step::Ask => match dialog.map(|channel| sys::channel_write(channel, powerd::platform::ASK, &[])) {
                            Some(Ok(())) => println!("powerd: power button; the launcher is asked to show the power dialog"),
                            _ => {
                                prompt.ended();
                                button_ends(&mut session, &mut system);
                            }
                        },
                        Step::PowerOff => button_ends(&mut session, &mut system),
                        Step::Nothing => {}
                    }
                }
            }
        }
        for &channel in &menus {
            let mut bytes = [0u8; 5];
            while let Ok((4, 0)) = sys::channel_read(channel, &mut bytes, &mut [], 0) {
                if Some(channel) == dialog && prompt.heard(&bytes[..4]) {
                    println!("powerd: the power dialog is {}", if prompt.shown() { "showing" } else { "cancelled" });
                    continue;
                }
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
                let Some(system) = &mut system else { continue };
                prompt.ended();
                if let Some(end) = session.take() {
                    println!("powerd: {action:?} requested");
                    system.choose(action);
                    ending(action);
                    let _ = sys::channel_write(end, b"done", &[]);
                }
                // The session is ending (now or already): the requester need not end the run itself.
                let _ = sys::channel_write(channel, b"ok", &[]);
            }
        }
        let now = sys::clock();
        if prompt.due(now) == powerd::platform::Step::PowerOff {
            println!("powerd: the launcher didn't show the power dialog within {} ms", powerd::platform::ANSWER_NS / 1_000_000);
            button_ends(&mut session, &mut system);
        }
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
            let used = core::mem::take(&mut display_used);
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
                Ok(Some(value)) if value.started_ns < oldest_batch => {
                    query_at = sys::after_ms(1000);
                }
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
        // A hold's end, or a new power source.
        let power = snapshot.as_ref().and_then(powerd::cpu_performance::Power::of);
        steer_cpu(cpu_performance, &mut cpu_policy, &mut cpu_logged, power, sys::clock());
        if let Some(owner) = &mut charging {
            owner.poll();
        }
        if let Some(provider) = &mut provider {
            provider.step(&mut service, sys::clock());
        }
        service.step_source(if source.lost() {
            Input::Lost
        } else {
            snapshot.map_or(Input::Pending, Input::Snapshot)
        });
        // A steady pack may not generate any Notify for hours. One line per minute from the
        // consumer, after validation, lets the PC operator check freshness from an ordinary shell.
        #[cfg(target_arch = "x86")]
        if sys::clock() >= report_at && !source.lost() && !service.source_failed() {
            if let Some(s) = snapshot.filter(|s| s.usable(sys::clock())) {
                println!("powerd: ACPI sample {s:?}");
                report_at = sys::after_ms(60_000);
            }
        }
        if service.source_failed() {
            source.retire();
        }
        // Public/provider/SMC loss never implies driver quiescence or exit. Clients' watches (the tray keeps one
        // outstanding) end on a new observation, which only this loop's source turn makes, or at their own time:
        // the loop waits for those as for nothing pending, not in 5 ms turns (200 wakes a second at an idle desktop).
        let watches = if service.idle() { Some(u64::MAX) } else { service.watches_due() };
        let idle = restart.is_none()
            && retained.is_none()
            && watches.is_some()
            && provider.as_ref().is_none_or(|p| p.idle())
            && !source.pending();
        if idle {
            let charge_at = charging.as_ref().map_or(u64::MAX, |o| o.next_ms().saturating_mul(1_000_000));
            // Without a battery source (a graph with none, or one lost) there is no next query: `query_at` stays where
            // it was, 0 where there never was one, which made this a 5 ms turn (200 wakes a second on the VAIO's VM).
            let query_at = if source.lost() { u64::MAX } else { query_at };
            let until = query_at.min(charge_at).min(watches.unwrap_or(u64::MAX)).max(sys::after_ms(5)).min(sys::after_ms(1000));
            // The end of the CPU's hold, when the window goes back.
            let until = until.min(cpu_performance.and_then(|_| cpu_policy.deadline(sys::clock())).unwrap_or(u64::MAX));
            let _ = sys::notify_wait(wake, prompt.deadline().map_or(until, |deadline| until.min(deadline)));
        } else {
            dross_rt::thread::sleep(Duration::from_millis(5));
        }
    }
}
