// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest only: the end-of-session power path through unmodified init and
//! powerd. This fixture stands in for the SMC owner (the production
//! `restart::Service` over a model command source, plus an events route) and
//! for the launcher's power menu, and a suspend participant. Cases: `menu-restart`,
//! `menu-off`, `button`, `lid` (close, open, then the button powers off) and
//! `lid-button` (close, a press resumes and its release is ignored, then the
//! menu restarts), `unix-poweroff` and `unix-reboot` (BusyBox's poweroff/reboot
//! in the real unixd, through powerd's `power-menu/unix`), and `stuck-end` (the menu restarts, but init's
//! session end never finishes: powerd restarts through the SMC after its 60 s bound). `unix-reboot-disk` is
//! `unix-reboot` with a writable fsd disk and a display owner that never proves its drain, as hallow's session has;
//! the model SMC cuts the power the moment it takes the restart, as the real one does, so the host can check the
//! disk was finished (clean, no journal to replay) before the platform restart.
//! The power button's dialog (powerd::platform::Prompt), with the launcher on `power-menu`: `button-dialog-off` and
//! `button-dialog-restart` (the launcher shows it and the user chooses), `button-dialog-cancel` (Cancel, then nothing
//! ends for longer than the answer bound, then the menu restarts) and `button-silent` (a launcher that never answers:
//! the button powers off after the bound). `button` has no launcher route, so it powers off at once.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use apple_smc::restart::{Action, Command, Completion, Fault, Source};
use dross_abi::vm;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    sys,
};
use powerd::platform::Event;
dross_rt::main!(main);

fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn park() -> ! {
    loop {
        sleep(1000);
    }
}
fn receive(h: Handle, ms: u64) -> Option<Vec<u8>> {
    let mut b = [0; 64];
    let (n, _) = sys::channel_read(h, &mut b, &mut [], sys::after_ms(ms)).ok()?;
    Some(b[..n].into())
}
fn text(h: Handle) -> String {
    let n = sys::mem_size(h).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ).unwrap();
    let b = unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) };
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8(b[..end].into()).unwrap()
}
fn memory(s: &str) -> Handle {
    let n = (s.len() as u64).next_multiple_of(4096);
    let h = sys::mem_create(n, 0).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ | vm::WRITE).unwrap();
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), at as *mut u8, s.len()) };
    sys::vm_unmap(at, n).unwrap();
    h
}

struct Model {
    report: Handle,
}
impl Source for Model {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn pmu(&mut self, power_off: bool, _: u64) -> Result<(), Fault> {
        sys::channel_write(self.report, if power_off { b"F" } else { b"P" }, &[]).unwrap();
        Ok(())
    }
    fn transaction(&mut self, command: Command, _: u64) -> Result<Completion, Fault> {
        let marker = match command.action() {
            Action::Metadata => b'M',
            Action::Warning => b'W',
            Action::Restart => b'R',
            Action::OffWarning => b'w',
            Action::Off => b'O',
        };
        sys::channel_write(self.report, &[marker], &[]).unwrap();
        Ok(if command.action() == Action::Metadata {
            Completion::Metadata([4, b'u', b'i', b'3', b'2', 0x40])
        } else {
            Completion::Written
        })
    }
}

/// The SMC owner's routes: ready, a power-button press for `button`, then the
/// fixed sequence on `restart`.
fn smc(b: Bootstrap) -> i32 {
    let report = b.handle("report").unwrap();
    let case = receive(report, 2000).unwrap();
    sys::channel_write(b.handle("ready").unwrap(), b"ready", &[]).unwrap();
    let mut service = apple_smc::restart::Service::new(b.handle("restart").unwrap()).unwrap();
    let send = |e: Event| sys::channel_write(b.handle("events").unwrap(), &e.encode(), &[]).unwrap();
    let (press, release) = (Event::PowerButton { pressed: true }, Event::PowerButton { pressed: false });
    match &case[..] {
        b"button" | b"button-dialog-off" | b"button-dialog-restart" | b"button-dialog-cancel" | b"button-silent" => {
            sleep(300);
            send(press);
            send(release);
        }
        b"lid" => {
            sleep(300);
            send(Event::Lid { closed: true });
            sleep(500);
            send(Event::Lid { closed: false });
            sleep(300);
            send(press);
            send(release);
        }
        b"lid-button" => {
            sleep(300);
            send(Event::Lid { closed: true });
            sleep(500);
            send(press);
            send(release);
        }
        _ => {}
    }
    let mut model = Model { report };
    loop {
        service.step(&mut model);
        if service.consumed() {
            sys::channel_write(report, b".", &[]).unwrap();
            park();
        }
        sleep(1);
    }
}

