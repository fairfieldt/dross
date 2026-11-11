//! CPU fixture only. Real Directory/powerd/reporter, synthetic source data and
//! ordinary channels; no SMC, device, filesystem, DMA or sleep grant.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{BorrowedHandle, Channel, MemoryObject, Message, OwnedHandle, Process},
    protocol::{bootstrap::Builder as Seed, directory, schema::*},
    sys, thread,
};
use powerd::{
    battery::{self, Snapshot},
    smc,
};
dross_rt::main!(main);
static STOP: AtomicBool = AtomicBool::new(false);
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
fn source(c: Channel, once: bool) {
    let mut generation = 0;
    while !STOP.load(Ordering::Acquire) {
        let request = match c.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(message) => message,
            Err(Error::TimedOut) => continue,
            Err(error) => panic!("fixed source {error:?}"),
        };
        let id = smc::parse_request(request.bytes(), request.handle_count()).unwrap();
        generation += 1;
        send(&c, &smc::reply(id, sample(generation)));
        if once {
            return;
        }
    }
}
fn run_case(b: &Bootstrap, once: bool) {
    let mut seed = Seed::new();
    let (admin, broker_admin) = Channel::pair().unwrap();
    seed.try_handle(
        "admin/power",
        PROTOCOL_DIRECTORY,
        broker_admin.into_untyped(),
    )
    .ok()
    .unwrap();
    let (view, broker_view) = Channel::pair().unwrap();
    seed.try_handle(
        "view/reader",
        PROTOCOL_DIRECTORY,
        broker_view.into_untyped(),
    )
    .ok()
    .unwrap();
    let rules = directory::encode_rules(&[directory::Rule {
        name: "power".into(),
        protocol: PROTOCOL_POWER,
        rights: directory::ENDPOINT_RIGHTS,
    }])
    .unwrap();
    seed.try_value("rules/reader", &rules).unwrap();
    let broker = launch::spawn(
        unsafe { BorrowedHandle::<MemoryObject>::from_raw(b.handle("module/serviced").unwrap()) },
        "watchcheck-directory",
        seed.build().ok().unwrap(),
        Default::default(),
    )
    .unwrap();
    let (source_client, source_server) = Channel::pair().unwrap();
    let worker =
        thread::spawn_joinable(thread::ANY_CPU, move || source(source_server, once)).unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let power = spawn(
        b.handle("module/powerd").unwrap(),
        "powerd",
        vec![
            ("smc", source_client.into_untyped()),
            ("services/broker-admin", admin.into_untyped()),
            ("ready", report.into_untyped()),
        ],
    );
    let message = ready.receive(soon()).unwrap();
    assert_eq!(message.bytes(), b"ready");
    assert_eq!(message.handle_count(), 0);
    let reporter = spawn(
        b.handle("module/reporter").unwrap(),
        "power-watchcheck",
        vec![("services", view.into_untyped())],
    );
    assert_eq!(
        reporter.wait_until(Deadline::from_now(Duration::from_secs(34))),
        Ok(if once { 2 } else { 0 })
    );
    let power_status = power.wait_until(Deadline::IMMEDIATE);
    let broker_status = broker.wait_until(Deadline::IMMEDIATE);
    dross_rt::println!("watchcheck CPU: power={power_status:?} Directory={broker_status:?}");
    assert_eq!(power_status, Err(Error::TimedOut));
    // The reporter closes its Directory view after two CONNECTs. That generic
    // broker may exit0; the OPWR sessions remain independent of its lifetime.
    // This establishes no physical owner-stop or hardware drain proof.
    assert!(matches!(broker_status, Ok(0) | Err(Error::TimedOut)));
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    STOP.store(false, Ordering::Release);
    sys::log(if once {
        "power-watchcheck CPU: actual reporter returns Unavailable on terminal source loss; owner retained PASS"
    } else {
        "power-watchcheck CPU: actual reporter two independent sessions, fresh generations and reusable timeout PASS"
    });
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    run_case(&b, false);
    run_case(&b, true);
    // Extra authority must be closed before any Directory call is made.
    let (services, endpoint) = Channel::pair().unwrap();
    let (witness, extra) = Channel::pair().unwrap();
    let child = spawn(
        b.handle("module/reporter").unwrap(),
        "watchcheck-extra",
        vec![
            ("services", endpoint.into_untyped()),
            ("hardware", extra.into_untyped()),
        ],
    );
    assert_eq!(child.wait_until(soon()), Ok(3));
    assert_eq!(services.receive(soon()).unwrap_err(), Error::PeerClosed);
    assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    sys::log(
        "power-watchcheck CPU: actual reporter refuses/closes extra bootstrap authority before Directory request PASS",
    );
    sys::log(
        "power-watchcheck CPU: PASS filesystem-free synthetic-source gate; no physical transition or owner drain claim",
    );
    0
}
