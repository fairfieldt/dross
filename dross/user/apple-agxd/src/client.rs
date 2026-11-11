// SPDX-License-Identifier: GPL-2.0-or-later
//! Real-service acceptance through one restricted renderer connection. This
//! program receives no owner, DMA, firmware, MMIO or translation capability.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec;
use apple_agx_service::wire::{self, Bind, Reply, Request, RequestPacket};
use dross_abi::{Error, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{Channel, Memory, Message, OwnedHandle},
    println, sys,
};
use sha2::{Digest, Sha256};
dross_rt::main!(main);

const BYTES: u64 = (16 << 20) + wire::GRANULE;
const ADDRESS: u64 = 0x1500000000;

struct Client {
    channel: Channel,
    sequence: u64,
}
impl Client {
    fn call(&mut self, request: Request) -> Result<(Reply, Option<Memory>), Error> {
        let sequence = self.sequence;
        self.sequence = sequence.checked_add(1).ok_or(Error::OutOfRange)?;
        let op = request.op();
        println!("agx client: request {sequence} {op:?}");
        let encoded = wire::encode_request(&RequestPacket {
            request_id: sequence,
            request,
        })
        .map_err(|_| Error::InvalidArgs)?;
        // This fixture deliberately keeps every request inline. The separate
        // native envelope gate covers immutable Memory-bodied requests.
        if encoded.header.body_memory {
            return Err(Error::NotSupported);
        }
        let bytes = encoded.channel_bytes().map_err(|_| Error::InvalidArgs)?;
        let (reader, writer) = Channel::pair()?;
        let mut message = Message::try_from_bytes(&bytes)?;
        message
            .try_push_handle(writer.into_untyped())
            .map_err(|e| e.error)?;
        self.channel.try_send(message).map_err(|e| e.error)?;
        let mut incoming = reader.receive(Deadline::from_now(Duration::from_secs(2)))?;
        let reply = wire::decode_reply(incoming.bytes()).map_err(|_| Error::InvalidArgs)?;
        if reply.request_id != sequence || reply.op != op {
            return Err(Error::InvalidArgs);
        }
        let result = reply.result.map_err(|errno| {
            println!("agx client: request {sequence} {op:?} failed errno={errno}");
            Error::InvalidArgs
        })?;
        let memory = if matches!(result, Reply::BoMap { .. }) {
            if incoming.handle_count() != 1 {
                return Err(Error::InvalidArgs);
            }
            Some(
                incoming
                    .take_handle(0)
                    .ok_or(Error::NotFound)?
                    .try_into_memory()
                    .map_err(|_| Error::AccessDenied)?,
            )
        } else {
            if incoming.handle_count() != 0 {
                return Err(Error::InvalidArgs);
            }
            None
        };
        Ok((result, memory))
    }
    fn empty(&mut self, request: Request) -> Result<(), Error> {
        match self.call(request)? {
            (Reply::Empty, None) => Ok(()),
            _ => Err(Error::InvalidArgs),
        }
    }
    fn time(&mut self) -> Result<u64, Error> {
        match self.call(Request::GetTime)? {
            (Reply::Time(value), None) => Ok(value),
            _ => Err(Error::InvalidArgs),
        }
    }
}