/// The launcher's power menu: one choice.
fn launcher(b: Bootstrap) -> i32 {
    let menu = b.handle("power-menu").unwrap();
    let case = b.value("case").unwrap_or("");
    if let Some(dialog) = case.strip_prefix("button-") {
        // The power button's dialog: powerd asks, the stand-in shows it, then answers as the user would.
        if dialog == "silent" {
            park();
        }
        let asked = receive(menu, 5000);
        dross_rt::println!("session-power CPU: launcher heard {:?}", asked.as_deref().map(core::str::from_utf8));
        if asked.as_deref() != Some(powerd::platform::ASK) {
            park();
        }
        sys::channel_write(menu, powerd::platform::SHOWN, &[]).unwrap();
        sleep(500);
        let choice: &[u8] = match dialog {
            "dialog-restart" => b"rest",
            "dialog-cancel" => powerd::platform::CANCELLED,
            _ => b"poff",
        };
        sys::channel_write(menu, choice, &[]).unwrap();
        if dialog == "dialog-cancel" {
            // Longer than the answer bound: a cancelled dialog must end nothing. Then the menu restarts.
            sleep(powerd::platform::ANSWER_NS / 1_000_000 + 2000);
            dross_rt::println!("session-power CPU: launcher still running after Cancel; menu restarts");
            sys::channel_write(menu, b"rest", &[]).unwrap();
        }
        park()
    }
    let choice = match b.value("case") {
        Some("menu-restart" | "phone-restart" | "lid-button" | "stuck-end") => b"rest",
        _ => b"poff",
    };
    // After lid-button's events, so a release that wrongly ended the session would show.
    sleep(if b.value("case") == Some("lid-button") { 2000 } else { 300 });
    sys::channel_write(menu, choice, &[]).unwrap();
    park()
}

