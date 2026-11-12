// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest only: the end-of-session power path through unmodified init and
//! powerd. This fixture stands in for the SMC owner (the production
//! `restart::Service` over a model command source, plus an events route) and
//! for the launcher's power menu. Cases: `menu-restart`, `menu-off`, `button`.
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
    if case == b"button" {
        sleep(300);
        let events = b.handle("events").unwrap();
        sys::channel_write(events, &Event::Lid { closed: true }.encode(), &[]).unwrap();
        sys::channel_write(events, &Event::PowerButton { pressed: true }.encode(), &[]).unwrap();
        sys::channel_write(events, &Event::PowerButton { pressed: false }.encode(), &[]).unwrap();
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
    let choice = match b.value("case") {
        Some("menu-restart") => b"rest",
        _ => b"poff",
    };
    sleep(300);
    sys::channel_write(b.handle("power-menu").unwrap(), choice, &[]).unwrap();
    park()
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-smc") => return smc(b),
        Some("launcher") => return launcher(b),
        _ => {}
    }
    let case = text(b.handle("module/case").unwrap());
    let case = case.trim();
    let own = b.handle("module/fixture").unwrap();
    let (report, theirs) = sys::channel_create().unwrap();
    sys::channel_write(report, case.as_bytes(), &[]).unwrap();
    let menu = if case == "button" { "" } else { " @powermenu=power-menu" };
    let launcher = if case == "button" { String::new() } else { alloc::format!("native launcher{menu} %case={case}\n") };
    let conf = alloc::format!(
        "channel smcpower\nchannel smcsystem\nchannel smcevents\nchannel smcready\nchannel sessiondone\n\
         channel powersystem\nchannel powermenu\nchannel powerready\n\
         native apple-smc @report=report @smcpower=power @smcsystem=restart @smcevents=events @smcready=ready %chip=33042 %board=apple,j413\n\
         require smcready 5000 7265616479\n\
         native powerd @smcpower=smc @smcsystem=smc-system @powersystem=system @smcevents=events @sessiondone=session{menu} @powerready=ready\n\
         require powerready 5000 7265616479\n\
         {launcher}\
         require sessiondone 20000 646f6e65\n\
         reboot powersystem\n"
    );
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
        .handle("module/powerd", dup(b.handle("module/powerd").unwrap()))
        .handle("report", theirs);
    bootstrap::spawn(b.handle("module/production-init").unwrap(), "production-init", seed, u64::MAX).unwrap();
    // The model's commands, in order, until it reports the sequence finished.
    let mut sequence = String::new();
    while let Some(bytes) = receive(report, 10_000) {
        if bytes == b"." {
            break;
        }
        sequence.push_str(core::str::from_utf8(&bytes).unwrap());
    }
    // Metadata, warning, PMU cells (F sets the shutdown flag), final command.
    let expected = if case == "menu-restart" { "MWPR" } else { "MwFO" };
    dross_rt::println!(
        "session-power CPU: {case} SMC sequence {sequence} {}",
        if sequence == expected { "PASS" } else { "FAIL" }
    );
    park()
}
