// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU/kernel envelope fixture. No device admission or GPU backend exists here.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_agx_service::wire::{self, Bind, Op, Reply, Request, RequestPacket};
use dross_abi::{Error, rights, vm};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::{self, Channel, Memory, Message, OwnedHandle, Untyped},
    sys,
};
#[path = "../src/rpc.rs"]
mod rpc;
dross_rt::main!(main);

fn limit() -> Deadline {
    Deadline::from_now(Duration::from_secs(1))
}
fn packet(id: u64, request: Request) -> wire::Encoded {
    wire::encode_request(&RequestPacket {
        request_id: id,
        request,
    })
    .unwrap()
}
fn large() -> wire::Encoded {
    packet(
        41,
        Request::VmBind {
            vm: 1,
            binds: (0..wire::MAX_ARRAY)
                .map(|n| Bind {
                    flags: 6,
                    bo: 2,
                    offset: 0,
                    bytes: wire::GRANULE,
                    address: (1 << 33) + n as u64 * wire::GRANULE,
                })
                .collect(),
        },
    )
}
fn data(encoded: &wire::Encoded) -> Memory {
    let size = (encoded.body.len() as u64 + 4095) & !4095;
    let memory = Memory::create(size, 0).unwrap();
    let mapping = memory.map(0, size, vm::READ | vm::WRITE).unwrap();
    // SAFETY: private initialized source and a fresh writable destination. The
    // source backing is deliberately retained by some tests after snapshot.
    unsafe {
        core::ptr::copy_nonoverlapping(
            encoded.body.as_ptr(),
            mapping.address() as *mut u8,
            encoded.body.len(),
        );
    }
    mapping.unmap().unwrap();
    memory
}
fn outgoing(encoded: &wire::Encoded, attachments: Vec<OwnedHandle<Untyped>>) -> Message {
    let mut message = Message::try_from_bytes(&encoded.channel_bytes().unwrap()).unwrap();
    for attachment in attachments {
        message.try_push_handle(attachment).unwrap();
    }
    message
}
fn send_inline(channel: &Channel, id: u64, request: Request) -> Channel {
    let (reader, writer) = Channel::pair().unwrap();
    channel
        .try_send(outgoing(
            &packet(id, request),
            alloc::vec![writer.into_untyped()],
        ))
        .unwrap();
    reader
}
fn error_reply(reader: &Channel, id: u64, op: Op, status: i32) {
    let reply = reader.receive(limit()).unwrap();
    assert_eq!(reply.handle_count(), 0);
    let decoded = wire::decode_reply(reply.bytes()).unwrap();
    assert_eq!(decoded.request_id, id);
    assert_eq!(decoded.op, op);
    assert_eq!(decoded.result, Err(status));
}
fn decline(endpoint: rpc::ReplyEndpoint) {
    endpoint
        .prepare(Err(-95), None)
        .unwrap()
        .send(limit())
        .unwrap();
}

fn inline_order_and_independent_reply_endpoints() {
    let (client, server) = Channel::pair().unwrap();
    let first = send_inline(&client, 90, Request::GetTime);
    let second = send_inline(&client, 3, Request::GetParams { size: 600 });
    let (a, ar) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    let (b, br) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    assert_eq!((a.id(), b.id()), (90, 3));
    assert_eq!(a.op(), Op::GetTime);
    assert_eq!(b.request(), &Request::GetParams { size: 600 });
    // Arrival and completion both need not follow numeric request order.
    decline(br);
    error_reply(&second, 3, Op::GetParams, -95);
    decline(ar);
    error_reply(&first, 90, Op::GetTime, -95);
    assert!(matches!(
        rpc::receive(server.as_handle().as_untyped(), Deadline::IMMEDIATE),
        Err(rpc::ReceiveFailure::TimedOut)
    ));
    sys::log("agx rpc: inline shapes, unordered IDs and independent replies passed");
}