fn check(boot: Handle) -> Result<(), Error> {
    let mut boot_data = Bootstrap::read(boot)?;
    sys::close(boot)?;
    if boot_data.handles.len() != 1 || boot_data.handles[0].0 != "gpu" {
        return Err(Error::AccessDenied);
    }
    let (_, handle) = boot_data.handles.pop().unwrap();
    let mut info = [0u64; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    if info[0] != 2 {
        return Err(Error::AccessDenied);
    }
    // SAFETY: the sole bootstrap attachment has been removed and its actual
    // Channel type checked; this process uniquely owns the received slot.
    let mut client = Client {
        channel: unsafe { OwnedHandle::from_raw(handle) },
        sequence: 1,
    };
    let (Reply::Hello(hello), None) = client.call(Request::Hello)? else {
        return Err(Error::InvalidArgs);
    };
    hello
        .require_mesa_contract()
        .map_err(|_| Error::NotSupported)?;
    for capability in [0x13, 0x14] {
        if !matches!(
            client.call(Request::GetCap { capability })?,
            (Reply::Cap(1), None)
        ) {
            return Err(Error::NotSupported);
        }
    }
    let (
        Reply::Params {
            reported_size,
            bytes,
        },
        None,
    ) = client.call(Request::GetParams { size: 592 })?
    else {
        return Err(Error::InvalidArgs);
    };
    if reported_size != 592 || bytes.len() != 592 {
        return Err(Error::InvalidArgs);
    }
    let before = client.time()?;
    let cpu = sys::clock();
    let after = client.time()?;
    if before == 0 || after < before || after - before > sys::clock() - cpu + 20_000_000 {
        return Err(Error::OutOfRange);
    }
    println!(
        "agx client: actual params592 sha256={:x} physical timestamp {before}->{after}",
        Sha256::digest(&bytes)
    );
    let (Reply::VmCreated(vm_id), None) = client.call(Request::VmCreate {
        kernel_start: 0x4000000000,
        kernel_end: 0x4020000000,
    })?
    else {
        return Err(Error::InvalidArgs);
    };
    let (Reply::BoCreated { bo, size }, None) = client.call(Request::BoCreate {
        size: BYTES,
        flags: 0,
        vm: 0,
    })?
    else {
        return Err(Error::InvalidArgs);
    };
    if vm_id == 0 || bo == 0 || size != BYTES {
        return Err(Error::InvalidArgs);
    }
    let (Reply::BoMap { size }, Some(memory)) = client.call(Request::BoMap { bo })? else {
        return Err(Error::InvalidArgs);
    };
    if size != BYTES || memory.size()? != BYTES {
        return Err(Error::OutOfRange);
    }
    let mapped = memory.map(0, BYTES, vm::READ | vm::WRITE)?;
    // SAFETY: this exact ordinary Memory mapping covers the entire composed BO.
    let data =
        unsafe { core::slice::from_raw_parts_mut(mapped.address() as *mut u8, BYTES as usize) };
    if data.iter().any(|&byte| byte != 0) {
        return Err(Error::InvalidArgs);
    }
    data.fill(0x39);
    client.empty(Request::VmBind {
        vm: vm_id,
        binds: vec![Bind {
            flags: 6,
            bo,
            offset: 0,
            bytes: BYTES,
            address: ADDRESS,
        }],
    })?;
    // A partial unmap must preserve the rest of the authoritative binding.
    client.empty(Request::VmBind {
        vm: vm_id,
        binds: vec![Bind {
            flags: 1,
            bo: 0,
            offset: 0,
            bytes: wire::GRANULE,
            address: ADDRESS,
        }],
    })?;
    client.empty(Request::VmBind {
        vm: vm_id,
        binds: vec![Bind {
            flags: 6,
            bo,
            offset: 0,
            bytes: wire::GRANULE,
            address: ADDRESS,
        }],
    })?;
    let (Reply::ObjectBound(object), None) = client.call(Request::ObjectBind {
        bo,
        offset: 8,
        bytes: 16,
    })?
    else {
        return Err(Error::InvalidArgs);
    };
    client.empty(Request::ObjectUnbind { object })?;
    let (Reply::QueueCreated(queue), None) = client.call(Request::QueueCreate {
        vm: vm_id,
        priority: 1,
        usc_base: 0x2000000000,
    })?
    else {
        return Err(Error::InvalidArgs);
    };
    client.empty(Request::QueueDestroy { queue })?;
    client.empty(Request::VmBind {
        vm: vm_id,
        binds: vec![Bind {
            flags: 1,
            bo: 0,
            offset: 0,
            bytes: BYTES,
            address: ADDRESS,
        }],
    })?;
    client.empty(Request::VmDestroy { vm: vm_id })?;
    client.empty(Request::BoClose { bo })?;
    if data.iter().any(|&byte| byte != 0x39) {
        return Err(Error::InvalidArgs);
    }
    // Keep the old ordinary view while a fresh private allocation is dirtied.
    // Pin release must not return frames still owned by that ordinary Memory.
    let (Reply::BoCreated { bo: fresh, size }, None) = client.call(Request::BoCreate {
        size: BYTES,
        flags: 0,
        vm: 0,
    })?
    else {
        return Err(Error::InvalidArgs);
    };
    if fresh == bo || size != BYTES {
        return Err(Error::InvalidArgs);
    }
    let (Reply::BoMap { size }, Some(fresh_memory)) = client.call(Request::BoMap { bo: fresh })?
    else {
        return Err(Error::InvalidArgs);
    };
    if size != BYTES || fresh_memory.size()? != BYTES {
        return Err(Error::OutOfRange);
    }
    let fresh_mapping = fresh_memory.map(0, BYTES, vm::READ | vm::WRITE)?;
    // SAFETY: the fresh complete ordinary mapping covers BYTES. Volatile old
    // reads below inspect the actual frames rather than an earlier CPU value.
    unsafe {
        core::slice::from_raw_parts_mut(fresh_mapping.address() as *mut u8, BYTES as usize)
            .fill(0xa7);
        for offset in 0..BYTES {
            if (mapped.address() as *const u8)
                .add(offset as usize)
                .read_volatile()
                != 0x39
            {
                return Err(Error::InvalidArgs);
            }
        }
    }
    client.empty(Request::BoClose { bo: fresh })?;
    fresh_mapping.unmap().map_err(|failure| failure.error)?;
    mapped.unmap().map_err(|failure| failure.error)?;
    println!(
        "agx client: PASS real service admission/time/params, composed ordinary Memory surviving release/reallocation, partial binds, timestamp alias, queue/context retirement and VM close; no GPU job"
    );
    Ok(())
}

fn main(boot: Handle) -> i32 {
    match check(boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("agx client: FAILED {error:?}; owner must establish quiescence independently");
            1
        }
    }
}
