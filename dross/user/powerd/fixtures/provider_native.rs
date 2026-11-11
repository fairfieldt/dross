// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest: actual serviced/powerd + two independent app processes. The sole
//! SMC peer supplies explicit fixed test data; no hardware/power entry is used.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, Memory, MemoryObject, Message, OwnedHandle, Process},
    protocol::{bootstrap::Builder as Seed, directory, frame::Frame, schema::*},
    sys,
};
use powerd::{
    battery::{self, Snapshot},
    client::{Client, ClientError},
    provider, smc, wire,
};
dross_rt::main!(main);
static MODE: AtomicU32 = AtomicU32::new(0);
static QUERIES: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);
static LEGACY_STOP: AtomicU32 = AtomicU32::new(0);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_millis(1000))
}
fn short() -> Deadline {
    Deadline::from_now(Duration::from_millis(200))
}
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn send(c: &Channel, bytes: &[u8]) {
    c.try_send(Message::try_from_bytes(bytes).unwrap()).unwrap();
}
fn receive(c: &Channel, bytes: &[u8]) {
    let m = c.receive(soon()).unwrap();
    assert_eq!(m.handle_count(), 0);
    assert_eq!(m.bytes(), bytes);
}
fn take(b: &mut Bootstrap, name: &str) -> OwnedHandle {
    let index = b.handles.iter().position(|(n, _)| n == name).unwrap();
    let (_, raw) = b.handles.remove(index);
    unsafe { OwnedHandle::from_raw(raw) }
}
fn channel(cap: OwnedHandle) -> Channel {
    powerd::service::checked_channel(cap).unwrap()
}
fn spawn(
    image: Handle,
    name: &str,
    caps: Vec<(&str, OwnedHandle)>,
    values: &[(&str, &str)],
) -> Process {
    let mut text = String::new();
    for (name, _) in &caps {
        text.push_str(&format!("@{name}\n"));
    }
    for (name, value) in values {
        text.push_str(&format!("{name} {value}\n"));
    }
    let mut seed = Message::try_from_bytes(text.as_bytes()).unwrap();
    for (_, cap) in caps {
        seed.try_push_handle(cap).unwrap();
    }
    let image = unsafe { BorrowedHandle::<MemoryObject>::from_raw(image) };
    launch::spawn(image, name, seed, Default::default()).unwrap()
}
fn snapshot(generation: u64) -> Snapshot {
    let now = sys::clock();
    Snapshot {
        valid: battery::FIELDS,
        flags: battery::CHARGER_PRESENT | battery::CHARGER_CAPABLE | battery::ADAPTER_ONLINE,
        started_ns: now,
        finished_ns: now,
        generation,
        capacity_percent: 64,
        voltage_mv: 12000,
        current_ma: -900,
        temperature_mc: 33000,
        full_charge_mah: 5000,
        design_charge_mah: 5200,
    }
}
fn source(c: Channel) {
    loop {
        if MODE.load(Ordering::Acquire) == 3 {
            break;
        }
        let m = match c.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(m) => m,
            Err(Error::TimedOut) => continue,
            Err(e) => panic!("CPU source {e:?}"),
        };
        let id = smc::parse_request(m.bytes(), m.handle_count()).unwrap();
        let count = QUERIES.fetch_add(1, Ordering::AcqRel) + 1;
        if MODE.load(Ordering::Acquire) == 1 {
            HELD.store(count, Ordering::Release);
            while MODE.load(Ordering::Acquire) == 1 {
                sleep(2);
            }
        }
        if MODE.load(Ordering::Acquire) == 3 {
            break;
        }
        send(&c, &smc::reply(id, snapshot(count)));
        SENT.store(count, Ordering::Release);
    }
}
fn status_rpc(c: &Channel, op: u32, id: u64) -> i32 {
    send(c, &wire::request(op, id, sys::after_ms(500)).unwrap());
    let m = c.receive(soon()).unwrap();
    let f = Frame::parse(m.bytes(), m.handle_count()).unwrap();
    assert_eq!(m.handle_count(), 0);
    assert_eq!((f.header.ordinal, f.header.request_id), (op, id));
    i32::from_le_bytes(f.body[..4].try_into().unwrap())
}
fn ready_state(client: &mut Client) {
    let limit = sys::after_ms(2000);
    loop {
        match client.state(soon()) {
            Ok(s) => {
                assert_eq!((s.capacity_percent, s.current_ma), (64, -900));
                break;
            }
            Err(ClientError::Status(STATUS_UNAVAILABLE)) => {
                assert!(sys::clock() < limit);
                sleep(5);
            }
            Err(e) => panic!("state {e:?}"),
        }
    }
}
fn app(mut b: Bootstrap) -> i32 {
    assert_eq!(
        b.handles.len(),
        2,
        "app only has Directory +test coordination channels"
    );
    let left = b.value("role") == Some("app-a");
    let control = channel(take(&mut b, "test"));
    let mut directory = Some(directory::Client::new(take(&mut b, "services")));
    let mut client = Client::connect(directory.as_mut().unwrap(), soon()).unwrap();
    assert_eq!(client.describe(soon()).unwrap().operations, 3);
    ready_state(&mut client);
    for name in ["smc", "power-control"] {
        assert!(matches!(
            directory.as_mut().unwrap().connect(
                name,
                PROTOCOL_POWER,
                directory::ENDPOINT_RIGHTS,
                soon()
            ),
            Err(directory::ClientError::Status(STATUS_DENIED))
        ));
    }
    let (fake, offered) = Channel::pair().unwrap();
    assert_eq!(
        directory.as_mut().unwrap().register(
            provider::NAME,
            PROTOCOL_POWER,
            directory::ENDPOINT_RIGHTS,
            offered.into_untyped(),
            soon()
        ),
        Err(directory::ClientError::Status(STATUS_DENIED))
    );
    drop(fake);
    let raw = directory
        .as_mut()
        .unwrap()
        .connect(
            provider::NAME,
            PROTOCOL_POWER,
            directory::ENDPOINT_RIGHTS,
            soon(),
        )
        .unwrap();
    let raw = channel(raw.endpoint);
    assert_eq!(status_rpc(&raw, POWER_SUSPEND, 73), STATUS_DENIED);
    drop(raw);
    send(&control, b"ready");
    loop {
        let command = control
            .receive(Deadline::from_now(Duration::from_secs(8)))
            .unwrap();
        assert_eq!(command.handle_count(), 0);
        match command.bytes() {
            b"run" => {
                for n in 0..12 {
                    if (n % 2 == 0) == left {
                        assert_eq!(client.describe(soon()).unwrap().operations, 3);
                    } else {
                        let s = client.state(soon()).unwrap();
                        assert_eq!(
                            (s.capacity_percent, s.voltage_mv, s.current_ma),
                            (64, 12000, -900)
                        );
                    }
                    sleep(1);
                }
                send(&control, b"ran");
            }
            b"poison" => {
                drop(client);
                let c = directory
                    .as_mut()
                    .unwrap()
                    .connect(
                        provider::NAME,
                        PROTOCOL_POWER,
                        directory::ENDPOINT_RIGHTS,
                        soon(),
                    )
                    .unwrap();
                let c = channel(c.endpoint);
                send(&c, &[0; 41]);
                assert_eq!(c.receive(soon()).unwrap_err(), Error::PeerClosed);
                drop(c);
                client = Client::connect(directory.as_mut().unwrap(), soon()).unwrap();
                assert_eq!(client.describe(soon()).unwrap().operations, 3);
                ready_state(&mut client);
                send(&control, b"reconnected");
            }
            b"responsive" => {
                assert_eq!(client.describe(short()).unwrap().operations, 3);
                send(&control, b"responsive");
            }
            b"unavailable" => {
                assert_eq!(
                    client.state(soon()),
                    Err(ClientError::Status(STATUS_UNAVAILABLE))
                );
                assert!(!client.retired());
                assert_eq!(client.describe(soon()).unwrap().operations, 3);
                send(&control, b"unavailable");
            }
            b"detach" => {
                directory.take();
                send(&control, b"detached");
            }
            b"close" => {
                drop(client);
                return 0;
            }
            _ => panic!("app test command"),
        }
    }
}
fn client_poison_cases() {
    for timeout in [false, true] {
        let (ours, theirs) = Channel::pair().unwrap();
        let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
            let m = theirs.receive(soon()).unwrap();
            let request = wire::decode(m.bytes(), m.handle_count(), sys::clock()).unwrap();
            if timeout {
                sleep(100);
            } else {
                let reply = wire::respond(
                    wire::Request {
                        id: request.id + 1,
                        ..request
                    },
                    None,
                    sys::clock(),
                    false,
                );
                send(&theirs, reply.bytes());
            }
            // No automatic retry after accepted-send loss or malformed reply.
            assert_eq!(theirs.receive(soon()).unwrap_err(), Error::PeerClosed);
        })
        .unwrap();
        let mut client = Client::from_endpoint(ours.into_untyped()).unwrap();
        let result = client.describe(Deadline::from_now(Duration::from_millis(if timeout {
            50
        } else {
            500
        })));
        assert!(if timeout {
            matches!(result, Err(ClientError::OutcomeUnknown(Error::TimedOut)))
        } else {
            matches!(result, Err(ClientError::InvalidReply(_)))
        });
        assert!(client.retired());
        assert_eq!(client.describe(soon()), Err(ClientError::Retired));
        worker.join().unwrap();
    }
    let memory = Memory::create(4096, 0).unwrap();
    assert!(matches!(
        Client::from_endpoint(memory.into_untyped()),
        Err(ClientError::NotSent(Error::AccessDenied))
    ));
    sys::log(
        "power broker CPU: exact client loss/correlation/type checks poison without replay PASS",
    );
}
fn direct_status_regression(b: &Bootstrap) {
    let (source_client, source_server) = Channel::pair().unwrap();
    let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        let mut generation = 0;
        while LEGACY_STOP.load(Ordering::Acquire) == 0 {
            let message = match source_server.receive(Deadline::from_now(Duration::from_millis(50)))
            {
                Ok(m) => m,
                Err(Error::TimedOut) => continue,
                Err(e) => panic!("legacy source {e:?}"),
            };
            generation += 1;
            let sequence = smc::parse_request(message.bytes(), message.handle_count()).unwrap();
            send(&source_server, &smc::reply(sequence, snapshot(generation)));
        }
    })
    .ok()
    .unwrap();
    let (status, status_server) = Channel::pair().unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let owner = spawn(
        b.handle("module/powerd").unwrap(),
        "legacy-powerd",
        vec![
            ("smc", source_client.into_untyped()),
            ("status", status_server.into_untyped()),
            ("ready", report.into_untyped()),
        ],
        &[],
    );
    receive(&ready, b"ready");
    let checker = spawn(
        b.handle("module/statecheck").unwrap(),
        "power-statecheck",
        vec![("status", status.into_untyped())],
        &[],
    );
    assert_eq!(
        checker.wait_until(Deadline::from_now(Duration::from_secs(5))),
        Ok(0)
    );
    LEGACY_STOP.store(1, Ordering::Release);
    worker.join().unwrap();
    assert_eq!(owner.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    sys::log(
        "power broker CPU: committed standalone statecheck/direct-status two-generation compatibility PASS",
    );
}
fn supervisor(b: Bootstrap) -> i32 {
    direct_status_regression(&b);
    let self_image = b.handle("module/self").unwrap();
    let mut seed = Seed::new();
    let (admin, admin_server) = Channel::pair().unwrap();
    seed.try_handle(
        "admin/power",
        PROTOCOL_DIRECTORY,
        admin_server.into_untyped(),
    )
    .ok()
    .unwrap();
    let rules = directory::encode_rules(&[directory::Rule {
        name: provider::NAME.into(),
        protocol: PROTOCOL_POWER,
        rights: directory::ENDPOINT_RIGHTS,
    }])
    .unwrap();
    let mut views = Vec::new();
    for name in ["a", "b", "monitor"] {
        let (ours, theirs) = Channel::pair().unwrap();
        seed.try_handle(
            &format!("view/{name}"),
            PROTOCOL_DIRECTORY,
            theirs.into_untyped(),
        )
        .ok()
        .unwrap();
        seed.try_value(&format!("rules/{name}"), &rules).unwrap();
        views.push(ours);
    }
    let broker_image =
        unsafe { BorrowedHandle::<MemoryObject>::from_raw(b.handle("module/serviced").unwrap()) };
    let broker = launch::spawn(
        broker_image,
        "power-test-directory",
        seed.build().ok().unwrap(),
        Default::default(),
    )
    .unwrap();
    let (source_client, source_server) = Channel::pair().unwrap();
    let source_thread =
        dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || source(source_server))
            .unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let (private, private_server) = Channel::pair().unwrap();
    let power = spawn(
        b.handle("module/powerd").unwrap(),
        "powerd",
        vec![
            ("smc", source_client.into_untyped()),
            ("services/broker-admin", admin.into_untyped()),
            ("control", private_server.into_untyped()),
            ("ready", report.into_untyped()),
        ],
        &[],
    );
    receive(&ready, b"ready");
    let mut monitor = directory::Client::new(views.pop().unwrap().into_untyped());
    let mut monitor_client = Client::connect(&mut monitor, soon()).unwrap();
    ready_state(&mut monitor_client);
    let mut apps = Vec::new();
    let mut tests = Vec::new();
    for (view, role) in views.into_iter().zip(["app-a", "app-b"]) {
        let (ours, theirs) = Channel::pair().unwrap();
        apps.push(spawn(
            self_image,
            role,
            vec![
                ("services", view.into_untyped()),
                ("test", theirs.into_untyped()),
            ],
            &[("role", role)],
        ));
        tests.push(ours);
    }
    for c in &tests {
        receive(c, b"ready");
    }
    for c in &tests {
        send(c, b"run");
    }
    for c in &tests {
        receive(c, b"ran");
    }
    sys::log(
        "power broker CPU: real Directory/powerd/two restricted app processes; concurrent independent replies and denied control/admin PASS",
    );
    send(&tests[0], b"poison");
    send(&tests[1], b"responsive");
    receive(&tests[0], b"reconnected");
    receive(&tests[1], b"responsive");
    client_poison_cases();
    // Three app/monitor sessions +one private control leave12 bounded slots.
    sleep(30);
    let mut extra = Vec::new();
    for _ in 0..12 {
        let mut c = Client::connect(&mut monitor, soon()).unwrap();
        c.describe(soon()).unwrap();
        extra.push(c);
    }
    assert!(matches!(
        Client::connect(&mut monitor, soon()),
        Err(ClientError::Directory(directory::ClientError::Status(
            STATUS_UNAVAILABLE
        )))
    ));
    extra.pop();
    sleep(30);
    let mut replacement = Client::connect(&mut monitor, soon()).unwrap();
    replacement.describe(soon()).unwrap();
    drop(replacement);
    drop(extra);
    sys::log(
        "power broker CPU: bad-peer isolation, explicit reconnect, bounded16 admission and slot reuse PASS",
    );
    MODE.store(1, Ordering::Release);
    let until = sys::after_ms(2000);
    while HELD.load(Ordering::Acquire) == 0 {
        assert!(sys::clock() < until);
        sleep(5);
    }
    for c in &tests {
        send(c, b"responsive");
    }
    for c in &tests {
        receive(c, b"responsive");
    }
    sleep(1100);
    for c in &tests {
        send(c, b"unavailable");
    }
    for c in &tests {
        receive(c, b"unavailable");
    }
    let observed = QUERIES.load(Ordering::Acquire);
    MODE.store(0, Ordering::Release);
    let until = sys::after_ms(500);
    while SENT.load(Ordering::Acquire) < observed {
        assert!(sys::clock() < until);
        sleep(2);
    }
    sleep(1100);
    assert_eq!(QUERIES.load(Ordering::Acquire), observed);
    assert_eq!(
        monitor_client.state(soon()),
        Err(ClientError::Status(STATUS_UNAVAILABLE))
    );
    sys::log(
        "power broker CPU: delayed SMC cannot block clients; timeout and late reply stay unavailable without source retry PASS",
    );
    for c in &tests {
        send(c, b"detach");
    }
    for c in &tests {
        receive(c, b"detached");
    }
    drop(monitor_client);
    drop(monitor);
    assert_eq!(broker.wait_until(soon()), Ok(0));
    sleep(20);
    for c in &tests {
        send(c, b"unavailable");
    }
    for c in &tests {
        receive(c, b"unavailable");
    }
    for c in &tests {
        send(c, b"close");
    }
    for p in apps {
        assert_eq!(p.wait_until(soon()), Ok(0));
    }
    assert_eq!(status_rpc(&private, POWER_SUSPEND, 9), STATUS_UNSUPPORTED);
    assert_eq!(power.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    MODE.store(3, Ordering::Release);
    source_thread.join().unwrap();
    sys::log(
        "power broker CPU: broker/app disconnect leaves owner/control retained; no sleep or hardware drain claim PASS",
    );
    sys::log("power broker CPU: multi-process provider acceptance PASS; fixed test source only");
    0
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    if b.value("role").is_some() {
        app(b)
    } else {
        supervisor(b)
    }
}