fn maximum_control_body_is_copied_and_only_structurally_decoded() {
    let target = wire::MAX_BODY_BYTES - 16;
    let mut commands = Vec::new();
    while commands.len() < target {
        let bytes = (target - commands.len() - 8).min(u16::MAX as usize);
        commands.extend_from_slice(&1u16.to_le_bytes());
        commands.extend_from_slice(&(bytes as u16).to_le_bytes());
        commands.extend_from_slice(&[0xff; 4]);
        commands.resize(commands.len() + bytes, 0);
    }
    let encoded = packet(
        42,
        Request::Submit {
            queue: 1,
            in_sync_count: 0,
            syncs: Vec::new(),
            commands,
        },
    );
    assert_eq!(encoded.body.len(), wire::MAX_BODY_BYTES);
    let memory = data(&encoded);
    let (client, server) = Channel::pair().unwrap();
    let (reader, writer) = Channel::pair().unwrap();
    client
        .try_send(outgoing(
            &encoded,
            alloc::vec![
                writer.into_untyped(),
                memory
                    .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
                    .unwrap()
                    .into_untyped()
            ],
        ))
        .unwrap();
    let (request, endpoint) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    let Request::Submit { commands, .. } = request.request() else {
        panic!("wrong maximum request");
    };
    assert_eq!(commands.len(), target);
    // Transport acceptance never means these synthetic commands execute.
    decline(endpoint);
    error_reply(&reader, 42, Op::Submit, -95);
    sys::log(
        "agx rpc: exact1MiB private snapshot and structural decode passed; submit unsupported",
    );
}

fn rejection(encoded: &wire::Encoded, attachments: Vec<OwnedHandle<Untyped>>) {
    let (client, server) = Channel::pair().unwrap();
    client.try_send(outgoing(encoded, attachments)).unwrap();
    assert!(matches!(
        rpc::receive(server.as_handle().as_untyped(), limit()),
        Err(rpc::ReceiveFailure::Lost(_))
    ));
}
fn reply_cap(rights: u32) -> (Channel, OwnedHandle<Untyped>) {
    let (reader, writer) = Channel::pair().unwrap();
    let restricted = writer.try_duplicate(rights).unwrap();
    (reader, restricted.into_untyped())
}
fn malformed_capabilities_and_shapes() {
    let inline = packet(7, Request::GetTime);
    rejection(&inline, Vec::new());
    let (_reader, writer) = Channel::pair().unwrap();
    rejection(
        &inline,
        alloc::vec![Memory::create(4096, 0).unwrap().into_untyped()],
    );
    for rights in [
        rights::READ | rights::TRANSFER,
        rights::WRITE | rights::TRANSFER,
    ] {
        let (_reader, writer) = reply_cap(rights);
        rejection(&inline, alloc::vec![writer]);
    }
    let extra = Memory::create(4096, 0).unwrap();
    rejection(
        &inline,
        alloc::vec![writer.into_untyped(), extra.into_untyped()],
    );
    let large = large();
    let size = (large.body.len() as u64 + 4095) & !4095;
    let memory = data(&large);
    for required in [
        rights::READ | rights::TRANSFER,
        rights::MAP | rights::TRANSFER,
        rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
    ] {
        let (_reader, writer) = Channel::pair().unwrap();
        rejection(
            &large,
            alloc::vec![
                writer.into_untyped(),
                memory.try_duplicate(required).unwrap().into_untyped()
            ],
        );
    }
    let (_reader, writer) = Channel::pair().unwrap();
    let (_other, wrong_kind) = Channel::pair().unwrap();
    rejection(
        &large,
        alloc::vec![writer.into_untyped(), wrong_kind.into_untyped()],
    );
    for length in [size - 4096, size + 4096] {
        let (_reader, writer) = Channel::pair().unwrap();
        let wrong_size = Memory::create(length, 0).unwrap();
        rejection(
            &large,
            alloc::vec![
                writer.into_untyped(),
                wrong_size
                    .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
                    .unwrap()
                    .into_untyped()
            ],
        );
    }
    let (_reader, writer) = Channel::pair().unwrap();
    let readonly = memory
        .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
        .unwrap();
    let (client, server) = Channel::pair().unwrap();
    let mut message = outgoing(
        &large,
        alloc::vec![writer.into_untyped(), readonly.into_untyped()],
    );
    message.bytes_mut()[16..20].copy_from_slice(&((wire::MAX_BODY_BYTES + 1) as u32).to_le_bytes());
    client.try_send(message).unwrap();
    assert!(matches!(
        rpc::receive(server.as_handle().as_untyped(), limit()),
        Err(rpc::ReceiveFailure::Lost(_))
    ));
    let (pager_peer, pager) = Channel::pair().unwrap();
    let paged = sys::mem_create_paged(size, pager.as_handle().as_raw(), 1).unwrap();
    // SAFETY: successful MEM_CREATE_PAGED returns a fresh Memory handle.
    let paged = unsafe { Memory::from_raw(paged) };
    let (_reader, writer) = Channel::pair().unwrap();
    rejection(
        &large,
        alloc::vec![
            writer.into_untyped(),
            paged
                .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
                .unwrap()
                .into_untyped()
        ],
    );
    assert_eq!(
        pager_peer.receive(Deadline::IMMEDIATE).err(),
        Some(Error::TimedOut)
    );
    // Contradictory byte lengths/header flags are rejected without execution.
    for mode in 0..3 {
        let (client, server) = Channel::pair().unwrap();
        let (_reader, writer) = Channel::pair().unwrap();
        let mut message = outgoing(&inline, alloc::vec![writer.into_untyped()]);
        if mode == 0 {
            message.try_extend_bytes(&[0]).unwrap();
        } else if mode == 1 {
            message.bytes_mut()[28] = 1;
        } else {
            message.bytes_mut()[24] = 2;
        }
        client.try_send(message).unwrap();
        assert!(matches!(
            rpc::receive(server.as_handle().as_untyped(), limit()),
            Err(rpc::ReceiveFailure::Lost(_))
        ));
    }
    sys::log("agx rpc: missing/type/rights/size/MBZ/shape/pager and1MiB limits passed");
}

