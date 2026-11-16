// SPDX-License-Identifier: GPL-2.0-or-later
//! Native CPU/kernel broker fixture, with an explicit synthetic test backend.
//! No Apple hardware, DMA allocator, shader or firmware execution occurs.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_agx_service::wire::{self, Bind, Op, Point, Reply, Request, RequestPacket};
use dross_abi::{Error, rights, vm};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::{self, Channel, Memory, Message, OwnedHandle},
    sys,
};
#[path = "broker_backend.rs"]
mod backend;
#[path = "../src/broker.rs"]
mod broker;
#[path = "../src/rpc.rs"]
mod rpc;
#[path = "../src/service.rs"]
mod service;
use backend::Cpu;
use broker::{Broker, Native, Role, State};
dross_rt::main!(main);

fn limit() -> Deadline {
    Deadline::from_now(Duration::from_secs(1))
}
fn native() -> Native {
    Native {
        event: sys::notify_create().unwrap(),
    }
}
fn pump(b: &mut Broker<Cpu>, n: usize) {
    for _ in 0..n {
        b.step(sys::clock());
    }
}
fn setup() -> (Broker<Cpu>, Channel) {
    let mut cpu = Cpu::new();
    cpu.native_memory = true;
    let mut b = Broker::new(cpu, native()).ok().unwrap();
    let (client, server) = Channel::pair().unwrap();
    b.add_factory(Native::adopt(server.into_untyped()).ok().unwrap())
        .ok()
        .unwrap();
    (b, client)
}
fn cleanup(b: &mut Broker<Cpu>) {
    b.backend_mut().quiescent = true;
    let realms: Vec<_> = b.peers().map(|p| p.realm).collect();
    for realm in realms {
        b.owner_release_after_quiescence(realm).unwrap();
    }
    assert_eq!(b.admitted(), 0);
    assert_eq!(b.retained_rpc_bytes(), 0);
    assert!(b.backend_mut().all_released());
}
fn connect(b: &mut Broker<Cpu>, factory: &Channel) -> Channel {
    factory
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    pump(b, 1);
    let mut reply = factory.receive(limit()).unwrap();
    assert_eq!(reply.bytes(), &[0; 8]);
    assert_eq!(reply.handle_count(), 1);
    let endpoint = Native::adopt(reply.take_handle(0).unwrap()).ok().unwrap();
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            endpoint.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )
    .unwrap();
    assert_eq!(info[0], 2);
    assert_eq!(
        info[1],
        (rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER) as u64
    );
    endpoint
}
fn send(channel: &Channel, id: u64, request: Request) -> Channel {
    let encoded = wire::encode_request(&RequestPacket {
        request_id: id,
        request,
    })
    .unwrap();
    let mut message = Message::try_from_bytes(&encoded.channel_bytes().unwrap()).unwrap();
    let (reader, writer) = Channel::pair().unwrap();
    message.try_push_handle(writer.into_untyped()).unwrap();
    if encoded.header.body_memory {
        let size = (encoded.body.len() as u64 + 4095) & !4095;
        let memory = Memory::create(size, 0).unwrap();
        let mapping = memory.map(0, size, vm::READ | vm::WRITE).unwrap();
        // SAFETY: fresh writable fixture mapping and initialized local bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(
                encoded.body.as_ptr(),
                mapping.address() as *mut u8,
                encoded.body.len(),
            );
        }
        mapping.unmap().unwrap();
        message
            .try_push_handle(
                memory
                    .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
                    .unwrap()
                    .into_untyped(),
            )
            .unwrap();
    }
    channel.try_send(message).unwrap();
    reader
}
fn result(reply: &Channel, id: u64, op: Op) -> Result<Reply, i32> {
    let message = reply.receive(limit()).unwrap();
    assert_eq!(message.handle_count(), 0);
    let packet = wire::decode_reply(message.bytes()).unwrap();
    assert_eq!(packet.request_id, id);
    assert_eq!(packet.op, op);
    packet.result
}
fn cap_checks() {
    let memory = Memory::create(4096, 0).unwrap();
    let failure = Native::adopt(memory.into_untyped()).err().unwrap();
    assert_eq!(failure.errno, -22);
    assert!(failure.endpoint.try_into_memory().is_ok());
    let (_, server) = Channel::pair().unwrap();
    let readonly = server
        .try_duplicate(rights::READ | rights::TRANSFER)
        .unwrap();
    let failure = Native::adopt(readonly.into_untyped()).err().unwrap();
    assert_eq!(failure.errno, -22);
    let mut cpu = Cpu::new();
    cpu.ready = false;
    let mut b = Broker::new(cpu, native()).ok().unwrap();
    assert_eq!(b.add_factory(server).err().unwrap().errno, -95);
    assert_eq!(b.admitted(), 0);
    sys::log("agx broker: actual bootstrap type/rights and operational admission passed");
}
/// The owner sleeps on one notification between passes. A factory CONNECT, and
/// a renderer endpoint's closure, must each end that sleep without a timed pass.
fn arrivals_wake_the_owner() {
    let event = sys::notify_create().unwrap();
    let mut cpu = Cpu::new();
    cpu.native_memory = true;
    let mut b = Broker::new(cpu, Native { event }).ok().unwrap();
    let (factory, server) = Channel::pair().unwrap();
    b.add_factory(Native::adopt(server.into_untyped()).ok().unwrap())
        .ok()
        .unwrap();
    assert_eq!(sys::notify_wait(event, sys::clock()), Err(Error::TimedOut));
    factory
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    assert_eq!(sys::notify_wait(event, sys::clock()), Ok(1));
    pump(&mut b, 1);
    let mut reply = factory.receive(limit()).unwrap();
    let renderer = Native::adopt(reply.take_handle(0).unwrap()).ok().unwrap();
    let _ = sys::notify_wait(event, sys::clock());
    assert!(!b.has_pending_work());
    drop(renderer);
    assert_eq!(sys::notify_wait(event, sys::clock()), Ok(1));
    pump(&mut b, 2);
    cleanup(&mut b);
    sys::log("agx broker: endpoint arrivals and closure wake the owner");
}
fn namespaces_and_waits() {
    let (mut b, factory) = setup();
    let a = connect(&mut b, &factory);
    let c = connect(&mut b, &factory);
    let ar = send(&a, 90, Request::SyncCreate { signaled: false });
    let cr = send(&c, 3, Request::SyncCreate { signaled: true });
    pump(&mut b, 3);
    let Reply::SyncCreated(asyn) = result(&ar, 90, Op::SyncCreate).unwrap() else {
        panic!()
    };
    let Reply::SyncCreated(csyn) = result(&cr, 3, Op::SyncCreate).unwrap() else {
        panic!()
    };
    assert_eq!(asyn, csyn);
    let timeout = send(
        &a,
        2,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: asyn,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 0,
        },
    );
    let ready = send(
        &c,
        1,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: csyn,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: 0,
        },
    );
    pump(&mut b, 3);
    assert_eq!(result(&timeout, 2, Op::SyncWait), Err(-62));
    assert_eq!(
        result(&ready, 1, Op::SyncWait),
        Ok(Reply::Wait { first_signaled: 0 })
    );
    let alias = a
        .try_duplicate(
            rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER,
        )
        .unwrap();
    let wait = send(
        &a,
        91,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: asyn,
                value: 0
            }],
            flags: 3,
            absolute_timeout_ns: sys::after_ms(2000) as i64,
        },
    );
    pump(&mut b, 3);
    assert_eq!(
        wait.receive(Deadline::IMMEDIATE).err(),
        Some(Error::TimedOut)
    );
    let signal = send(
        &alias,
        4,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: asyn,
                value: 0
            }],
        },
    );
    pump(&mut b, 6);
    assert_eq!(result(&signal, 4, Op::SyncSignal), Ok(Reply::Empty));
    assert_eq!(
        result(&wait, 91, Op::SyncWait),
        Ok(Reply::Wait { first_signaled: 0 })
    );
    assert_eq!(a.receive(Deadline::IMMEDIATE).err(), Some(Error::TimedOut));
    let large = send(
        &a,
        5,
        Request::VmBind {
            vm: 99,
            binds: (0..wire::MAX_ARRAY)
                .map(|n| Bind {
                    flags: 6,
                    bo: 1,
                    offset: 0,
                    bytes: wire::GRANULE,
                    address: (1 << 33) + n as u64 * wire::GRANULE,
                })
                .collect(),
        },
    );
    pump(&mut b, 3);
    assert_eq!(result(&large, 5, Op::VmBind), Err(-2));
    assert_eq!(b.peers().filter(|p| p.role == Role::Renderer).count(), 2);
    cleanup(&mut b);
    sys::log(
        "agx broker: fresh realms, DUP alias, unordered IDs, deferred waits and >64KiB snapshot passed",
    );
}
fn memory_grants() {
    let (mut b, factory) = setup();
    let a = connect(&mut b, &factory);
    let c = connect(&mut b, &factory);
    let created = send(
        &a,
        1,
        Request::BoCreate {
            size: wire::GRANULE,
            flags: 0,
            vm: 0,
        },
    );
    pump(&mut b, 3);
    let Reply::BoCreated { bo, size } = result(&created, 1, Op::BoCreate).unwrap() else {
        panic!()
    };
    assert_eq!(size, wire::GRANULE);
    let mapped = send(&a, 2, Request::BoMap { bo });
    let foreign = send(&c, 3, Request::BoMap { bo });
    pump(&mut b, 3);
    assert_eq!(result(&foreign, 3, Op::BoMap), Err(-2));
    let mut reply = mapped.receive(limit()).unwrap();
    assert_eq!(reply.handle_count(), 1);
    assert_eq!(
        wire::decode_reply(reply.bytes()).unwrap().result,
        Ok(Reply::BoMap { size })
    );
    let memory = reply.take_handle(0).unwrap().try_into_memory().unwrap();
    assert_eq!(memory.size().unwrap(), size);
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            memory.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )
    .unwrap();
    assert_eq!(info[0], 1);
    assert_eq!(
        info[1],
        (rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER) as u64
    );
    cleanup(&mut b);
    assert_eq!(memory.size().unwrap(), size);
    sys::log(
        "agx broker: per-realm lookup grants exact ordinary Memory only; aliases survive owner release",
    );
}
fn backpressure_and_failure() {
    let (mut b, factory) = setup();
    let a = connect(&mut b, &factory);
    let (reader, writer) = Channel::pair().unwrap();
    let filler = writer.try_duplicate(rights::ALL).unwrap();
    for _ in 0..dross_abi::CHANNEL_DEPTH {
        filler
            .try_send(Message::try_from_bytes(b"full").unwrap())
            .unwrap();
    }
    let encoded = wire::encode_request(&RequestPacket {
        request_id: 90,
        request: Request::GetTime,
    })
    .unwrap();
    let mut message = Message::try_from_bytes(&encoded.channel_bytes().unwrap()).unwrap();
    message.try_push_handle(writer.into_untyped()).unwrap();
    a.try_send(message).unwrap();
    pump(&mut b, 3);
    let independent = send(&a, 3, Request::Hello);
    pump(&mut b, 3);
    assert!(matches!(
        result(&independent, 3, Op::Hello),
        Ok(Reply::Hello(_))
    ));
    for _ in 0..dross_abi::CHANNEL_DEPTH {
        assert_eq!(reader.receive(limit()).unwrap().bytes(), b"full");
    }
    pump(&mut b, 1);
    assert_eq!(result(&reader, 90, Op::GetTime), Err(-95));
    let closed = send(
        &a,
        4,
        Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
    );
    drop(closed);
    pump(&mut b, 3);
    let realm = b
        .peers()
        .find(|p| p.state == State::Quarantined)
        .unwrap()
        .realm;
    assert!(!b.backend_mut().all_released());
    assert_eq!(b.owner_release_after_quiescence(realm), Err(-16));
    assert!(!b.backend_mut().all_released());
    cleanup(&mut b);
    sys::log(
        "agx broker: native reply backpressure permits independent progress; failed reply retains custody",
    );
}
fn connect_failure_and_roles() {
    let mut b = Broker::new(Cpu::new(), native()).ok().unwrap();
    let (client, server) = Channel::pair().unwrap();
    let filler = server.try_duplicate(rights::ALL).unwrap();
    b.add_factory(server).ok().unwrap();
    for _ in 0..dross_abi::CHANNEL_DEPTH {
        filler
            .try_send(Message::try_from_bytes(b"full").unwrap())
            .unwrap();
    }
    client
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    pump(&mut b, 2);
    assert_eq!(
        b.peers().filter(|p| p.state == State::PendingOpen).count(),
        1
    );
    assert_eq!(b.admitted(), 2);
    drop(client);
    pump(&mut b, 2);
    assert_eq!(
        b.peers().filter(|p| p.state == State::Quarantined).count(),
        2
    );
    assert_eq!(b.admitted(), 2);
    cleanup(&mut b);
    let (mut b, factory) = setup();
    let renderer = connect(&mut b, &factory);
    let hello = send(&renderer, 1, Request::Hello);
    pump(&mut b, 3);
    result(&hello, 1, Op::Hello).unwrap();
    renderer
        .try_send(Message::try_from_bytes(&[11, 0, 0, 0, 0, 0, 0, 0]).unwrap())
        .unwrap();
    pump(&mut b, 1);
    // A lost realm's endpoint stays open until the realm retires: its peer closing then tells the client that
    // the realm retired (native-agx completes a lost file's close).
    assert_eq!(
        renderer.receive(Deadline::IMMEDIATE).err(),
        Some(Error::TimedOut)
    );
    // A call the owner read and refused closes its reply channel at once.
    let wrong = send(&factory, 2, Request::Hello);
    pump(&mut b, 1);
    assert_eq!(
        wrong.receive(Deadline::IMMEDIATE).err(),
        Some(Error::PeerClosed)
    );
    cleanup(&mut b);
    assert_eq!(
        renderer.receive(Deadline::IMMEDIATE).err(),
        Some(Error::PeerClosed)
    );
    let (mut b, factory) = setup();
    let renderer = connect(&mut b, &factory);
    b.backend_mut().unknown_create = true;
    let reply = send(
        &renderer,
        3,
        Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
    );
    pump(&mut b, 3);
    assert_eq!(
        reply.receive(Deadline::IMMEDIATE).err(),
        Some(Error::PeerClosed)
    );
    assert!(!b.backend_mut().all_released());
    cleanup(&mut b);
    sys::log(
        "agx broker: failed CONNECT, role isolation and unknown-create quarantine require explicit proof",
    );
}
fn main(boot: Handle) -> i32 {
    // SAFETY: the kernel transfers one uniquely owned valid bootstrap slot.
    let bootstrap = unsafe { OwnedHandle::from_raw(boot) };
    let mut message = owned::receive(bootstrap.as_handle(), limit()).unwrap();
    assert_eq!(message.handle_count(), 4);
    let system = message.take_handle(1).unwrap();
    cap_checks();
    arrivals_wake_the_owner();
    namespaces_and_waits();
    memory_grants();
    backpressure_and_failure();
    connect_failure_and_roles();
    sys::log("agx broker: native CPU fixture PASS; no DMA/GPU/firmware execution");
    sys::system_exit(system.as_handle().as_raw(), 0)
}
