// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest only: real Directory/powerd and two restricted app processes.
//! Fixed source data exercises delivery, never an SMC/PMGR or sleep mechanism.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
    protocol::{bootstrap::Builder as Seed, directory, frame::Frame, schema::*},
    sys,
};
use powerd::{
    battery::{self, Snapshot},
    client::{Client, ClientError},
    events::{Availability, Event},
    provider, smc, wire,
};
dross_rt::main!(main);
static GENERATION: AtomicU64 = AtomicU64::new(1);
static QUERIES: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);
static HOLD: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static BAD_QUERIES: AtomicU64 = AtomicU64::new(0);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_millis(1900))
}
fn wait() -> Deadline {
    Deadline::from_now(Duration::from_millis(1500))
}
fn sleep(ms: u64) {
    dross_rt::thread::sleep(Duration::from_millis(ms));
}
fn send(c: &Channel, bytes: &[u8]) {
    c.try_send(Message::try_from_bytes(bytes).unwrap()).unwrap();
}
fn expect(c: &Channel, bytes: &[u8]) {
    let m = c.receive(soon()).unwrap();
    assert_eq!(m.handle_count(), 0);
    assert_eq!(m.bytes(), bytes);
}
fn take(b: &mut Bootstrap, name: &str) -> OwnedHandle {
    let at = b.handles.iter().position(|(n, _)| n == name).unwrap();
    unsafe { OwnedHandle::from_raw(b.handles.remove(at).1) }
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
    launch::spawn(
        unsafe { BorrowedHandle::<MemoryObject>::from_raw(image) },
        name,
        seed,
        Default::default(),
    )
    .unwrap()
}
fn sample(generation: u64) -> Snapshot {
    let now = sys::clock();
    Snapshot {
        valid: battery::CAPACITY | battery::ADAPTER_ONLINE,
        flags: if generation & 1 != 0 {
            battery::ADAPTER_ONLINE
        } else {
            0
        },
        generation,
        started_ns: now,
        finished_ns: now,
        capacity_percent: 50 + generation as u32,
        ..Snapshot::default()
    }
}
fn source(c: Channel) {
    let mut cached = sample(1);
    while !STOP.load(Ordering::Acquire) {
        let m = match c.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(m) => m,
            Err(Error::TimedOut) => continue,
            Err(e) => panic!("source {e:?}"),
        };
        let sequence = smc::parse_request(m.bytes(), m.handle_count()).unwrap();
        let count = QUERIES.fetch_add(1, Ordering::AcqRel) + 1;
        if HOLD.load(Ordering::Acquire) {
            HELD.store(count, Ordering::Release);
            while HOLD.load(Ordering::Acquire) && !STOP.load(Ordering::Acquire) {
                sleep(2);
            }
        }
        if STOP.load(Ordering::Acquire) {
            break;
        }
        let generation = GENERATION.load(Ordering::Acquire);
        if generation != cached.generation {
            cached = sample(generation);
        }
        send(&c, &smc::reply(sequence, cached));
        SENT.store(count, Ordering::Release);
    }
}
fn read_watch(client: &mut Client) -> Event {
    client.watch(wait(), soon()).unwrap()
}
fn available(client: &mut Client, generation: u64) -> Event {
    let end = sys::after_ms(3000);
    loop {
        let event = read_watch(client);
        if let Some(s) = event.snapshot {
            if s.generation == generation {
                return event;
            }
        }
        assert!(sys::clock() < end);
    }
}
fn status(c: &Channel, op: u32, id: u64) -> i32 {
    send(c, &wire::request(op, id, sys::after_ms(1000)).unwrap());
    let reply = c.receive(soon()).unwrap();
    let frame = Frame::parse(reply.bytes(), reply.handle_count()).unwrap();
    assert_eq!(
        (
            frame.header.ordinal,
            frame.header.request_id,
            reply.handle_count()
        ),
        (op, id, 0)
    );
    i32::from_le_bytes(frame.body[..4].try_into().unwrap())
}
fn connect(directory: &mut directory::Client) -> Channel {
    powerd::service::checked_channel(
        directory
            .connect(
                provider::NAME,
                PROTOCOL_POWER,
                directory::ENDPOINT_RIGHTS,
                soon(),
            )
            .unwrap()
            .endpoint,
    )
    .unwrap()
}
fn app(mut b: Bootstrap) -> i32 {
    assert_eq!(
        b.handles.len(),
        2,
        "only a restricted Directory view and test coordination"
    );
    for absent in ["smc", "control", "hardware", "dma", "services/broker-admin"] {
        assert!(b.handle(absent).is_none());
    }
    let test = powerd::service::checked_channel(take(&mut b, "test")).unwrap();
    let mut directory = directory::Client::new(take(&mut b, "services"));
    let mut client = Client::connect(&mut directory, soon()).unwrap();
    assert_eq!(client.describe(soon()).unwrap().operations, 0xb);
    let mut last = available(&mut client, 1);
    for denied in ["smc", "power-control"] {
        assert!(matches!(
            directory.connect(denied, PROTOCOL_POWER, directory::ENDPOINT_RIGHTS, soon()),
            Err(directory::ClientError::Status(STATUS_DENIED))
        ));
    }
    let raw = connect(&mut directory);
    assert_eq!(status(&raw, POWER_SUSPEND, 91), STATUS_DENIED);
    drop(raw);
    send(&test, b"ready");
    loop {
        let command = test
            .receive(Deadline::from_now(Duration::from_secs(25)))
            .unwrap();
        assert_eq!(command.handle_count(), 0);
        match command.bytes() {
            b"timeout" => {
                assert_eq!(
                    client.watch(Deadline::from_now(Duration::from_millis(100)), soon()),
                    Err(ClientError::Status(STATUS_TIMED_OUT))
                );
                assert!(!client.retired());
                assert_eq!(client.last_event(), Some(last));
                client.describe(soon()).unwrap();
                send(&test, b"timeout");
            }
            b"change" => {
                send(&test, b"waiting");
                let event = read_watch(&mut client);
                assert_eq!(event.snapshot.unwrap().generation, 2);
                assert_eq!(
                    event.changed_fields(last),
                    battery::CAPACITY | battery::ADAPTER_ONLINE
                );
                assert!(event.revision > last.revision);
                last = event;
                send(&test, &event.encode());
                send(&test, b"changed");
            }
            b"describe" => {
                client.describe(soon()).unwrap();
                send(&test, b"described");
            }
            b"stale" => {
                let end = sys::after_ms(18000);
                loop {
                    match client.watch(wait(), soon()) {
                        Ok(event) => {
                            assert_eq!(event.availability, Availability::Stale);
                            assert!(event.snapshot.is_none());
                            assert_eq!(event.changed_fields(last), last.snapshot.unwrap().valid);
                            last = event;
                            break;
                        }
                        Err(ClientError::Status(STATUS_TIMED_OUT)) => assert!(!client.retired()),
                        Err(e) => panic!("stale watch {e:?}"),
                    }
                    assert!(sys::clock() < end);
                }
                assert_eq!(
                    client.state(soon()),
                    Err(ClientError::Status(STATUS_UNAVAILABLE))
                );
                send(&test, b"stale");
            }
            b"recover" => {
                last = available(&mut client, 3);
                send(&test, b"recovered");
            }
            b"loss" => {
                let event = read_watch(&mut client);
                assert_eq!(event.availability, Availability::SourceLost);
                assert!(event.snapshot.is_none());
                assert_eq!(
                    client.state(soon()),
                    Err(ClientError::Status(STATUS_UNAVAILABLE))
                );
                last = event;
                send(&test, b"lost");
            }
            b"quit" => return 0,
            _ => panic!("test command"),
        }
    }
}
fn client_loss_cases() {
    for attached in [false, true] {
        let (client, server) = Channel::pair().unwrap();
        let (witness, cap) = Channel::pair().unwrap();
        let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
            let message = server.receive(soon()).unwrap();
            let wire::Incoming::Watch(request) =
                wire::incoming(message.bytes(), message.handle_count(), sys::clock()).unwrap()
            else {
                panic!();
            };
            let event = Event {
                revision: 1,
                observed_ns: sys::clock(),
                availability: Availability::NotReady,
                snapshot: None,
            };
            let reply = wire::watched(request, event);
            let mut bytes = reply.bytes().to_vec();
            if attached {
                bytes[24] = 1;
            } else {
                bytes[16..24].copy_from_slice(&(request.request.id + 1).to_le_bytes());
            }
            let mut reply = Message::try_from_bytes(&bytes).unwrap();
            if attached {
                reply.try_push_handle(cap.into_untyped()).unwrap();
            }
            server.try_send(reply).unwrap();
        })
        .unwrap();
        let mut client = Client::from_endpoint(client.into_untyped()).unwrap();
        assert!(matches!(
            client.watch(wait(), soon()),
            Err(ClientError::InvalidReply(_))
        ));
        assert!(client.retired());
        assert_eq!(client.state(soon()), Err(ClientError::Retired));
        worker.join().unwrap();
        assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    }
    sys::log(
        "power events CPU: actual wrong/attached Watch replies retire client and close grants without replay PASS",
    );
}
fn invalid_source_case(b: &Bootstrap) {
    let (source_client, source_server) = Channel::pair().unwrap();
    let (status, status_server) = Channel::pair().unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        let initial = sample(1);
        for i in 0..2 {
            let request = source_server.receive(soon()).unwrap();
            let id = smc::parse_request(request.bytes(), request.handle_count()).unwrap();
            let snapshot = if i == 0 {
                initial
            } else {
                Snapshot {
                    capacity_percent: 52,
                    ..initial
                }
            };
            send(&source_server, &smc::reply(id, snapshot));
            BAD_QUERIES.fetch_add(1, Ordering::AcqRel);
        }
        assert_eq!(
            source_server
                .receive(Deadline::from_now(Duration::from_millis(1300)))
                .unwrap_err(),
            Error::TimedOut
        );
    })
    .unwrap();
    let owner = spawn(
        b.handle("module/powerd").unwrap(),
        "invalid-power-source",
        vec![
            ("smc", source_client.into_untyped()),
            ("status", status_server.into_untyped()),
            ("ready", report.into_untyped()),
        ],
        &[],
    );
    expect(&ready, b"ready");
    let mut client = Client::from_endpoint(status.into_untyped()).unwrap();
    available(&mut client, 1);
    let event = read_watch(&mut client);
    assert_eq!(event.availability, Availability::InvalidSource);
    assert!(event.snapshot.is_none());
    assert_eq!(
        client.state(soon()),
        Err(ClientError::Status(STATUS_UNAVAILABLE))
    );
    client.describe(soon()).unwrap();
    worker.join().unwrap();
    assert_eq!(BAD_QUERIES.load(Ordering::Acquire), 2);
    assert_eq!(owner.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    sys::log(
        "power events CPU: actual mutated source generation poisons telemetry and retains private source without retry PASS",
    );
}
fn supervisor(b: Bootstrap) -> i32 {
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
    let broker = launch::spawn(
        unsafe { BorrowedHandle::<MemoryObject>::from_raw(b.handle("module/serviced").unwrap()) },
        "power-events-directory",
        seed.build().ok().unwrap(),
        Default::default(),
    )
    .unwrap();
    let (source_client, source_server) = Channel::pair().unwrap();
    let worker =
        dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || source(source_server))
            .unwrap();
    let (private, private_server) = Channel::pair().unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let owner = spawn(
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
    expect(&ready, b"ready");
    let mut directory = directory::Client::new(views.pop().unwrap().into_untyped());
    let mut monitor = Client::connect(&mut directory, soon()).unwrap();
    available(&mut monitor, 1);
    let mut apps = Vec::new();
    let mut tests = Vec::new();
    for (view, role) in views.into_iter().zip(["app-a", "app-b"]) {
        let (test, theirs) = Channel::pair().unwrap();
        apps.push(spawn(
            b.handle("module/self").unwrap(),
            role,
            vec![
                ("services", view.into_untyped()),
                ("test", theirs.into_untyped()),
            ],
            &[("role", role)],
        ));
        tests.push(test);
    }
    for test in &tests {
        expect(test, b"ready");
        send(test, b"timeout");
    }
    for test in &tests {
        expect(test, b"timeout");
    }
    sys::log(
        "power events CPU: two real restricted apps; independent initial cursors and consumed wait timeouts PASS",
    );
    for test in &tests {
        send(test, b"change");
    }
    for test in &tests {
        expect(test, b"waiting");
    }
    sleep(20);
    GENERATION.store(2, Ordering::Release);
    let mut shared = None;
    for test in &tests {
        let reply = test.receive(soon()).unwrap();
        assert_eq!(reply.handle_count(), 0);
        let event = Event::decode(reply.bytes(), sys::clock()).unwrap();
        if let Some(first) = shared {
            assert_eq!(event, first);
        } else {
            shared = Some(event);
        }
        expect(test, b"changed");
    }
    let last = available(&mut monitor, 2);
    assert_eq!(Some(last), shared);
    assert_eq!(last.snapshot.unwrap().flags, 0);
    sys::log(
        "power events CPU: same real source revision wakes both apps with changed battery and charger validity PASS",
    );
    // Malformed attachment is closed; another app's pending stream stays live.
    let raw = connect(&mut directory);
    let (witness, cap) = Channel::pair().unwrap();
    let mut bytes = wire::watch_request(33, sys::after_ms(1000), 0, sys::after_ms(500)).unwrap();
    bytes[24] = 1;
    let mut message = Message::try_from_bytes(&bytes).unwrap();
    message.try_push_handle(cap.into_untyped()).unwrap();
    raw.try_send(message).unwrap();
    let reply = raw.receive(soon()).unwrap();
    let frame = Frame::parse(reply.bytes(), reply.handle_count()).unwrap();
    assert_eq!(
        i32::from_le_bytes(frame.body[..4].try_into().unwrap()),
        STATUS_MALFORMED
    );
    assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    drop(raw);
    send(&tests[0], b"stale");
    let end = sys::after_ms(18000);
    loop {
        match tests[0].receive(Deadline::IMMEDIATE) {
            Ok(m) => {
                assert_eq!(m.bytes(), b"stale");
                break;
            }
            Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(e) => panic!("stale progress {e:?}"),
        }
        send(&tests[1], b"describe");
        expect(&tests[1], b"described");
        assert!(sys::clock() < end);
        sleep(100);
    }
    let stale = read_watch(&mut monitor);
    assert_eq!(stale.availability, Availability::Stale);
    assert!(stale.snapshot.is_none());
    assert_eq!(stale.changed_fields(last), last.snapshot.unwrap().valid);
    sys::log(
        "power events CPU: real oldest-read expiry not refreshed by repeated source queries; pending app never blocks peer PASS",
    );
    GENERATION.store(3, Ordering::Release);
    for test in &tests {
        send(test, b"recover");
    }
    for test in &tests {
        expect(test, b"recovered");
    }
    let recovered = available(&mut monitor, 3);
    assert_eq!(recovered.availability, Availability::Available);
    HOLD.store(true, Ordering::Release);
    let end = sys::after_ms(2500);
    while HELD.load(Ordering::Acquire) == 0 {
        assert!(sys::clock() < end);
        sleep(5);
    }
    for test in &tests {
        send(test, b"loss");
    }
    for test in &tests {
        expect(test, b"lost");
    }
    let lost = read_watch(&mut monitor);
    assert_eq!(lost.availability, Availability::SourceLost);
    assert!(lost.snapshot.is_none());
    let count = QUERIES.load(Ordering::Acquire);
    HOLD.store(false, Ordering::Release);
    let end = sys::after_ms(500);
    while SENT.load(Ordering::Acquire) < count {
        assert!(sys::clock() < end);
        sleep(2);
    }
    sleep(1100);
    assert_eq!(QUERIES.load(Ordering::Acquire), count);
    assert_eq!(
        monitor.state(soon()),
        Err(ClientError::Status(STATUS_UNAVAILABLE))
    );
    for test in &tests {
        send(test, b"timeout");
    }
    for test in &tests {
        expect(test, b"timeout");
    }
    assert_eq!(status(&private, POWER_SUSPEND, 91), STATUS_UNSUPPORTED);
    sys::log(
        "power events CPU: source timeout delivers explicit loss; late reply cannot restore data or cause replay/suspend PASS",
    );
    for test in &tests {
        send(test, b"quit");
    }
    for app in apps {
        assert_eq!(app.wait_until(soon()), Ok(0));
    }
    assert_eq!(owner.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    assert_eq!(broker.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    client_loss_cases();
    invalid_source_case(&b);
    sys::log(
        "power events CPU: Watch acceptance PASS; no physical key/event/suspend or owner-drain claim",
    );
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