fn memory_lookup_and_reply_loss() {
    // This is a real ordinary CPU RAM object for the transport fixture. It is
    // never presented as a GPU allocation or submitted to hardware.
    let memory = Memory::create(wire::GRANULE, 0).unwrap();
    let (client, server) = Channel::pair().unwrap();
    let reader = send_inline(&client, 10, Request::BoMap { bo: 7 });
    let (_, endpoint) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    let grant =
        rpc::AuthorizedBo::from_lookup(7, wire::GRANULE, memory.as_handle().as_raw()).unwrap();
    endpoint
        .prepare(
            Ok(Reply::BoMap {
                size: wire::GRANULE,
            }),
            Some(grant),
        )
        .unwrap()
        .send(limit())
        .unwrap();
    let mut reply = reader.receive(limit()).unwrap();
    let decoded = wire::decode_reply(reply.bytes()).unwrap();
    assert_eq!(decoded.request_id, 10);
    assert_eq!(
        decoded.result,
        Ok(Reply::BoMap {
            size: wire::GRANULE
        })
    );
    assert_eq!(reply.handle_count(), 1);
    let received = reply.take_handle(0).unwrap().try_into_memory().unwrap();
    assert_eq!(received.size(), Ok(wire::GRANULE));
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [
            received.as_handle().as_raw().0 as u64,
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
        info[1] as u32,
        rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE
    );
    let mapping = received
        .map(0, wire::GRANULE, vm::READ | vm::WRITE)
        .unwrap();
    // SAFETY: checked writable mapping. No device or other writer uses it.
    unsafe {
        (mapping.address() as *mut u8).write_volatile(0x7b);
    }
    mapping.unmap().unwrap();
    assert!(
        rpc::AuthorizedBo::from_lookup(7, 2 * wire::GRANULE, memory.as_handle().as_raw()).is_err()
    );
    assert!(rpc::AuthorizedBo::from_lookup(0, wire::GRANULE, memory.as_handle().as_raw()).is_err());
    let readonly = memory
        .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
        .unwrap();
    assert!(
        rpc::AuthorizedBo::from_lookup(7, wire::GRANULE, readonly.as_handle().as_raw()).is_err()
    );
    for mode in 0..3 {
        let request = if mode == 0 {
            Request::GetTime
        } else {
            Request::BoMap { bo: 7 }
        };
        let reader = send_inline(&client, 20 + mode, request);
        let (_, endpoint) = rpc::receive(server.as_handle().as_untyped(), limit())
            .unwrap()
            .into_parts();
        let grant = rpc::AuthorizedBo::from_lookup(
            if mode == 1 { 8 } else { 7 },
            wire::GRANULE,
            memory.as_handle().as_raw(),
        )
        .unwrap();
        let result = if mode == 0 {
            Err(-95)
        } else {
            Ok(Reply::BoMap {
                size: if mode == 2 {
                    2 * wire::GRANULE
                } else {
                    wire::GRANULE
                },
            })
        };
        let failed = endpoint.prepare(result, Some(grant)).err().unwrap();
        assert_eq!(failed.error, rpc::Error::Protocol);
        drop(failed.grant);
        failed
            .endpoint
            .prepare(Err(-22), None)
            .unwrap()
            .send(limit())
            .unwrap();
        error_reply(
            &reader,
            20 + mode,
            if mode == 0 { Op::GetTime } else { Op::BoMap },
            -22,
        );
    }
    let reader = send_inline(&client, 30, Request::BoMap { bo: 7 });
    let (_, endpoint) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    drop(reader);
    let grant =
        rpc::AuthorizedBo::from_lookup(7, wire::GRANULE, memory.as_handle().as_raw()).unwrap();
    let failed = endpoint
        .prepare(
            Ok(Reply::BoMap {
                size: wire::GRANULE,
            }),
            Some(grant),
        )
        .unwrap()
        .send(limit())
        .err()
        .unwrap();
    assert_eq!(failed.error, rpc::Error::Native(Error::PeerClosed));
    assert_eq!(failed.pending.request_id(), 30);
    assert_eq!(failed.pending.attachments(), 1);
    drop(failed);
    assert_eq!(memory.size(), Ok(wire::GRANULE));
    let mapping = memory.map(0, wire::GRANULE, vm::READ).unwrap();
    // SAFETY: checked live read mapping, with no concurrent writer.
    assert_eq!(
        unsafe { (mapping.address() as *const u8).read_volatile() },
        0x7b
    );
    mapping.unmap().unwrap();
    sys::log(
        "agx rpc: exact authorized ordinary Memory, correlation, error/no-grant and failed-reply custody passed",
    );
}

