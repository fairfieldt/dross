//! CPU guest ONLY: real powerd+statecheck processes and fixed-data test source.
//! No device/SMC/PMGR/DMA/suspend grant is supplied to either child.
#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::vm;
use dross_rt::{
    Error, Handle,
    deadline::{Deadline, Duration},
    launch,
    owned::{self, Channel, Memory, Message, Process},
    sys,
};
use power_statecheck::Operation;
use powerd::{
    battery::{self, Snapshot},
    smc, wire,
};
dross_rt::main!(main);
static STOP: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(1);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(2))
}
fn send(channel: &Channel, message: Message) {
    channel.try_send(message).unwrap();
}
fn load(bytes: &[u8]) -> Memory {
    let size = (bytes.len() as u64 + 4095) & !4095;
    let memory = Memory::create(size, 0).unwrap();
    let map = memory.map(0, size, vm::READ | vm::WRITE).unwrap();
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), map.address() as *mut u8, bytes.len());
    }
    map.unmap().unwrap();
    memory
}
fn spawn(image: &Memory, name: &str, channels: alloc::vec::Vec<(&str, Channel)>) -> Process {
    let mut text = alloc::string::String::new();
    for (name, _) in &channels {
        text.push('@');
        text.push_str(name);
        text.push('\n');
    }
    let mut seed = Message::try_from_bytes(text.as_bytes()).unwrap();
    for (_, channel) in channels {
        seed.try_push_handle(channel.into_untyped()).unwrap();
    }
    launch::spawn(image.as_handle(), name, seed, Default::default()).unwrap()
}
fn source(channel: Channel) {
    while !STOP.load(Ordering::Acquire) {
        let request = match channel.receive(Deadline::from_now(Duration::from_millis(50))) {
            Ok(v) => v,
            Err(Error::TimedOut) => continue,
            Err(e) => panic!("CPU source {e:?}"),
        };
        let sequence = smc::parse_request(request.bytes(), request.handle_count()).unwrap();
        let now = sys::clock();
        let fixed = Snapshot {
            valid: battery::FIELDS,
            flags: battery::CHARGER_PRESENT | battery::CHARGER_CAPABLE | battery::ADAPTER_ONLINE,
            started_ns: now,
            finished_ns: now,
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            capacity_percent: 64,
            voltage_mv: 12000,
            current_ma: -900,
            temperature_mc: 33000,
            full_charge_mah: 5000,
            design_charge_mah: 5200,
        };
        send(
            &channel,
            Message::try_from_bytes(&smc::reply(sequence, fixed)).unwrap(),
        );
    }
}
fn main(boot: Handle) -> i32 {
    let initial: owned::OwnedHandle = unsafe { owned::OwnedHandle::from_raw(boot) };
    let mut seed = owned::receive(initial.as_handle(), soon()).unwrap();
    let system = seed.take_handle(1).unwrap();
    let owner = load(include_bytes!(env!("POWERD_TEST_IMAGE")));
    let client = load(include_bytes!(env!("POWER_STATECHECK_IMAGE")));
    let (smc_client, smc_peer) = Channel::pair().unwrap();
    let worker =
        dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || source(smc_peer))
            .unwrap();
    let (status, service) = Channel::pair().unwrap();
    let (ready, signal) = Channel::pair().unwrap();
    let power = spawn(
        &owner,
        "powerd",
        alloc::vec![("smc", smc_client), ("status", service), ("ready", signal)],
    );
    let r = ready.receive(soon()).unwrap();
    assert_eq!(r.bytes(), b"ready");
    assert_eq!(r.handle_count(), 0);
    let child = spawn(&client, "power-statecheck", alloc::vec![("status", status)]);
    assert_eq!(
        child.wait_until(Deadline::from_now(Duration::from_secs(30))),
        Ok(0)
    );
    assert!(GENERATION.load(Ordering::Relaxed) >= 3);
    assert_eq!(power.wait_until(Deadline::IMMEDIATE), Err(Error::TimedOut));
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    sys::log(
        "power-statecheck CPU: actual client+powerd status transport and two fixed-data generations PASS; no M2 telemetry acceptance",
    );

    // A real extra capability in an otherwise valid Describe reply must be
    // closed by the client and fail its acceptance. No unsupported request is sent.
    let (status, peer) = Channel::pair().unwrap();
    let child = spawn(
        &client,
        "power-statecheck-negative",
        alloc::vec![("status", status)],
    );
    let request = peer.receive(soon()).unwrap();
    let decoded = wire::decode(request.bytes(), request.handle_count(), sys::clock()).unwrap();
    assert_eq!(decoded.ordinal, Operation::Describe.ordinal());
    let response = wire::respond(decoded, None, sys::clock(), false);
    let mut bytes = response.bytes().to_vec();
    bytes[24..26].copy_from_slice(&1u16.to_le_bytes());
    let (witness, unexpected) = Channel::pair().unwrap();
    let mut reply = Message::try_from_bytes(&bytes).unwrap();
    reply.try_push_handle(unexpected.into_untyped()).unwrap();
    send(&peer, reply);
    assert_eq!(child.wait_until(soon()), Ok(3));
    assert_eq!(witness.receive(soon()).unwrap_err(), Error::PeerClosed);
    sys::log("power-statecheck CPU: unexpected reply attachment closed and acceptance failed PASS");
    sys::log(
        "power-statecheck CPU: PASS; fixed-data transport gate only, no hardware/sleep acceptance",
    );
    sys::system_exit(system.as_handle().as_raw(), 0)
}
