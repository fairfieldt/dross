// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU guest only. Runs the actual powerd executable with a named fixed-data
//! SMC protocol test peer. No device, MMIO, PMGR, DMA or kernel suspend grant is
//! supplied; this verifies transport/policy and cannot accept M2 telemetry.
#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{rights, vm};
use dross_rt::{
    Error, Handle,
    deadline::{Deadline, Duration},
    launch,
    owned::{self, Channel, Memory, Message, Process},
    protocol::{frame::Frame, schema::*},
    sys,
};
use powerd::{
    battery::{self, Snapshot},
    smc, wire,
};
dross_rt::main!(main);

static CLOSE_SOURCE: AtomicBool = AtomicBool::new(false);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(2))
}
fn send(channel: &Channel, bytes: &[u8]) {
    channel
        .try_send(Message::try_from_bytes(bytes).unwrap())
        .unwrap();
}
fn rpc(channel: &Channel, op: u32, id: u64) -> Message {
    send(
        channel,
        &wire::request(op, id, sys::after_ms(1500)).unwrap(),
    );
    let reply = channel.receive(soon()).unwrap();
    let frame = Frame::parse(reply.bytes(), reply.handle_count()).unwrap();
    assert!(frame.header.supported(PROTOCOL_POWER, MAJOR_POWER));
    assert_eq!(
        (
            frame.header.kind,
            frame.header.ordinal,
            frame.header.request_id
        ),
        (KIND_REPLY, op, id)
    );
    assert_eq!(reply.handle_count(), 0);
    reply
}
fn status(reply: &Message) -> i32 {
    i32::from_le_bytes(reply.bytes()[32..36].try_into().unwrap())
}
fn state(channel: &Channel, id: u64) -> Option<Snapshot> {
    let reply = rpc(channel, POWER_STATE, id);
    match status(&reply) {
        STATUS_OK => Snapshot::decode(&reply.bytes()[36..]),
        STATUS_UNAVAILABLE => None,
        other => panic!("unexpected state {other}"),
    }
}
fn load(bytes: &[u8]) -> Memory {
    let size = (bytes.len() as u64 + 4095) & !4095;
    let image = Memory::create(size, 0).unwrap();
    let mapping = image.map(0, size, vm::READ | vm::WRITE).unwrap();
    // SAFETY: fresh private RAM mapping, source immutable, lengths checked above.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), mapping.address() as *mut u8, bytes.len());
    }
    mapping.unmap().unwrap();
    image
}
fn spawn(
    image: &Memory,
    source: Channel,
    status: Channel,
    control: Channel,
    ready: Channel,
) -> Process {
    let mut bootstrap = Message::try_from_bytes(b"@smc\n@status\n@control\n@ready\n").unwrap();
    for cap in [source, status, control, ready] {
        bootstrap
            .try_push_handle(
                cap.try_duplicate(rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER)
                    .unwrap()
                    .into_untyped(),
            )
            .unwrap();
    }
    assert_eq!(bootstrap.handle_count(), 4, "only explicit channel grants");
    launch::spawn(image.as_handle(), "powerd", bootstrap, Default::default()).unwrap()
}
fn snapshot() -> Snapshot {
    let mut sampler = smc::Sampler::new();
    let values = [
        64u32,
        12000,
        (-1500i16) as u16 as u32,
        3002,
        5000,
        5200,
        1,
        1,
        0,
        0,
        1,
    ];
    for (index, field) in smc::FIELDS.into_iter().enumerate() {
        assert_eq!(
            sampler.action(sys::clock()),
            Some(smc::Action::Metadata(field))
        );
        let info = [
            field.size,
            field.kind[0],
            field.kind[1],
            field.kind[2],
            field.kind[3],
            0x80,
        ];
        sampler.accept_metadata(Some(info), sys::clock());
        let raw = values[index].to_le_bytes();
        sampler.accept_read(Some(&raw[..field.size as usize]), sys::clock());
    }
    sampler.snapshot()
}
fn source_peer(channel: Channel) {
    while !CLOSE_SOURCE.load(Ordering::Acquire) {
        let message = match channel.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(message) => message,
            Err(Error::TimedOut) => continue,
            Err(error) => panic!("private test source {error:?}"),
        };
        let sequence = smc::parse_request(message.bytes(), message.handle_count()).unwrap();
        send(&channel, &smc::reply(sequence, snapshot()));
    }
    // Actual peer close, not a fabricated public unavailable response.
}
fn check(child: &Process, status_channel: Channel, control: Channel) {
    let until = sys::after_ms(3000);
    let observed = loop {
        if let Some(snapshot) = state(&status_channel, 91) {
            break snapshot;
        }
        assert!(sys::clock() < until, "actual service state deadline");
        dross_rt::thread::sleep(Duration::from_millis(20));
    };
    assert!(observed.usable(sys::clock()));
    assert_eq!(observed.valid, battery::FIELDS);
    assert_eq!(
        (
            observed.capacity_percent,
            observed.voltage_mv,
            observed.current_ma,
            observed.temperature_mc
        ),
        (64, 12000, -1500, 27000)
    );
    let description = rpc(&status_channel, POWER_DESCRIBE, 3);
    assert_eq!(status(&description), 0);
    assert_eq!(description.bytes().len(), 52);
    assert_eq!(
        u32::from_le_bytes(description.bytes()[40..44].try_into().unwrap()),
        0xb
    );
    assert_eq!(
        status(&rpc(&status_channel, POWER_SUSPEND, 73)),
        STATUS_DENIED
    );
    assert_eq!(status(&rpc(&control, POWER_SUSPEND, 2)), STATUS_UNSUPPORTED);
    sys::log("power CPU: actual service state/units/Describe and split suspend authority PASS");

    let (witness, attached) = Channel::pair().unwrap();
    let mut request = wire::request(POWER_STATE, 8, sys::after_ms(1000)).unwrap();
    request[24..26].copy_from_slice(&1u16.to_le_bytes());
    let mut message = Message::try_from_bytes(&request).unwrap();
    message.try_push_handle(attached.into_untyped()).unwrap();
    status_channel.try_send(message).unwrap();
    assert_eq!(
        status(&status_channel.receive(soon()).unwrap()),
        STATUS_MALFORMED
    );
    assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    // A header which cannot fit the bounded request closes only this peer.
    send(&status_channel, &[0; 41]);
    assert_eq!(
        status_channel.receive(soon()).unwrap_err(),
        Error::PeerClosed
    );
    assert!(state(&control, 1).is_some());
    assert_eq!(child.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    sys::log(
        "power CPU: attached capability closed; malformed peer isolated; other endpoint live PASS",
    );

    CLOSE_SOURCE.store(true, Ordering::Release);
    let until = sys::after_ms(3500);
    loop {
        if state(&control, 5).is_none() {
            break;
        }
        assert!(
            sys::clock() < until,
            "owner disconnect unavailable deadline"
        );
        dross_rt::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(status(&rpc(&control, POWER_SUSPEND, 6)), STATUS_UNSUPPORTED);
    assert_eq!(child.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    sys::log(
        "power CPU: actual source peer close gives unavailable, service retained, no sleep PASS",
    );
}
fn main(boot: Handle) -> i32 {
    // Initial CPU fixture gets the kernel's audit bootstrap; only this trusted
    // harness holds system-exit. The powerd child receives the four channels.
    let initial = unsafe { owned::OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(initial.as_handle(), soon()).unwrap();
    let system = seed.take_handle(1).expect("fixture system exit");
    let image = load(include_bytes!(env!("POWERD_TEST_IMAGE")));
    let (source_client, source_server) = Channel::pair().unwrap();
    let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        source_peer(source_server)
    })
    .unwrap();
    let (status_client, status_server) = Channel::pair().unwrap();
    let (control_client, control_server) = Channel::pair().unwrap();
    let (ready, report) = Channel::pair().unwrap();
    let child = spawn(&image, source_client, status_server, control_server, report);
    let message = ready.receive(soon()).unwrap();
    assert_eq!(message.bytes(), b"ready");
    assert_eq!(message.handle_count(), 0);
    check(&child, status_client, control_client);
    worker.join().unwrap();
    sys::log("power CPU: native process/transport PASS; no M2 hardware or sleep acceptance");
    sys::system_exit(system.as_handle().as_raw(), 0)
}