fn bounded_backpressure_preserves_pending_reply() {
    let (client, server) = Channel::pair().unwrap();
    let encoded = packet(55, Request::GetTime);
    let (reader, writer) = Channel::pair().unwrap();
    let alias = writer.try_duplicate(rights::ALL).unwrap();
    client
        .try_send(outgoing(&encoded, alloc::vec![writer.into_untyped()]))
        .unwrap();
    let (_, endpoint) = rpc::receive(server.as_handle().as_untyped(), limit())
        .unwrap()
        .into_parts();
    // An arbitrary sender may retain aliases even though the adapter uses a
    // fresh endpoint. Fill the real kernel queue after request acceptance.
    for _ in 0..dross_abi::CHANNEL_DEPTH {
        alias
            .try_send(Message::try_from_bytes(b"preload").unwrap())
            .unwrap();
    }
    let failed = endpoint
        .prepare(Err(-95), None)
        .unwrap()
        .send(Deadline::from_now(Duration::from_millis(5)))
        .err()
        .unwrap();
    assert_eq!(failed.error, rpc::Error::Native(Error::TimedOut));
    assert_eq!(failed.pending.request_id(), 55);
    assert_eq!(failed.pending.op(), Op::GetTime);
    assert_eq!(reader.receive(limit()).unwrap().bytes(), b"preload");
    failed.pending.send(limit()).unwrap();
    for _ in 1..dross_abi::CHANNEL_DEPTH {
        assert_eq!(reader.receive(limit()).unwrap().bytes(), b"preload");
    }
    error_reply(&reader, 55, Op::GetTime, -95);
    sys::log("agx rpc: finite backpressure timeout and atomic retry passed");
}

