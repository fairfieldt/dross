// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest only: actual powerd/private services, real channels/Process handles,
//! and an explicit fixed-command model. No SMC/MMIO/System/DMA grant is given.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{vec, vec::Vec};
use apple_smc::restart::{Action, Command, Completion, Fault, Source};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::Duration,
    sys,
};
use powerd::{
    restart::{self, Reply, Request, Route, Status},
    supervisor::{self, Environment, Inventory, Role},
};
dross_rt::main!(main);
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn send(c: Handle, b: &[u8]) {
    sys::channel_write(c, b, &[]).unwrap();
}
fn read(c: Handle, ms: u64) -> Vec<u8> {
    let mut b = [0; 128];
    assert!(ms > 0);
    let (n, h) = sys::channel_read(c, &mut b, &mut [], sys::after_ms(ms)).unwrap();
    assert_eq!(h, 0);
    b[..n].to_vec()
}
fn empty(c: Handle) {
    let mut b = [0; 128];
    assert!(matches!(
        sys::channel_read(c, &mut b, &mut [], 0),
        Err(Error::TimedOut | Error::ShouldWait)
    ));
}
fn alive(p: Handle) {
    assert_eq!(sys::process_wait(p, 0), Err(Error::TimedOut));
}
fn pair() -> (Handle, Handle) {
    sys::channel_create().unwrap()
}
fn spawn(image: Handle, role: &str, caps: &[(&str, Handle)]) -> Handle {
    let mut seed = Builder::default().value("role", role);
    for (n, c) in caps {
        seed = seed.handle(n, *c);
    }
    bootstrap::spawn(image, "power-cpu-peer", seed, u64::MAX).unwrap()
}
struct Child {
    process: Handle,
    control: Handle,
    inventory: Handle,
    smc: Handle,
    status: Handle,
    legacy: Handle,
    _source: Handle,
}
fn child(image: Handle) -> Child {
    let (source, state) = pair();
    let (status, status_server) = pair();
    let (control, control_server) = pair();
    let (inventory, inventory_client) = pair();
    let (smc, smc_client) = pair();
    let (ready, report) = pair();
    let (legacy, legacy_server) = pair();
    let seed = Builder::default()
        .handle("smc", state)
        .handle("status", status_server)
        .handle("control", legacy_server)
        .handle("transition", control_server)
        .handle("supervisor", inventory_client)
        .handle("smc-restart", smc_client)
        .handle("ready", report);
    let process = bootstrap::spawn(image, "powerd", seed, u64::MAX).unwrap();
    assert_eq!(read(ready, 2000), b"ready");
    let _ = sys::close(ready);
    Child {
        process,
        control,
        inventory,
        smc,
        status,
        legacy,
        _source: source,
    }
}
fn request() -> Request {
    Request {
        epoch: 7,
        deadline: sys::after_ms(1000),
        drained: false,
    }
}
fn receive_request(c: Handle, route: Route, r: Request) {
    let b = read(c, 1500);
    assert_eq!(Request::decode(&b, 0, route, sys::clock()), Some(r));
}
fn reply(c: Handle, route: Route, r: Request, status: Status) {
    send(
        c,
        &Reply {
            status,
            epoch: r.epoch,
        }
        .encode(route),
    );
}
fn control_status(c: Handle, r: Request) -> Status {
    let b = read(c, 1500);
    Reply::decode(&b, 0, Route::Control, r, sys::clock())
        .unwrap()
        .status
}
fn no_replay(c: &Child) {
    sleep(15);
    empty(c.inventory);
    empty(c.smc);
    alive(c.process);
    send(c.control, &request().encode(Route::Control));
    sleep(15);
    empty(c.inventory);
    empty(c.smc);
    alive(c.process);
}
struct FixedSmc {
    ledger: Vec<Action>,
}
impl Source for FixedSmc {
    // These fixtures model the SMC alone; the PMU step has nothing to record.
    fn pmu(&mut self, _: bool, _: u64) -> Result<(), apple_smc::restart::Fault> {
        Ok(())
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn transaction(&mut self, c: Command, _: u64) -> Result<Completion, Fault> {
        self.ledger.push(c.action());
        Ok(if c.action() == Action::Metadata {
            Completion::Metadata([4, b'c', b'h', b'8', b'*', 0x40])
        } else {
            Completion::Written
        })
    }
}
fn authority_checks() {
    let notify = sys::notify_create().unwrap();
    assert!(matches!(
        restart::check_channel(notify),
        Err(Error::AccessDenied)
    ));
    let memory = sys::mem_create(4096, 0).unwrap();
    assert!(matches!(
        restart::check_channel(memory),
        Err(Error::AccessDenied)
    ));
    let (a, b) = pair();
    for rights in [
        dross_abi::rights::READ,
        dross_abi::rights::WRITE,
        dross_abi::rights::READ | dross_abi::rights::WRITE,
    ] {
        let limited = sys::dup(a, rights).unwrap();
        assert!(matches!(
            restart::check_channel(limited),
            Err(Error::AccessDenied)
        ));
        let _ = sys::close(limited);
    }
    for h in [a, b, memory, notify] {
        let _ = sys::close(h);
    }
    sys::log("restart CPU: actual Channel type/rights checks reject forged authority PASS");
}
fn supervisor_checks(image: Handle) {
    const CONF: &str = "native apple-smc\nnative powerd\nnative power-restartcheck\n";
    for mode in 0..3 {
        let dead = mode == 1;
        let forged = mode == 2;
        let mut inventory = Inventory::inspect(
            CONF,
            Environment {
                apple_j413: true,
                unixd: false,
                automatic_pcid: false,
                selftest_or_tests: false,
            },
        );
        inventory.launch(
            "apple-smc",
            ["mailbox", "sram", "gpio", "power", "restart", "ready"].into_iter(),
            [].into_iter(),
            false,
        );
        inventory.launch(
            "powerd",
            ["smc", "transition", "smc-restart"].into_iter(),
            [].into_iter(),
            false,
        );
        inventory.launch(
            "power-restartcheck",
            ["control"].into_iter(),
            [].into_iter(),
            false,
        );
        inventory.startup_finished(true);
        let (client, server) = pair();
        let mut service = supervisor::Service::new(server, inventory).unwrap();
        let mut processes = vec![];
        for role in [Role::Smc, Role::Power, Role::Requester] {
            if forged && role == Role::Requester {
                let memory = sys::mem_create(4096, 0).unwrap();
                service.record(role, memory);
                let _ = sys::close(memory);
                continue;
            }
            let p = spawn(
                image,
                if dead && role == Role::Requester {
                    "exit"
                } else {
                    "idle"
                },
                &[],
            );
            service.record(role, p);
            processes.push(p);
        }
        if dead {
            assert_eq!(sys::process_wait(processes[2], sys::after_ms(1000)), Ok(0));
        }
        let r = request();
        send(client, &r.encode(Route::Inventory));
        service.step();
        let raw = read(client, 1000);
        let reply = Reply::decode(&raw, 0, Route::Inventory, r, sys::clock()).unwrap();
        assert_eq!(
            reply.status,
            if dead {
                Status::Busy
            } else if forged {
                Status::Unsupported
            } else {
                Status::CommandAcknowledged
            }
        );
        assert!(service.inventory().sealed());
        drop(service);
        send(client, &request().encode(Route::Inventory));
        empty(client);
        for p in processes {
            let _ = sys::close(p);
        } // processes remain alive until CPU guest reset
    }
    sys::log(
        "restart CPU: actual retained Process inventory refuses owner death, seals launches and holds endpoint PASS",
    );
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("role") {
        Some("idle") => {
            assert!(b.handles.is_empty());
            loop {
                sleep(1000);
            }
        }
        Some("exit") => {
            assert!(b.handles.is_empty());
            return 0;
        }
        Some("inventory-death") => {
            assert_eq!(b.handles.len(), 1);
            let c = b.handle("inventory").unwrap();
            let raw = read(c, 1000);
            assert!(Request::decode(&raw, 0, Route::Inventory, sys::clock()).is_some());
            return 0;
        }
        _ => {}
    }
    assert_eq!(
        b.handles.len(),
        2,
        "only two executable Memory grants, no hardware/System/files"
    );
    let image = b.handle("module/powerd").unwrap();
    let own = b.handle("module/self").unwrap();
    authority_checks();
    supervisor_checks(own);
    // Direct OPWR can neither interpret the private restart frame nor forward
    // terminal authority merely because the status transport has WRITE.
    let c = child(image);
    use dross_rt::protocol::schema::{
        POWER_DESCRIBE, POWER_SUSPEND, STATUS_DENIED, STATUS_UNSUPPORTED,
    };
    send(
        c.status,
        &powerd::wire::request(POWER_DESCRIBE, 1, sys::after_ms(500)).unwrap(),
    );
    let description = read(c.status, 1000);
    assert_eq!(description.len(), 52);
    assert_eq!(
        u32::from_le_bytes(description[40..44].try_into().unwrap()),
        0xb
    );
    for (channel, expected) in [(c.status, STATUS_DENIED), (c.legacy, STATUS_UNSUPPORTED)] {
        send(
            channel,
            &powerd::wire::request(POWER_SUSPEND, 2, sys::after_ms(500)).unwrap(),
        );
        let reply = read(channel, 1000);
        assert_eq!(
            i32::from_le_bytes(reply[32..36].try_into().unwrap()),
            expected
        );
    }
    empty(c.inventory);
    empty(c.smc);
    send(c.status, &request().encode(Route::Control));
    sleep(25);
    empty(c.inventory);
    empty(c.smc);
    let mut buf = [0; 128];
    assert_eq!(
        sys::channel_read(c.status, &mut buf, &mut [], sys::after_ms(200)),
        Err(Error::PeerClosed)
    );
    alive(c.process);
    sys::log("restart CPU: public status cannot select private restart or raw SMC PASS");
    // A capability attached to the private control is closed before admission.
    let c = child(image);
    let (witness, attachment) = pair();
    sys::channel_write(c.control, &request().encode(Route::Control), &[attachment]).unwrap();
    sleep(20);
    empty(c.inventory);
    empty(c.smc);
    assert_eq!(
        sys::channel_read(witness, &mut buf, &mut [], sys::after_ms(200)),
        Err(Error::PeerClosed)
    );
    alive(c.process);
    // Explicit inventory refusal and wrong-epoch proof both prevent SMC work.
    for wrong_epoch in [false, true] {
        let c = child(image);
        let r = request();
        send(c.control, &r.encode(Route::Control));
        receive_request(c.inventory, Route::Inventory, r);
        send(
            c.inventory,
            &Reply {
                status: if wrong_epoch {
                    Status::CommandAcknowledged
                } else {
                    Status::Unsupported
                },
                epoch: if wrong_epoch { r.epoch + 1 } else { r.epoch },
            }
            .encode(Route::Inventory),
        );
        assert_eq!(
            control_status(c.control, r),
            if wrong_epoch {
                Status::Hardware
            } else {
                Status::Unsupported
            }
        );
        no_replay(&c);
    }
    // Death of the actual Process which owns the sole inventory endpoint is
    // transport loss, never an implicit clean-stop acknowledgement.
    let c = child(image);
    let p = spawn(own, "inventory-death", &[("inventory", c.inventory)]);
    let r = request();
    send(c.control, &r.encode(Route::Control));
    assert_eq!(sys::process_wait(p, sys::after_ms(1000)), Ok(0));
    assert_eq!(control_status(c.control, r), Status::Hardware);
    empty(c.smc);
    alive(c.process);
    sys::log(
        "restart CPU: malformed/attached/wrong-epoch/refused/dead owner never reaches SMC; no replay PASS",
    );
    // Timeout permanently consumes the transition; a late proof cannot revive it.
    let c = child(image);
    let r = Request {
        epoch: 8,
        deadline: sys::after_ms(100),
        drained: false,
    };
    send(c.control, &r.encode(Route::Control));
    receive_request(c.inventory, Route::Inventory, r);
    sleep(140);
    reply(
        c.inventory,
        Route::Inventory,
        r,
        Status::CommandAcknowledged,
    );
    sleep(10);
    no_replay(&c);
    // Valid inventory reaches the fixed SMC service with the unchanged absolute
    // deadline. This is an explicit CPU model, never an actual SMC reset.
    let c = child(image);
    let r = request();
    send(c.control, &r.encode(Route::Control));
    receive_request(c.inventory, Route::Inventory, r);
    reply(
        c.inventory,
        Route::Inventory,
        r,
        Status::CommandAcknowledged,
    );
    let mut service = apple_smc::restart::Service::new(c.smc).unwrap();
    let mut fixed = FixedSmc { ledger: vec![] };
    let until = sys::after_ms(500);
    while !service.consumed() {
        service.step(&mut fixed);
        assert!(sys::clock() < until);
        sleep(1);
    }
    assert_eq!(control_status(c.control, r), Status::CommandAcknowledged);
    assert_eq!(
        fixed.ledger,
        vec![Action::Metadata, Action::Warning, Action::Restart]
    );
    alive(c.process);
    send(c.control, &request().encode(Route::Control));
    sleep(15);
    empty(c.inventory);
    let before = fixed.ledger.len();
    service.step(&mut fixed);
    assert_eq!(fixed.ledger.len(), before);
    sys::log(
        "restart CPU: actual service orders seal then fixed SMC sequence, unchanged deadline, retained after ACK PASS",
    );
    // Control peer loss after accepted publication cannot cancel a sealed epoch.
    let c = child(image);
    let r = request();
    send(c.control, &r.encode(Route::Control));
    receive_request(c.inventory, Route::Inventory, r);
    let _ = sys::close(c.control);
    reply(
        c.inventory,
        Route::Inventory,
        r,
        Status::CommandAcknowledged,
    );
    receive_request(c.smc, Route::Smc, r);
    reply(c.smc, Route::Smc, r, Status::Hardware);
    sleep(15);
    empty(c.inventory);
    alive(c.process);
    sys::log(
        "restart CPU: accepted control peer loss retains terminal work and owner custody PASS",
    );
    sys::log("restart CPU: source/IPC qualification PASS; zero physical power or sleep calls");
    0
}
