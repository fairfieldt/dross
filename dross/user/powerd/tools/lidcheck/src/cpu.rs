//! Actual Directory, powerd, public Client and fixed sole-owner lid Service.
//! Synthetic source and ordinary channels only; no MMIO, disk or sleep grant.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, sync::Arc, vec, vec::Vec};
use apple_smc::lid::{self, Action, Command, Completion, Fault, Source};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_rt::{
    Error, Handle, Lock,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
    protocol::{bootstrap::Builder as Seed, directory, schema::*},
    sys, thread,
};
use powerd::{
    battery::{self, Snapshot},
    client::{Client, ClientError},
    smc,
};
dross_rt::main!(main);
static STOP: AtomicBool = AtomicBool::new(false);
static META: AtomicU32 = AtomicU32::new(0);
static READ: AtomicU32 = AtomicU32::new(0);
static RAW: AtomicU32 = AtomicU32::new(0);
static DELAY: AtomicU32 = AtomicU32::new(0);
static BAD_META: AtomicBool = AtomicBool::new(false);
fn sleep(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_millis(1900))
}
fn send(c: &Channel, bytes: &[u8]) {
    c.try_send(Message::try_from_bytes(bytes).unwrap()).unwrap();
}
fn spawn(image: Handle, name: &str, caps: Vec<(&str, OwnedHandle)>) -> Process {
    let mut text = String::new();
    for (key, _) in &caps {
        text.push_str(&format!("@{key}\n"));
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
        valid: battery::FIELDS,
        generation,
        started_ns: now,
        finished_ns: now,
        flags: battery::CHARGER_PRESENT,
        capacity_percent: 64,
        voltage_mv: 12000,
        current_ma: -900,
        temperature_mc: 33000,
        full_charge_mah: 5000,
        design_charge_mah: 5200,
    }
}
struct Synthetic;
impl Source for Synthetic {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
        assert!(sys::clock() < deadline);
        Ok(match command.action() {
            Action::Metadata => {
                // Every accepted private query has its own intrinsic ~1 s
                // lifetime even when its public waiter requested only300 ms.
                assert!(deadline - sys::clock() > 700_000_000);
                META.fetch_add(1, Ordering::SeqCst);
                sleep(DELAY.swap(0, Ordering::SeqCst) as u64);
                Completion::Metadata([
                    if BAD_META.load(Ordering::SeqCst) {
                        4
                    } else {
                        1
                    },
                    b'u',
                    b'i',
                    b'8',
                    b' ',
                    0x80,
                ])
            }
            Action::Read => {
                READ.fetch_add(1, Ordering::SeqCst);
                Completion::Value(RAW.load(Ordering::SeqCst) as u8)
            }
        })
    }
}
fn battery(c: Channel) {
    let mut generation = 0;
    while !STOP.load(Ordering::Acquire) {
        match c.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(message) => {
                let id = smc::parse_request(message.bytes(), message.handle_count()).unwrap();
                generation += 1;
                send(&c, &smc::reply(id, sample(generation)));
            }
            Err(Error::TimedOut) => (),
            Err(error) => panic!("battery {error:?}"),
        }
    }
}
fn lid_service(c: Channel) {
    let mut service = lid::Service::new(c.into_raw()).unwrap();
    while !STOP.load(Ordering::Acquire) {
        service.step(&mut Synthetic);
        sleep(1);
    }
}
struct Case {
    power: Process,
    broker: Process,
    view: Option<Channel>,
    report_view: Option<Channel>,
    battery: thread::JoinHandle,
    owner: Option<thread::JoinHandle>,
}
fn start(b: &Bootstrap, route: bool, hostile: Option<u32>) -> Case {
    let mut seed = Seed::new();
    let (admin, broker_admin) = Channel::pair().unwrap();
    seed.try_handle(
        "admin/power",
        PROTOCOL_DIRECTORY,
        broker_admin.into_untyped(),
    )
    .ok()
    .unwrap();
    let mut views = Vec::new();
    for name in ["reader", "reporter"] {
        let (view, endpoint) = Channel::pair().unwrap();
        seed.try_handle(
            &format!("view/{name}"),
            PROTOCOL_DIRECTORY,
            endpoint.into_untyped(),
        )
        .ok()
        .unwrap();
        let rules = directory::encode_rules(&[directory::Rule {
            name: "power".into(),
            protocol: PROTOCOL_POWER,
            rights: directory::ENDPOINT_RIGHTS,
        }])
        .unwrap();
        seed.try_value(&format!("rules/{name}"), &rules).unwrap();
        views.push(view);
    }
    let broker = launch::spawn(
        unsafe { BorrowedHandle::<MemoryObject>::from_raw(b.handle("module/serviced").unwrap()) },
        "lidcheck-directory",
        seed.build().ok().unwrap(),
        Default::default(),
    )
    .unwrap();
    let (battery_client, battery_server) = Channel::pair().unwrap();
    let battery = thread::spawn_joinable(thread::ANY_CPU, move || battery(battery_server)).unwrap();
    let (ready, ready_server) = Channel::pair().unwrap();
    let mut caps = vec![
        ("smc", battery_client.into_untyped()),
        ("services/broker-admin", admin.into_untyped()),
        ("ready", ready_server.into_untyped()),
    ];
    let owner = if route {
        let (client, server) = Channel::pair().unwrap();
        caps.push(("lid", client.into_untyped()));
        Some(
            thread::spawn_joinable(thread::ANY_CPU, move || {
                if let Some(kind) = hostile {
                    adversary(server, kind);
                } else {
                    lid_service(server);
                }
            })
            .unwrap(),
        )
    } else {
        None
    };
    let power = spawn(b.handle("module/powerd").unwrap(), "powerd", caps);
    let message = ready.receive(soon()).unwrap();
    assert_eq!(message.bytes(), b"ready");
    assert_eq!(message.handle_count(), 0);
    Case {
        power,
        broker,
        view: Some(views.remove(0)),
        report_view: Some(views.remove(0)),
        battery,
        owner,
    }
}
impl Case {
    fn clients(&mut self) -> (Client, Client) {
        let mut directory = directory::Client::new(self.view.take().unwrap().into_untyped());
        let a = Client::connect(&mut directory, soon()).unwrap();
        let b = Client::connect(&mut directory, soon()).unwrap();
        (a, b)
    }
    fn reporter(&mut self, b: &Bootstrap, expected: i64) {
        let child = spawn(
            b.handle("module/reporter").unwrap(),
            "power-lidcheck",
            vec![("services", self.report_view.take().unwrap().into_untyped())],
        );
        assert_eq!(
            child.wait_until(Deadline::from_now(Duration::from_secs(16))),
            Ok(expected)
        );
    }
    fn finish(self) {
        assert_eq!(
            self.power.wait_until(Deadline::IMMEDIATE),
            Err(Error::TimedOut)
        );
        let status = self.broker.wait_until(Deadline::IMMEDIATE);
        assert!(matches!(status, Ok(0) | Err(Error::TimedOut)));
        STOP.store(true, Ordering::Release);
        self.battery.join().unwrap();
        if let Some(owner) = self.owner {
            owner.join().unwrap();
        }
        STOP.store(false, Ordering::Release);
    }
}
fn fresh(client: &mut Client) -> Snapshot {
    let until = sys::after_ms(1900);
    loop {
        match client.state(soon()) {
            Ok(state) => return state,
            Err(ClientError::Status(STATUS_UNAVAILABLE)) if sys::clock() < until => sleep(5),
            result => panic!("fresh battery {result:?}"),
        }
    }
}
fn wait_meta(previous: u32) {
    let until = sys::after_ms(1000);
    while META.load(Ordering::SeqCst) == previous {
        assert!(sys::clock() < until);
        sleep(1);
    }
}
fn good(b: &Bootstrap) {
    let mut case = start(b, true, None);
    let (mut a, mut peer) = case.clients();
    for c in [&mut a, &mut peer] {
        assert_eq!(c.describe(soon()).unwrap().operations, 0x1b);
        fresh(c);
    }
    let before = META.load(Ordering::SeqCst);
    assert_eq!(
        a.lid_state(Deadline::from_now(Duration::from_millis(150))),
        Err(ClientError::Status(STATUS_TIMED_OUT))
    );
    assert!(!a.retired());
    a.describe(soon()).unwrap();
    assert_eq!(META.load(Ordering::SeqCst), before);
    sys::log(
        "power lid CPU: consumed tiny wait sends no private query and same public endpoint is reusable PASS",
    );

    let read_before = READ.load(Ordering::SeqCst);
    DELAY.store(200, Ordering::SeqCst);
    let result = Arc::new(Lock::new(None));
    let output = result.clone();
    let done = Arc::new(AtomicBool::new(false));
    let ended = done.clone();
    let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let state = a.lid_state(soon());
        output.with(|slot| *slot = Some((a, state)));
        ended.store(true, Ordering::Release);
    })
    .unwrap();
    wait_meta(before);
    peer.describe(soon()).unwrap();
    let battery = fresh(&mut peer);
    let event = peer
        .watch(Deadline::from_now(Duration::from_millis(150)), soon())
        .unwrap();
    assert!(event.snapshot.unwrap().generation >= battery.generation);
    assert!(!done.load(Ordering::Acquire));
    let second = peer.lid_state(soon()).unwrap();
    worker.join().unwrap();
    let (mut a, first) = result.with(Option::take).unwrap();
    let first = first.unwrap();
    assert!(!first.closed && !second.closed);
    assert!(second.started_ns >= first.finished_ns);
    assert_eq!(META.load(Ordering::SeqCst), before + 2);
    assert_eq!(READ.load(Ordering::SeqCst), read_before + 2);
    sys::log(
        "power lid CPU: actual two-client queries serialize fresh captures while peer Describe State Watch progress PASS",
    );

    // This query is accepted (300ms public budget), but synthetic metadata
    // lasts400ms. Its caller times out and closes; the intrinsic1s query must
    // still finish exactly once, then the next independent caller succeeds.
    let before = META.load(Ordering::SeqCst);
    let reads = READ.load(Ordering::SeqCst);
    RAW.store(255, Ordering::SeqCst);
    DELAY.store(400, Ordering::SeqCst);
    let result = Arc::new(Lock::new(None));
    let output = result.clone();
    let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let result = a.lid_state(Deadline::from_now(Duration::from_millis(300)));
        assert!(matches!(
            result,
            Err(ClientError::OutcomeUnknown(
                Error::TimedOut | Error::PeerClosed
            ))
        ));
        assert!(a.retired());
        output.with(|slot| *slot = Some(()));
    })
    .unwrap();
    wait_meta(before);
    peer.describe(soon()).unwrap();
    fresh(&mut peer);
    worker.join().unwrap();
    assert!(result.with(Option::take).is_some());
    assert!(peer.lid_state(soon()).unwrap().closed);
    assert_eq!(META.load(Ordering::SeqCst), before + 2);
    assert_eq!(READ.load(Ordering::SeqCst), reads + 2);
    peer.describe(soon()).unwrap();
    fresh(&mut peer);
    sys::log(
        "power lid CPU: abandoned short public caller cannot shorten cancel replay or poison intrinsic private query; next client healthy PASS",
    );
    case.reporter(b, 0);
    drop(peer);
    case.finish();
}
fn unavailable(b: &Bootstrap) {
    BAD_META.store(true, Ordering::SeqCst);
    let before = META.load(Ordering::SeqCst);
    let reads = READ.load(Ordering::SeqCst);
    let mut case = start(b, true, None);
    let (mut a, mut peer) = case.clients();
    assert_eq!(
        a.lid_state(soon()),
        Err(ClientError::Status(STATUS_UNAVAILABLE))
    );
    assert_eq!(
        peer.lid_state(soon()),
        Err(ClientError::Status(STATUS_UNAVAILABLE))
    );
    assert_eq!(a.describe(soon()).unwrap().operations, 0x1b);
    fresh(&mut peer);
    assert_eq!(META.load(Ordering::SeqCst), before + 1);
    assert_eq!(READ.load(Ordering::SeqCst), reads);
    case.reporter(b, 2);
    drop(a);
    drop(peer);
    case.finish();
    BAD_META.store(false, Ordering::SeqCst);
    sys::log(
        "power lid CPU: wrong metadata stays Unavailable without READ or fabricated Open while battery clients remain healthy PASS",
    );
}
fn absent(b: &Bootstrap) {
    let mut case = start(b, false, None);
    let (mut a, mut peer) = case.clients();
    assert_eq!(a.describe(soon()).unwrap().operations, 0xb);
    assert_eq!(
        a.lid_state(soon()),
        Err(ClientError::Status(STATUS_UNSUPPORTED))
    );
    assert!(!a.retired());
    peer.describe(soon()).unwrap();
    fresh(&mut peer);
    case.reporter(b, 2);
    drop(a);
    drop(peer);
    case.finish();
    sys::log(
        "power lid CPU: absent route clears additive Describe bit and returns Unsupported without changing battery protocol PASS",
    );
}
fn adversary(c: Channel, kind: u32) {
    let message = c.receive(soon()).unwrap();
    let mut request =
        powerd::lid::Request::decode(message.bytes(), message.handle_count(), sys::clock())
            .unwrap();
    if kind == 2 {
        sleep(1100);
    } else {
        let now = sys::clock();
        if kind == 0 {
            request.id += 1;
        }
        let bytes = powerd::lid::Reply {
            status: powerd::lid::Status::Ok,
            sample: Some(powerd::lid::Sample {
                raw: 0,
                started_ns: now,
                finished_ns: now,
            }),
        }
        .encode(request);
        let mut message = Message::try_from_bytes(&bytes).unwrap();
        let witness = if kind == 1 {
            let (witness, extra) = Channel::pair().unwrap();
            message.try_push_handle(extra.into_untyped()).unwrap();
            Some(witness)
        } else {
            None
        };
        c.try_send(message).unwrap();
        if let Some(witness) = witness {
            assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
        }
    }
    // powerd retains the invalid/lost source endpoint. It does not resend a
    // query, reconnect it, or equate source loss with owner quiescence.
    assert_eq!(
        c.receive(Deadline::from_now(Duration::from_millis(150)))
            .unwrap_err(),
        Error::TimedOut
    );
    while !STOP.load(Ordering::Acquire) {
        sleep(5);
    }
}
fn lost(b: &Bootstrap) {
    for kind in 0..3 {
        let mut case = start(b, true, Some(kind));
        let (mut a, mut peer) = case.clients();
        assert_eq!(
            a.lid_state(soon()),
            Err(ClientError::Status(STATUS_UNAVAILABLE))
        );
        assert_eq!(
            a.lid_state(soon()),
            Err(ClientError::Status(STATUS_UNAVAILABLE))
        );
        assert!(!a.retired());
        assert_eq!(peer.describe(soon()).unwrap().operations, 0x1b);
        fresh(&mut peer);
        sleep(180);
        drop(a);
        drop(peer);
        case.finish();
    }
    sys::log(
        "power lid CPU: private correlation attachment and accepted-send timeout isolate source with retained endpoint and no replay PASS",
    );
}
fn extra(b: &Bootstrap) {
    let (services, endpoint) = Channel::pair().unwrap();
    let (witness, extra) = Channel::pair().unwrap();
    let child = spawn(
        b.handle("module/reporter").unwrap(),
        "lidcheck-extra",
        vec![
            ("services", endpoint.into_untyped()),
            ("hardware", extra.into_untyped()),
        ],
    );
    assert_eq!(child.wait_until(soon()), Ok(3));
    assert_eq!(services.receive(soon()).unwrap_err(), Error::PeerClosed);
    assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    let memory: OwnedHandle = unsafe { OwnedHandle::from_raw(sys::mem_create(4096, 0).unwrap()) };
    assert!(matches!(
        powerd::lid::SourceClient::new(memory),
        Err(Error::AccessDenied)
    ));
    sys::log(
        "power lid CPU: reporter refuses extra authority and private source requires actual Channel type PASS",
    );
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    absent(&b);
    good(&b);
    unavailable(&b);
    lost(&b);
    extra(&b);
    sys::log(
        "power lid CPU: PASS actual native common API pipeline with synthetic source only; no hardware lid transition or sleep claim",
    );
    0
}
