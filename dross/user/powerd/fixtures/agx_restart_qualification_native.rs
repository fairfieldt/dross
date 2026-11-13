// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU ONLY: actual init/powerd/fixed client, actual AGX Endpoint/Broker with an
//! idle CPU backend, and actual SMC Service/Engine over a labelled Source model.
//! Channels/Notify replace all hardware. No application child, job or renderer.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use apple_smc::restart::{Action, Command, Completion, Fault, Source};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    owned::OwnedHandle,
    sys,
};
use powerd::retained::{self, Reply, Route, Status};
#[path = "../../apple-agxd/tests/broker_backend.rs"]
mod backend;
#[path = "../../apple-agxd/src/broker.rs"]
mod broker;
#[path = "../../apple-agxd/src/rpc.rs"]
mod rpc;
#[path = "../../apple-agxd/src/service.rs"]
mod service;
#[path = "../../apple-agxd/src/terminal_owner.rs"]
mod terminal_owner;
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn park() -> ! {
    loop {
        sleep(1000)
    }
}
fn send(h: Handle, b: &[u8]) {
    sys::channel_write(h, b, &[]).unwrap();
}
fn recv(h: Handle, ms: u64) -> Vec<u8> {
    let mut b = [0; 128];
    let (n, h) = sys::channel_read(h, &mut b, &mut [], sys::after_ms(ms)).unwrap();
    assert_eq!(h, 0);
    b[..n].into()
}
fn memory(s: &str) -> Handle {
    let n = (s.len() as u64).next_multiple_of(4096).max(4096);
    let h = sys::mem_create(n, 0).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ | vm::WRITE).unwrap();
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), at as *mut u8, s.len()) };
    sys::vm_unmap(at, n).unwrap();
    h
}
fn text(h: Handle) -> String {
    let n = sys::mem_size(h).unwrap();
    let at = sys::vm_map(h, 0, n, 0, vm::READ).unwrap();
    let b = unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) };
    String::from_utf8(b[..b.iter().position(|v| *v == 0).unwrap_or(b.len())].into()).unwrap()
}
struct Model<'a> {
    report: Handle,
    case: &'a str,
    count: usize,
    deadline: Option<u64>,
}
impl Source for Model<'_> {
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
            assert_eq!(old, deadline)
        }
        self.deadline = Some(deadline);
        let (action, marker, payload) = match self.count {
            0 => (Action::Metadata, b'M', None),
            1 => (Action::Warning, b'W', Some(*b"tser")),
            2 => (Action::Restart, b'R', Some(*b"arhp")),
            _ => panic!("SMC model replay"),
        };
        assert_eq!(command.action(), action);
        assert_eq!(command.payload(), payload);
        self.count += 1;
        send(self.report, &[marker]);
        if self.case == "smc-failure" {
            return Err(Fault::Firmware(1));
        }
        if self.case == "smc-late" {
            sleep(2200);
            return Err(Fault::Deadline);
        }
        Ok(if action == Action::Metadata {
            Completion::Metadata([4, b'c', b'h', b'8', b'*', 0x40])
        } else {
            Completion::Written
        })
    }
}
fn smc(b: Bootstrap) -> ! {
    let report = b.handle("mailbox").unwrap();
    let case = recv(report, 2000);
    let case = core::str::from_utf8(&case).unwrap();
    send(report, b"S");
    if case != "readiness-timeout" {
        send(b.handle("ready").unwrap(), b"ready");
    }
    let mut service = b
        .handle("restart")
        .map(|h| apple_smc::restart::Service::new(h).unwrap());
    let mut model = Model {
        report,
        case,
        count: 0,
        deadline: None,
    };
    loop {
        if let Some(service) = &mut service {
            service.step(&mut model);
            if service.consumed() {
                dross_rt::println!(
                    "AGX qualification CPU: fixed MODEL SMC retained after {} commands",
                    model.count
                );
                park();
            }
        }
        let mut bytes = [0; 128];
        match sys::channel_read(b.handle("power").unwrap(), &mut bytes, &mut [], 0) {
            Ok((n, 0)) => assert_ne!(&bytes[..n.min(4)], b"SRQ1"),
            Err(Error::TimedOut | Error::ShouldWait) => {}
            other => panic!("state source {other:?}"),
        };
        sleep(1);
    }
}
fn agx(mut b: Bootstrap) -> i32 {
    let report = b.handle("hardware").unwrap();
    let case = recv(report, 2000);
    let case = core::str::from_utf8(&case).unwrap();
    if case == "owner-death" {
        send(report, b"D");
        return 7;
    }
    let raw = b.handle("terminal-retained").unwrap();
    let mut endpoint = terminal_owner::Endpoint::from_boot(&mut b)
        .unwrap()
        .unwrap();
    let index = b.handles.iter().position(|(n, _)| n == "factory").unwrap();
    let (_, factory) = b.handles.swap_remove(index);
    // SAFETY: this CPU fixture owns the unique received factory slot. Actual
    // Native::adopt verifies Channel type/rights just as the production owner.
    let factory = broker::Native::adopt(unsafe { OwnedHandle::from_raw(factory) })
        .ok()
        .unwrap();
    let mut broker = broker::Broker::new(backend::Cpu::new(), broker::Native)
        .ok()
        .unwrap();
    broker.add_factory(factory).ok().unwrap();
    assert_eq!(broker.admitted(), 1);
    assert!(broker.backend_mut().pins.is_empty());
    send(report, b"A");
    if case == "owner-timeout" {
        park();
    }
    if case == "late-proof" {
        sleep(7400);
    }
    if matches!(case, "wrong-epoch" | "wrong-route") {
        let mut bytes = [0; 32];
        let (n, h) = sys::channel_read(raw, &mut bytes, &mut [], sys::after_ms(7500)).unwrap();
        let r = retained::decode(&bytes[..n], h, Route::Agx).unwrap();
        broker.terminal_seal(Some(r.epoch)).unwrap();
        send(
            raw,
            &Reply {
                epoch: if case == "wrong-epoch" {
                    r.epoch + 1
                } else {
                    r.epoch
                },
                status: Status::CustodySealed,
            }
            .encode(if case == "wrong-route" {
                Route::Supervisor
            } else {
                Route::Agx
            }),
        );
    } else {
        // Same order as actual owner_service: private seal before any progress
        // or ordinary retirement. Fake backend does not execute firmware.
        while !endpoint.step(&mut broker) {
            broker.step(sys::clock());
            sleep(1);
        }
    }
    assert_eq!(broker.terminal_epoch(), Some(Some(1)));
    send(report, b"C");
    let realms: Vec<_> = broker.peers().map(|p| p.realm).collect();
    broker.backend_mut().quiescent = true;
    for realm in realms {
        assert_eq!(broker.owner_release_after_quiescence(realm), Err(-16));
    }
    broker.step(u64::MAX);
    assert_eq!(broker.admitted(), 1);
    assert!(broker.backend_mut().pins.is_empty());
    sleep(500);
    send(report, b"R");
    core::mem::forget((broker, endpoint, b));
    park();
}
fn requester_spy(b: &Bootstrap, system: Handle, case: &str) -> ! {
    let control = case == "requester-spy-control";
    let (peer, client) = sys::channel_create().unwrap();
    let mut seed = Builder::default()
        .handle("control", client)
        .value("qualification-profile", "agx-five-elf-v1");
    if control {
        seed = seed.value("qualification-mode", "no-request-control");
    }
    let started = sys::clock();
    let child = bootstrap::spawn(
        b.handle("module/requester").unwrap(),
        "actual-terminal-client",
        seed,
        u64::MAX,
    )
    .unwrap();
    let until = sys::after_ms(8100);
    let mut messages = 0;
    while sys::clock() < until {
        let mut bytes = [0; 32];
        match sys::channel_read(peer, &mut bytes, &mut [], sys::after_ms(20).min(until)) {
            Ok((n, 0)) => {
                assert!(!control, "no-request control sent IPC");
                assert_eq!(messages, 0, "request replay");
                let now = sys::clock();
                let r = retained::decode(&bytes[..n], 0, Route::Control).unwrap();
                assert_eq!(r.epoch, 1);
                assert!(retained::current(r, now));
                assert!(now >= started + 5_000_000_000);
                messages += 1;
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            other => panic!("spy peer must remain retained {other:?}"),
        }
        assert_eq!(sys::process_wait(child, 0), Err(Error::TimedOut));
    }
    assert_eq!(messages, usize::from(!control));
    assert!(matches!(
        sys::channel_read(peer, &mut [0; 32], &mut [], 0),
        Err(Error::TimedOut | Error::ShouldWait)
    ));
    dross_rt::println!(
        "AGX qualification CPU: {case} PASS; actual client retained; control IPC={messages}; peer open; no reply synthesized"
    );
    sys::log_written();
    sys::system_exit(system, 0)
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("program") {
        Some("apple-smc") => smc(b),
        Some("apple-agxd") => return agx(b),
        Some(_) => park(),
        None => {}
    }
    let case = text(b.handle("module/case").unwrap());
    let case = case.trim();
    let system = b.handle("resource/system").unwrap();
    if case.starts_with("requester-spy-") {
        requester_spy(&b, system, case);
    }
    let own = b.handle("module/model").unwrap();
    let reset = !case.starts_with("held");
    let control = case.ends_with("control");
    let (smc_report, mail) = sys::channel_create().unwrap();
    let (agx_report, hardware) = sys::channel_create().unwrap();
    let (_factory, factory) = sys::channel_create().unwrap();
    send(smc_report, case.as_bytes());
    send(agx_report, case.as_bytes());
    let mut conf = String::from(
        "channel state\nchannel ctl\nchannel smc-ready\nchannel power-ready\nnative apple-smc @cpu-mailbox=mailbox @cpu-sram=sram @cpu-gpio=gpio @state=power @smc-ready=ready %chip=33042 %board=apple,j413\nwait smc-ready 80\nnative powerd @state=smc @ctl=terminal-control @power-ready=ready\nwait power-ready 80\nnative apple-agxd @cpu-hardware=hardware @cpu-factory=factory %mode=serve\nnative power-terminalcheck @ctl=control %qualification-profile=agx-five-elf-v1\n",
    );
    if reset {
        conf = conf
            .replace("channel state\n", "channel state\nchannel sealed-reset\n")
            .replace("@state=power ", "@state=power @sealed-reset=restart ")
            .replace(
                "@ctl=terminal-control ",
                "@ctl=terminal-control @sealed-reset=sealed-smc-restart ",
            );
    }
    if control {
        conf = conf.replace(
            "%qualification-profile=agx-five-elf-v1\n",
            "%qualification-profile=agx-five-elf-v1 %qualification-mode=no-request-control\n",
        );
    }
    if case == "missing-profile" {
        conf = conf.replace(" %qualification-profile=agx-five-elf-v1", "");
    }
    if case == "extra-resource" {
        conf = conf.replace("@state=smc ", "@state=smc @cpu-extra=extra ");
    }
    if case == "extra-owner" {
        conf.push_str("native apple-usbd\n");
    }
    let mut seed = Builder::default()
        .value("apple-smc-chip", "33042")
        .value("apple-smc-board", "apple,j413")
        .handle("resource/system", sys::dup(system, rights::ALL).unwrap())
        .handle("module/init.conf", memory(&conf))
        .handle("module/apple-smc", sys::dup(own, rights::ALL).unwrap())
        .handle("module/apple-agxd", sys::dup(own, rights::ALL).unwrap())
        .handle(
            "module/powerd",
            sys::dup(b.handle("module/powerd").unwrap(), rights::ALL).unwrap(),
        )
        .handle(
            "module/power-terminalcheck",
            sys::dup(b.handle("module/requester").unwrap(), rights::ALL).unwrap(),
        )
        .handle("cpu-mailbox", mail)
        .handle("cpu-sram", sys::notify_create().unwrap())
        .handle("cpu-gpio", sys::notify_create().unwrap())
        .handle("cpu-hardware", hardware)
        .handle("cpu-factory", factory);
    if case == "extra-resource" {
        seed = seed.handle("cpu-extra", sys::notify_create().unwrap());
    }
    if case == "extra-owner" {
        seed = seed.handle("module/apple-usbd", sys::dup(own, rights::ALL).unwrap());
    }
    let started = sys::clock();
    let init = bootstrap::spawn(
        b.handle("module/production-init").unwrap(),
        "production-init",
        seed,
        u64::MAX,
    )
    .unwrap();
    assert_eq!(recv(smc_report, 2000), b"S");
    let until = sys::after_ms(8800);
    let mut agx = Vec::new();
    let mut smc = Vec::new();
    let mut first_seal = None;
    while sys::clock() < until {
        for (handle, ledger, is_agx) in
            [(agx_report, &mut agx, true), (smc_report, &mut smc, false)]
        {
            let mut bytes = [0; 8];
            match sys::channel_read(handle, &mut bytes, &mut [], 0) {
                Ok((n, 0)) => {
                    if is_agx && bytes[..n].contains(&b'C') {
                        first_seal = Some(sys::clock());
                    }
                    ledger.extend_from_slice(&bytes[..n]);
                }
                Err(Error::TimedOut | Error::ShouldWait | Error::PeerClosed) => {}
                other => panic!("ledger {other:?}"),
            }
        }
        sleep(2);
    }
    assert_eq!(sys::process_wait(init, 0), Err(Error::TimedOut));
    let agx_expected: &[u8] = match case {
        "held-control" | "reset-control" | "readiness-timeout" | "extra-resource"
        | "extra-owner" | "missing-profile" | "owner-timeout" => b"A",
        "owner-death" => b"D",
        _ => b"ACR",
    };
    assert_eq!(agx, agx_expected);
    let smc_expected: &[u8] = match case {
        "reset" => b"MWR",
        "smc-failure" | "smc-late" => b"M",
        _ => b"",
    };
    assert_eq!(smc, smc_expected);
    if let Some(at) = first_seal {
        assert!(
            at >= started + 5_000_000_000,
            "qualification startup allowance shortened"
        );
    }
    dross_rt::println!(
        "AGX qualification CPU: {case} PASS; init retained; AGX={agx:?}; MODEL SMC={smc:?}; idle owner; no hardware/reset/DMA proof"
    );
    sys::log_written();
    sys::system_exit(system, 0)
}