/// A suspend participant: reports Q or R for each request and acknowledges it.
fn participant(b: Bootstrap) -> i32 {
    let (channel, report) = (b.handle("power-participant").unwrap(), b.handle("report").unwrap());
    loop {
        let mut bytes = [0u8; 33];
        let Ok((n, h)) = sys::channel_read(channel, &mut bytes, &mut [], dross_rt::FOREVER) else { park() };
        let Some(r) = powerd::participant::Request::decode(&bytes[..n], h, sys::clock()) else { continue };
        let mark = if r.kind == powerd::participant::Kind::Quiesce { b"Q" } else { b"R" };
        sys::channel_write(report, mark, &[]).unwrap();
        let reply = powerd::participant::Reply { status: powerd::participant::Status::Done, epoch: r.epoch };
        sys::channel_write(channel, &reply.encode(), &[]).unwrap();
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-smc") => return smc(b),
        Some("launcher") => return launcher(b),
        Some("participant") => return participant(b),
        // A display owner that never answers its stop: the graphics drain waits its whole budget for it.
        Some("oscar-session") => park(),
        _ => {}
    }
    let case = text(b.handle("module/case").unwrap());
    let case = case.trim();
    let own = b.handle("module/fixture").unwrap();
    let (report, theirs) = sys::channel_create().unwrap();
    sys::channel_write(report, case.as_bytes(), &[]).unwrap();
    let (preport, theirs_p) = sys::channel_create().unwrap();
    let unix = case.starts_with("unix-");
    let disk = case == "unix-reboot-disk";
    let menu = if unix { " @unix-power=power-menu/unix" } else if matches!(case, "button" | "lid") { "" } else { " @powermenu=power-menu" };
    let launcher = if disk {
        // A file written and synced first, so the disk has a journal in use when the session ends.
        // init.conf has no quoting: the script is on the disk the host made (check-session-power.py).
        // A logd-like service writing to the disk, which exits when a write fails: once the disks are being
        // finished it must stay stopped, not restart into the unmount.
        String::from("native oscar-session @sessionshutdown=shutdown\nservice /bin/busybox %unix=1 sh /disk/logger.sh\n\
                      start /bin/busybox sh /disk/reboot.sh\n")
    } else if unix {
        alloc::format!("start /bin/busybox {}\n", if case == "unix-poweroff" { "poweroff" } else { "reboot" })
    } else if menu.is_empty() {
        String::new()
    } else {
        alloc::format!("native launcher{menu} %case={case}\n")
    };
    let lid = case.starts_with("lid");
    let (part_conf, part_route) = if lid {
        ("channel suspendwifi\nnative participant @suspendwifi=power-participant @preport=report\n", " @suspendwifi=participant/wifi")
    } else {
        ("", "")
    };
    // A session end that never finishes: init waits on a channel nobody writes.
    let (stuck_channel, stuck) = if case == "stuck-end" {
        ("channel stuck\n", "require stuck 90000 646f6e65\n")
    } else {
        ("", "")
    };
    let disk_conf = if disk {
        "channel disk\nchannel sessionshutdown\nmount root /disk\n\
         native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq \
         @resource/dma-physical=resource/dma @disk=disk %base=$virtio-base %count=$virtio-count %irq=$virtio-irq\n\
         native fsd @disk=block @root=service %writable=1\n"
    } else {
        ""
    };
    let conf = if case.starts_with("phone-") {
        alloc::format!(
            "channel usbdone\nchannel powermenu\nchannel powerready\n\
             service powerd @powermenu=power-menu @usbdone=session/kernel @powerready=ready %end-stop=1 %stop-ms=10000\n\
             require powerready 5000 7265616479\n{launcher}wait-session usbdone 5000\nreboot\n"
        )
    } else {
        alloc::format!(
            "{disk_conf}{stuck_channel}channel smcpower\nchannel smcsystem\nchannel smcevents\nchannel smcready\nchannel sessiondone\n\
             channel powersystem\nchannel powermenu\nchannel powerready\n\
             native apple-smc @report=report @smcpower=power @smcsystem=restart @smcevents=events @smcready=ready %chip=33042 %board=apple,j413\n\
             require smcready 5000 7265616479\n\
             {part_conf}\
             service powerd @smcpower=smc @smcsystem=smc-system @powersystem=system @smcevents=events @sessiondone=session{menu}{part_route} @powerready=ready\n\
             require powerready 5000 7265616479\n\
             {launcher}\
             require sessiondone 20000 646f6e65\n\
             {stuck}\
             reboot powersystem\n"
        )
    };
    dross_rt::println!("session-power CPU: {case}");
    let system = b.handle("resource/system").unwrap();
    let dup = |h| sys::dup(h, dross_abi::rights::ALL).unwrap();
    let seed = Builder::default()
        .value("apple-smc-chip", "33042")
        .value("apple-smc-board", "apple,j413")
        .handle("resource/system", dup(system))
        .handle("module/init.conf", memory(&conf))
        .handle("module/apple-smc", dup(own))
        .handle("module/launcher", dup(own))
        .handle("module/participant", dup(own))
        .handle("preport", theirs_p)
        .handle("module/powerd", dup(b.handle("module/powerd").unwrap()))
        .handle("report", theirs);
    let seed = if unix {
        seed.handle("module/unixd", dup(b.handle("module/unixd").unwrap()))
            .handle("module/rootfs.tar", dup(b.handle("module/rootfs.tar").unwrap()))
    } else {
        seed
    };
    let seed = if disk {
        let mut seed = seed
            .handle("module/virtiod", dup(b.handle("module/virtiod").unwrap()))
            .handle("module/fsd", dup(b.handle("module/fsd").unwrap()))
            .handle("module/oscar-session", dup(own));
        for name in ["resource/virtio", "resource/virtio-irq", "resource/dma-physical"] {
            seed = seed.handle(name, dup(b.handle(name).unwrap()));
        }
        for name in ["virtio-base", "virtio-count", "virtio-irq"] {
            seed = seed.value(name, b.value(name).unwrap());
        }
        seed
    } else {
        seed
    };
    bootstrap::spawn(b.handle("module/production-init").unwrap(), "production-init", seed, u64::MAX).unwrap();
    // The model's commands, in order, until it reports the sequence finished.
    let mut sequence = String::new();
    while let Some(bytes) = receive(report, if matches!(case, "stuck-end" | "unix-reboot-disk") { 75_000 } else { 10_000 }) {
        if bytes == b"." {
            if disk {
                // The SMC has taken the restart: the power goes now, whatever init was doing.
                let pass = sequence == "MWPR";
                dross_rt::println!("session-power CPU: {case} participant \"\" SMC sequence {sequence} {}",
                    if pass { "PASS" } else { "FAIL" });
                dross_rt::println!("session-power CPU: {case}: model SMC cuts the power");
                let _ = sys::raw(dross_abi::sys::SYSTEM_RESET, [system.0 as u64, 0, 0, 0, 0, 0]);
            }
            break;
        }
        sequence.push_str(core::str::from_utf8(&bytes).unwrap());
    }
    // Metadata, warning, PMU cells (F sets the shutdown flag), final command.
    let expected = if matches!(case, "menu-restart" | "lid-button" | "unix-reboot" | "unix-reboot-disk" | "stuck-end"
        | "button-dialog-restart" | "button-dialog-cancel") { "MWPR" } else { "MwFO" };
    let mut quiesce = String::new();
    while let Some(bytes) = receive(preport, 0) {
        quiesce.push_str(core::str::from_utf8(&bytes).unwrap());
    }
    let pass = sequence == expected && quiesce == if lid { "QR" } else { "" };
    dross_rt::println!(
        "session-power CPU: {case} participant {quiesce:?} SMC sequence {sequence} {}",
        if pass { "PASS" } else { "FAIL" }
    );
    park()
}
