// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU-ONLY: launches byte-exact production init as a child with synthetic Apple
//! metadata. No Apple MMIO/DMA is granted. A separately labelled SMC model
//! replaces module/apple-smc; init, powerd and their handlers are unmodified.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use apple_smc::restart::{Action, Command, Completion, Fault, Source};
use dross_abi::vm;
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    sys,
};
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn park() -> ! {
    loop {
        sleep(1000);
    }
}
fn send(h: Handle, b: &[u8]) {
    sys::channel_write(h, b, &[]).unwrap();
}
fn receive(h: Handle, ms: u64) -> Vec<u8> {
    let mut b = [0; 128];
    let (n, h) = sys::channel_read(h, &mut b, &mut [], sys::after_ms(ms)).unwrap();
    assert_eq!(h, 0);
    b[..n].into()
}
fn text(h: Handle) -> String {
    let n = sys::mem_size(h).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ).unwrap();
    let b = unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) };
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8(b[..end].into()).unwrap()
}
fn memory(s: &str) -> Handle {
    let n = (s.len() as u64).next_multiple_of(4096).max(4096);
    let h = sys::mem_create(n, 0).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ | vm::WRITE).unwrap();
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), at as *mut u8, s.len());
    }
    sys::vm_unmap(at, n).unwrap();
    h
}
struct Model {
    report: Handle,
    count: usize,
    deadline: Option<u64>,
}
impl Source for Model {
    // These fixtures model the SMC alone; the PMU step has nothing to record.
    fn pmu(&mut self, _: bool, _: u64) -> Result<(), apple_smc::restart::Fault> {
        Ok(())
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
        assert!(sys::clock() < deadline);
        if let Some(old) = self.deadline {
            assert_eq!(old, deadline);
        }
        self.deadline = Some(deadline);
        let (expected, marker, payload) = match self.count {
            0 => (Action::Metadata, b'M', None),
            1 => (Action::Warning, b'W', Some(*b"tser")),
            2 => (Action::Restart, b'R', Some(*b"arhp")),
            _ => panic!("replayed model command"),
        };
        assert_eq!(command.action(), expected);
        assert_eq!(command.payload(), payload);
        self.count += 1;
        send(self.report, &[marker]);
        Ok(if expected == Action::Metadata {
            Completion::Metadata([4, b'c', b'h', b'8', b'*', 0x40])
        } else {
            Completion::Written
        })
    }
}
fn model(b: Bootstrap) -> i32 {
    // These names satisfy init's fixed launch roles; mailbox is an ordinary
    // reporting Channel, sram/gpio are inert Notify objects, never resources.
    let report = b.handle("mailbox").unwrap();
    let scenario = receive(report, 2000);
    let scenario = core::str::from_utf8(&scenario).unwrap();
    send(report, b"S");
    let ready = b.handle("ready").unwrap();
    if scenario == "readiness-eof" {
        sys::close(ready).unwrap();
    } else if scenario != "readiness-timeout" {
        send(ready, b"ready");
    }
    if scenario == "dead-smc" {
        dross_rt::println!("init CPU: model SMC early exit");
        return 7;
    }
    let mut service = apple_smc::restart::Service::new(b.handle("restart").unwrap()).unwrap();
    let mut model = Model {
        report,
        count: 0,
        deadline: None,
    };
    loop {
        service.step(&mut model);
        if service.consumed() {
            dross_rt::println!(
                "init CPU: fixed MODEL SMC retained after {} commands",
                model.count
            );
            park();
        }
        sleep(1);
    }
}
// Actual requester executable with a channel peer that never replies. This
// checks IPC silence independently of init's conservative inventory refusal.
fn requester_spy(b: &Bootstrap, system: Handle, control: bool, case: &str) -> ! {
    let (peer, client) = sys::channel_create().unwrap();
    let mut seed = Builder::default().handle("control", client);
    if control { seed = seed.value("qualification-mode", "no-request-control"); }
    let child = bootstrap::spawn(b.handle("module/requester").unwrap(), "actual-requester", seed, u64::MAX).unwrap();
    let until = sys::after_ms(2700);
    let mut messages = 0;
    while sys::clock() < until {
        let mut bytes = [0; powerd::restart::REQUEST_BYTES];
        match sys::channel_read(peer, &mut bytes, &mut [], sys::after_ms(20).min(until)) {
            Ok((n, 0)) => {
                assert!(!control, "no-request control published restart IPC");
                assert_eq!(messages, 0, "requester replayed");
                let request = powerd::restart::Request::decode(&bytes[..n], 0, powerd::restart::Route::Control, sys::clock()).unwrap();
                assert_eq!(request.epoch, 1);
                messages += 1;
            },
            Err(Error::TimedOut | Error::ShouldWait) => {},
            other => panic!("requester control peer lost or unexpected IPC: {other:?}"),
        }
        assert_eq!(sys::process_wait(child, 0), Err(Error::TimedOut), "requester must remain alive");
    }
    assert_eq!(messages, usize::from(!control));
    assert!(matches!(sys::channel_read(peer, &mut [0; 32], &mut [], 0), Err(Error::TimedOut | Error::ShouldWait)), "control connection must remain open and empty");
    dross_rt::println!("init CPU: {case} PASS; actual requester retained; control IPC messages={messages}; peer open; no synthesized reply");
    sys::log_written();
    sys::system_exit(system, 0)
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-smc") => return model(b),
        Some("powerd") => {
            // Only dead-power uses this substituted executable. The normal
            // case loads the exact immutable production powerd binary.
            send(b.handle("ready").unwrap(), b"ready");
            dross_rt::println!("init CPU: substituted powerd early exit");
            return 8;
        }
        Some("power-restartcheck") => {
            dross_rt::println!("init CPU: substituted control peer early exit");
            return 9;
        }
        Some(_) => park(), // Explicit inert unsupported-owner fixture.
        None => {}
    }
    let case = text(b.handle("module/case").unwrap());
    let case = case.trim();
    dross_rt::println!("init CPU: begin {case}; synthetic metadata/model only");
    let system = b.handle("resource/system").unwrap();
    if case == "requester-positive-spy" || case == "requester-no-request-spy" {
        requester_spy(&b, system, case == "requester-no-request-spy", case);
    }
    let init = b.handle("module/production-init").unwrap();
    if case == "ordinary-exit" {
        let seed = Builder::default()
            .handle(
                "resource/system",
                sys::dup(system, dross_abi::rights::ALL).unwrap(),
            )
            .handle("module/init.conf", memory("reboot\n"));
        dross_rt::println!("init CPU: ordinary graph expects production System.exit");
        bootstrap::spawn(init, "production-init", seed, u64::MAX).unwrap();
        park();
    }
    let own = b.handle("module/model").unwrap();
    let (report, mailbox) = sys::channel_create().unwrap();
    send(report, case.as_bytes());
    let mut conf = String::from(
        "channel state\nchannel reset\nchannel ctl\nchannel smc-ready\nchannel power-ready\n\
        native apple-smc @cpu-mailbox=mailbox @cpu-sram=sram @cpu-gpio=gpio @state=power @reset=restart @smc-ready=ready %chip=33042 %board=apple,j413\n\
        wait smc-ready 80\n\
        native powerd @state=smc @reset=smc-restart @ctl=transition @power-ready=ready\n\
        wait power-ready 80\n\
        native power-restartcheck @ctl=control\n",
    );
    match case {
        "no-request-control" => conf = conf.replace("native power-restartcheck @ctl=control\n", "native power-restartcheck @ctl=control %qualification-mode=no-request-control\n"),
        "checked-exit" => conf.push_str("reboot\n"),
        "failed-require" => {
            conf = conf.replace("wait smc-ready 80", "require smc-ready 80 626164");
        }
        "unsupported-agx" => conf.push_str("native apple-agxd %mode=serve\n"),
        "unsupported-usb" => conf.push_str("native apple-usbd\n"),
        "unsupported-fsd" => conf.push_str("native fsd\n"),
        "extra-authority" => conf = conf.replace("@ctl=control", "@ctl=control @cpu-extra=extra"),
        "missing-power" => {}
        "positive" | "readiness-eof" | "readiness-timeout" | "dead-smc" | "dead-power"
        | "dead-control" => {}
        _ => panic!("unknown test case"),
    }
    dross_rt::println!("init CPU: config {case}:\n{conf}");
    let mut seed = Builder::default()
        .value("apple-smc-chip", "33042")
        .value("apple-smc-board", "apple,j413")
        .handle(
            "resource/system",
            sys::dup(system, dross_abi::rights::ALL).unwrap(),
        )
        .handle("module/init.conf", memory(&conf))
        .handle(
            "module/apple-smc",
            sys::dup(own, dross_abi::rights::ALL).unwrap(),
        )
        .handle(
            "module/power-restartcheck",
            sys::dup(
                if case == "dead-control" {
                    own
                } else {
                    b.handle("module/requester").unwrap()
                },
                dross_abi::rights::ALL,
            )
            .unwrap(),
        )
        .handle("cpu-mailbox", mailbox)
        .handle("cpu-sram", sys::notify_create().unwrap())
        .handle("cpu-gpio", sys::notify_create().unwrap());
    if case != "missing-power" {
        seed = seed.handle(
            "module/powerd",
            sys::dup(
                if case == "dead-power" {
                    own
                } else {
                    b.handle("module/powerd").unwrap()
                },
                dross_abi::rights::ALL,
            )
            .unwrap(),
        );
    }
    if case == "extra-authority" {
        seed = seed.handle("cpu-extra", sys::notify_create().unwrap());
    }
    for name in ["apple-agxd", "apple-usbd", "fsd"] {
        seed = seed.handle(
            &format!("module/{name}"),
            sys::dup(own, dross_abi::rights::ALL).unwrap(),
        );
    }
    let child = bootstrap::spawn(init, "production-init", seed, u64::MAX).unwrap();
    assert_eq!(receive(report, 2000), b"S");
    // Cover the requester's entire 2 s window and init's finite ready waits.
    // Root has the only observer endpoint, not a participant's stop authority.
    let until = sys::after_ms(2700);
    let mut ledger = Vec::new();
    while sys::clock() < until {
        let mut bytes = [0; 8];
        match sys::channel_read(report, &mut bytes, &mut [], sys::after_ms(20).min(until)) {
            Ok((n, 0)) => ledger.extend_from_slice(&bytes[..n]),
            Err(Error::TimedOut | Error::ShouldWait | Error::PeerClosed) => sleep(1),
            other => panic!("observer read {other:?}"),
        }
    }
    assert_eq!(
        sys::process_wait(child, 0),
        Err(Error::TimedOut),
        "production init must retain/park"
    );
    if case == "positive" {
        assert_eq!(ledger, b"MWR");
    } else {
        assert!(
            ledger.is_empty(),
            "rejected graph issued model SMC commands: {ledger:?}"
        );
    }
    dross_rt::println!(
        "init CPU: {case} PASS; actual init retained; model ledger={ledger:?}; no child System.exit"
    );
    // QEMU-only cleanup after the observation verdict. A prematurely exiting
    // production init would terminate the guest before the PASS marker.
    // Qualification kernels inhibit cleanup before the ordinary log flush.
    sys::log_written();
    sys::system_exit(system, 0)
}