fn snapshot_child(mut boot: Message) -> i32 {
    let connection = boot.take_handle(0).unwrap();
    let control = boot.take_handle(1).unwrap();
    let (request, reply) = rpc::receive(connection.as_handle(), limit())
        .unwrap()
        .into_parts();
    owned::try_send(
        control.as_handle(),
        Message::try_from_bytes(b"snapshot").unwrap(),
    )
    .unwrap();
    assert_eq!(
        owned::receive(control.as_handle(), limit())
            .unwrap()
            .bytes(),
        b"mutated"
    );
    assert_eq!(request.id(), 41);
    let Request::VmBind { vm, binds } = request.request() else {
        panic!("wrong owned request");
    };
    assert_eq!(*vm, 1);
    assert_eq!(binds.len(), wire::MAX_ARRAY);
    for (index, bind) in binds.iter().enumerate() {
        assert_eq!(bind.bo, 2);
        assert_eq!(bind.flags, 6);
        assert_eq!(bind.address, (1 << 33) + index as u64 * wire::GRANULE);
    }
    decline(reply);
    sys::log("agx rpc: cross-process >64KiB request survives sender alias mutation after snapshot");
    0
}
fn cross_process_snapshot(image: Handle) {
    let (client, server) = Channel::pair().unwrap();
    let (control, child_control) = Channel::pair().unwrap();
    let (boot_writer, boot_reader) = Channel::pair().unwrap();
    let mut boot = Message::try_from_bytes(b"RPC_CHILD").unwrap();
    boot.try_push_handle(server.into_untyped()).unwrap();
    boot.try_push_handle(child_control.into_untyped()).unwrap();
    boot_writer.try_send(boot).unwrap();
    let child = sys::spawn(
        image,
        "rpc-snapshot-child",
        Some(boot_reader.into_raw()),
        u64::MAX,
    )
    .unwrap();
    let encoded = large();
    assert!(encoded.header.body_memory);
    let memory = data(&encoded);
    let alias = memory
        .map(0, memory.size().unwrap(), vm::READ | vm::WRITE)
        .unwrap();
    let readonly = memory
        .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
        .unwrap();
    let (reader, writer) = Channel::pair().unwrap();
    client
        .try_send(outgoing(
            &encoded,
            alloc::vec![writer.into_untyped(), readonly.into_untyped()],
        ))
        .unwrap();
    assert_eq!(control.receive(limit()).unwrap().bytes(), b"snapshot");
    // SAFETY: live writable sender mapping. The child has already copied and
    // decoded; its subsequent checks must never reread this now-corrupted body.
    unsafe {
        core::ptr::write_bytes(alias.address() as *mut u8, 0xff, encoded.body.len());
    }
    control
        .try_send(Message::try_from_bytes(b"mutated").unwrap())
        .unwrap();
    error_reply(&reader, 41, Op::VmBind, -95);
    assert_eq!(sys::process_wait(child, sys::after_ms(3000)), Ok(0));
    sys::close(child).unwrap();
    alias.unmap().unwrap();
}

fn import_memory_is_checked_and_carried() {
    let import = packet(
        51,
        Request::BoImport {
            offset: 0,
            size: wire::GRANULE,
            flags: 0,
            vm: 0,
        },
    );
    let memory = Memory::create(wire::GRANULE, 0).unwrap();
    let (client, server) = Channel::pair().unwrap();
    let (_reader, writer) = Channel::pair().unwrap();
    let alias = memory.try_duplicate(rights::ALL).unwrap();
    client
        .try_send(outgoing(
            &import,
            alloc::vec![writer.into_untyped(), alias.into_untyped()],
        ))
        .unwrap();
    let received = rpc::receive(server.as_handle().as_untyped(), limit()).unwrap();
    let (request, endpoint) = received.into_parts();
    assert!(request.import_memory().is_some());
    decline(endpoint);
    // Read-only Memory, a missing attachment, or one on another request is refused.
    let (_reader, writer) = Channel::pair().unwrap();
    let readonly = memory
        .try_duplicate(rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER)
        .unwrap();
    rejection(
        &import,
        alloc::vec![writer.into_untyped(), readonly.into_untyped()],
    );
    let (_reader, writer) = Channel::pair().unwrap();
    rejection(&import, alloc::vec![writer.into_untyped()]);
    sys::log("agx rpc: BoImport carries one checked writable RAM Memory");
}
fn main(boot: Handle) -> i32 {
    // SAFETY: entry transfers one valid uniquely owned bootstrap endpoint.
    let bootstrap = unsafe { OwnedHandle::from_raw(boot) };
    let mut message = owned::receive(bootstrap.as_handle(), limit()).unwrap();
    if message.bytes() == b"RPC_CHILD" {
        return snapshot_child(message);
    }
    assert_eq!(message.handle_count(), 4);
    let image = message.take_handle(0).unwrap().try_into_memory().unwrap();
    let system = message.take_handle(1).unwrap();
    inline_order_and_independent_reply_endpoints();
    maximum_control_body_is_copied_and_only_structurally_decoded();
    malformed_capabilities_and_shapes();
    memory_lookup_and_reply_loss();
    bounded_backpressure_preserves_pending_reply();
    import_memory_is_checked_and_carried();
    cross_process_snapshot(image.as_handle().as_raw());
    sys::log("agx rpc: native envelope PASS; no GPU/backend execution");
    sys::system_exit(system.as_handle().as_raw(), 0)
}
