// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared private acceptance helpers for the two compile-selected entrypoints.
//! The five-submit public-wire/guard path is unchanged from the qualified native
//! isolation run. Only run_close requests explicit teardown; run_isolation parks
//! on both success and failure. Neither renderer receives owner authority.
#![allow(dead_code)]

use crate::vectors::{self, PAGE_BYTES, Target, Vectors};
use alloc::vec::Vec;
use apple_agx_service::wire::{self, Bind, Point, Reply, Request, RequestPacket, SubmitSync};
use dross_abi::{Error, rights, vm};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{Channel, Mapping, Memory, Message, OwnedHandle, Untyped},
    println, sys,
};
use sha2::{Digest, Sha256};

const CLIENT_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
const BO_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER;
const A_RESET: u8 = 0x37;
const B_INITIAL: u8 = 0x92;
const B_ONLY_INITIAL: u8 = 0xa5;

#[derive(Debug)]
enum Failure {
    Native(Error),
    Wire(wire::Error),
    Protocol(&'static str),
    Owner(i32),
    Data(vectors::Mismatch),
}
impl core::fmt::Display for Failure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Native(error) => write!(f, "native {error:?}"),
            Self::Wire(error) => write!(f, "wire {error:?}"),
            Self::Protocol(reason) => write!(f, "protocol {reason}"),
            Self::Owner(errno) => write!(f, "owner errno={errno}"),
            Self::Data(mismatch) => write!(
                f,
                "byte{} expected={:#04x} actual={:#04x}",
                mismatch.offset, mismatch.expected, mismatch.actual
            ),
        }
    }
}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Native(error)
    }
}
impl From<wire::Error> for Failure {
    fn from(error: wire::Error) -> Self {
        Self::Wire(error)
    }
}
type Result<T> = core::result::Result<T, Failure>;

fn info(handle: Handle) -> Result<[u64; 6]> {
    let mut words = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(words)
}

fn channel(handle: OwnedHandle<Untyped>, renderer: bool) -> Result<Channel> {
    let words = info(handle.as_handle().as_raw())?;
    let required = rights::READ | rights::WRITE | rights::WAIT;
    if words[0] != 2
        || words[1] & u64::from(required) != u64::from(required)
        || renderer && words[1] != u64::from(CLIENT_RIGHTS)
    {
        return Err(Failure::Protocol("channel type/rights"));
    }
    // SAFETY: actual kernel type/rights were checked and this received slot has
    // one owner. Its protocol name alone was not used as a type assertion.
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}

struct Inputs {
    factory: Channel,
    payload: Memory,
    result: Channel,
}
impl Inputs {
    fn read(boot: Handle) -> Result<Self> {
        let mut bootstrap = Bootstrap::read(boot)?;
        sys::close(boot)?;
        let (mut factory, mut payload, mut result) = (None, None, None);
        let mut valid = bootstrap.handles.len() == 3;
        for (name, raw) in bootstrap.handles.drain(..) {
            // SAFETY: Bootstrap transferred unique ownership of these slots.
            // Untyped adoption makes no claim about the underlying objects.
            let owned = unsafe { OwnedHandle::<Untyped>::from_raw(raw) };
            let slot = match name.as_str() {
                "factory" => &mut factory,
                "payload" => &mut payload,
                "result" => &mut result,
                _ => {
                    valid = false;
                    continue;
                }
            };
            if slot.is_some() {
                valid = false;
            } else {
                *slot = Some(owned);
            }
        }
        if !valid {
            return Err(Failure::Protocol("bootstrap capability whitelist"));
        }
        let factory = channel(factory.ok_or(Failure::Protocol("factory"))?, false)?;
        let result = channel(result.ok_or(Failure::Protocol("result"))?, false)?;
        let mut payload = payload.ok_or(Failure::Protocol("payload"))?;
        // Boot modules carry EXECUTE as well as read/map rights. Keep only
        // data access before inspecting or using this immutable payload.
        let received = info(payload.as_handle().as_raw())?;
        if received[0] == 1 && received[1] & u64::from(rights::EXECUTE) != 0 {
            let reduced = sys::dup(payload.as_handle().as_raw(), rights::READ | rights::MAP)?;
            // SAFETY: DUP returned a fresh uniquely owned slot; its actual
            // Memory type and reduced rights are checked below.
            payload = unsafe { OwnedHandle::from_raw(reduced) };
        }
        let words = info(payload.as_handle().as_raw())?;
        let required = u64::from(rights::READ | rights::MAP);
        if words[0] != 1
            || words[1] & required != required
            || words[1] & u64::from(rights::WRITE | rights::EXECUTE) != 0
            || !(400..=4096).contains(&words[2])
            || words[3] & 4 == 0
            || words[3] & 2 != 0
        {
            return Err(Failure::Protocol("read-only RAM payload"));
        }
        let payload = payload
            .try_into_memory()
            .map_err(|error| Failure::Native(error.error))?;
        Ok(Self {
            factory,
            payload,
            result,
        })
    }
    fn payload_bytes(&self) -> Result<[u8; 400]> {
        let mut bytes = [0; 400];
        // Snapshot the exact qualified pack once. The payload handle has no
        // write right, but this does not assert that other writable aliases do
        // not exist. The immutable private copy is hash checked before use.
        let count = sys::raw(
            dross_abi::sys::MEM_READ,
            [
                self.payload.as_handle().as_raw().0 as u64,
                0,
                bytes.as_mut_ptr() as u64,
                bytes.len() as u64,
                0,
                0,
            ],
        )?;
        if count != bytes.len() as u64 {
            return Err(Failure::Protocol("payload snapshot"));
        }
        Ok(bytes)
    }
}

struct Response {
    result: core::result::Result<Reply, i32>,
    memory: Option<Memory>,
}
struct Client {
    name: &'static str,
    channel: Channel,
    sequence: u64,
}
impl Client {
    fn call(&mut self, request: Request) -> Result<Response> {
        let sequence = self.sequence;
        self.sequence = sequence
            .checked_add(1)
            .ok_or(Failure::Protocol("request ID exhausted"))?;
        let op = request.op();
        let now = sys::clock();
        let deadline = if let Request::SyncWait {
            absolute_timeout_ns,
            ..
        } = &request
        {
            u64::try_from(*absolute_timeout_ns)
                .ok()
                .and_then(|value| value.checked_add(1_000_000_000))
                .filter(|value| *value > now && *value < u64::MAX)
                .ok_or(Failure::Protocol("bounded wait deadline"))?
        } else {
            now.checked_add(2_000_000_000)
                .filter(|value| *value < u64::MAX)
                .ok_or(Failure::Protocol("bounded RPC deadline"))?
        };
        println!("agx isolation {}: request {sequence} {op:?}", self.name);
        let encoded = wire::encode_request(&RequestPacket {
            request_id: sequence,
            request,
        })?;
        if encoded.header.body_memory {
            return Err(Failure::Protocol("fixture request must be inline"));
        }
        let bytes = encoded.channel_bytes()?;
        let (reader, writer) = Channel::pair()?;
        let mut outgoing = Message::try_from_bytes(&bytes)?;
        outgoing
            .try_push_handle(writer.into_untyped())
            .map_err(|failure| Failure::Native(failure.error))?;
        // A failed bounded enqueue is an error. Never retry a possibly accepted
        // operation as a new job or infer cancellation from a failed reply.
        self.channel
            .try_send(outgoing)
            .map_err(|failure| Failure::Native(failure.error))?;
        let mut incoming = reader.receive(Deadline::at_monotonic_ns(deadline))?;
        let reply = wire::decode_reply(incoming.bytes())?;
        if reply.request_id != sequence || reply.op != op {
            return Err(Failure::Protocol("reply correlation"));
        }
        let memory = match &reply.result {
            Ok(Reply::BoMap { size }) => {
                if incoming.handle_count() != 1 {
                    return Err(Failure::Protocol("BO Memory attachment count"));
                }
                let handle = incoming
                    .take_handle(0)
                    .ok_or(Failure::Protocol("BO Memory missing"))?;
                let words = info(handle.as_handle().as_raw())?;
                if words[0] != 1
                    || words[1] != u64::from(BO_RIGHTS)
                    || words[2] != *size
                    || words[3] & 5 != 5
                    || words[3] & 2 != 0
                {
                    return Err(Failure::Protocol("ordinary BO Memory type/rights/extent"));
                }
                Some(
                    handle
                        .try_into_memory()
                        .map_err(|failure| Failure::Native(failure.error))?,
                )
            }
            _ => {
                if incoming.handle_count() != 0 {
                    return Err(Failure::Protocol("unexpected reply attachment"));
                }
                None
            }
        };
        Ok(Response {
            result: reply.result,
            memory,
        })
    }
    fn success(&mut self, request: Request) -> Result<(Reply, Option<Memory>)> {
        let response = self.call(request)?;
        Ok((response.result.map_err(Failure::Owner)?, response.memory))
    }
    fn empty(&mut self, request: Request) -> Result<()> {
        if !matches!(self.success(request)?, (Reply::Empty, None)) {
            return Err(Failure::Protocol("expected empty success"));
        }
        Ok(())
    }
    fn denied_foreign(&mut self, request: Request) -> Result<()> {
        let response = self.call(request)?;
        if response.result != Err(-2) || response.memory.is_some() {
            return Err(Failure::Protocol(
                "foreign ID must return ENOENT without Memory",
            ));
        }
        Ok(())
    }
}

struct Buffer {
    id: u32,
    memory: Option<Memory>,
    mapping: Option<Mapping>,
}
impl Buffer {
    fn mapping(&self) -> Result<&Mapping> {
        self.mapping
            .as_ref()
            .ok_or(Failure::Protocol("missing ordinary CPU mapping"))
    }
    fn fill(&self, value: u8) -> Result<()> {
        let address = self.mapping()?.as_ptr() as *mut u8;
        // SAFETY: the exact16KiB ordinary mapping has WRITE rights. Caller has
        // not submitted work yet or has just waited for its actual output fence.
        for at in 0..PAGE_BYTES {
            unsafe { address.add(at).write_volatile(value) };
        }
        Ok(())
    }
    fn write(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > PAGE_BYTES {
            return Err(Failure::Protocol("CPU write extent"));
        }
        let address = self.mapping()?.as_ptr() as *mut u8;
        // SAFETY: same actual-fence and bounds rules as fill; no Rust reference
        // to these shared bytes survives publication or GPU execution.
        for (at, value) in bytes.iter().enumerate() {
            unsafe { address.add(at).write_volatile(*value) };
        }
        Ok(())
    }
    fn check(&self, guard: u8, pattern: Option<u32>) -> Result<()> {
        let address = self.mapping()?.as_ptr();
        // SAFETY: caller has waited for genuine completion before inspecting any
        // writable GPU output. Check the full retained16KiB ordinary WB mapping.
        if let Some(mismatch) = vectors::first_mismatch(
            |at| unsafe { address.add(at).read_volatile() },
            guard,
            pattern,
        ) {
            return Err(Failure::Data(mismatch));
        }
        Ok(())
    }
}

struct Realm {
    client: Client,
    vm: u32,
    queue: u32,
    sync: u32,
    last_point: u64,
    buffers: [Option<Buffer>; 6],
}
impl Realm {
    fn new(name: &'static str, channel: Channel) -> Self {
        Self {
            client: Client {
                name,
                channel,
                sequence: 1,
            },
            vm: 0,
            queue: 0,
            sync: 0,
            last_point: 0,
            buffers: core::array::from_fn(|_| None),
        }
    }
    fn buffer(&self, index: usize) -> Result<&Buffer> {
        self.buffers
            .get(index)
            .and_then(Option::as_ref)
            .ok_or(Failure::Protocol("missing retained BO"))
    }
    fn create_buffer(&mut self, index: usize, private: bool) -> Result<()> {
        if index >= self.buffers.len() || self.buffers[index].is_some() {
            return Err(Failure::Protocol("BO slot reuse"));
        }
        let (Reply::BoCreated { bo, size }, None) = self.client.success(Request::BoCreate {
            size: PAGE_BYTES as u64,
            flags: if private { 2 } else { 0 },
            vm: if private { self.vm } else { 0 },
        })?
        else {
            return Err(Failure::Protocol("BO create reply"));
        };
        // Retain every accepted resource ID before another fallible operation.
        self.buffers[index] = Some(Buffer {
            id: bo,
            memory: None,
            mapping: None,
        });
        if bo == 0 || size != PAGE_BYTES as u64 {
            return Err(Failure::Protocol("BO create extent"));
        }
        let (Reply::BoMap { size }, Some(memory)) = self.client.success(Request::BoMap { bo })?
        else {
            return Err(Failure::Protocol("BO map reply"));
        };
        let buffer = self.buffers[index].as_mut().unwrap();
        buffer.memory = Some(memory);
        if size != PAGE_BYTES as u64 {
            return Err(Failure::Protocol("BO map extent"));
        }
        buffer.mapping = Some(buffer.memory.as_ref().unwrap().map(
            0,
            PAGE_BYTES as u64,
            vm::READ | vm::WRITE,
        )?);
        buffer.check(0, None)?;
        Ok(())
    }
    fn initialize(&mut self, vectors: &Vectors<'_>, initial: u8) -> Result<[u8; 32]> {
        let (Reply::Hello(hello), None) = self.client.success(Request::Hello)? else {
            return Err(Failure::Protocol("Hello"));
        };
        hello.require_mesa_contract()?;
        for capability in [0x13, 0x14] {
            if !matches!(
                self.client.success(Request::GetCap { capability })?,
                (Reply::Cap(1), None)
            ) {
                return Err(Failure::Protocol("real binary/timeline sync support"));
            }
        }
        let (
            Reply::Params {
                reported_size,
                bytes,
            },
            None,
        ) = self.client.success(Request::GetParams { size: 592 })?
        else {
            return Err(Failure::Protocol("params reply"));
        };
        if reported_size != 592
            || bytes.len() != 592
            || u64::from_le_bytes(bytes[..8].try_into().unwrap()) & 1 == 0
            || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != 14
            || u32::from_le_bytes(bytes[12..16].try_into().unwrap()) != u32::from(b'G')
            || u32::from_le_bytes(bytes[20..24].try_into().unwrap()) != 0x8112
        {
            return Err(Failure::Protocol("qualified G14G/T8112 soft-fault feature"));
        }
        // This is owner-reported support. The primary owner log separately
        // records the actual decoded live Graph fault_control0xb calibration.
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        println!(
            "agx isolation {}: params592 sha256={:x}, soft-fault feature advertised",
            self.client.name,
            Sha256::digest(&bytes)
        );
        if !matches!(self.client.success(Request::GetTime)?, (Reply::Time(t), None) if t != 0) {
            return Err(Failure::Protocol("actual device time"));
        }
        let (Reply::VmCreated(vm), None) = self.client.success(Request::VmCreate {
            kernel_start: 0x4000000000,
            kernel_end: 0x4020000000,
        })?
        else {
            return Err(Failure::Protocol("VM create reply"));
        };
        self.vm = vm;
        if vm == 0 {
            return Err(Failure::Protocol("zero VM"));
        }
        let mut binds = Vec::new();
        binds.try_reserve_exact(5).map_err(|_| Error::NoMemory)?;
        for index in 0..5 {
            self.create_buffer(index, true)?;
            let buffer = self.buffer(index)?;
            let address = if index < 4 {
                buffer.fill(0)?;
                let section = vectors.payload().sections[index];
                buffer.write(section.bytes)?;
                section.address
            } else {
                buffer.fill(initial)?;
                vectors.payload().output
            };
            binds.push(Bind {
                flags: if index == 4 { 6 } else { 2 },
                bo: buffer.id,
                offset: 0,
                bytes: PAGE_BYTES as u64,
                address,
            });
        }
        self.client.empty(Request::VmBind { vm, binds })?;
        let (Reply::QueueCreated(queue), None) = self.client.success(Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: vectors.payload().usc_base,
        })?
        else {
            return Err(Failure::Protocol("queue create reply"));
        };
        self.queue = queue;
        let (Reply::SyncCreated(sync), None) = self
            .client
            .success(Request::SyncCreate { signaled: false })?
        else {
            return Err(Failure::Protocol("sync create reply"));
        };
        self.sync = sync;
        if queue == 0 || sync == 0 {
            return Err(Failure::Protocol("zero queue/sync"));
        }
        Ok(digest)
    }
    fn add_only_b(&mut self) -> Result<u32> {
        // An ordinary BO avoids VM-private ownership masking a namespace bug.
        self.create_buffer(5, false)?;
        self.buffer(5)?.fill(B_ONLY_INITIAL)?;
        let bo = self.buffer(5)?.id;
        let mut binds = Vec::new();
        binds.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        binds.push(Bind {
            flags: 6,
            bo,
            offset: 0,
            bytes: PAGE_BYTES as u64,
            address: vectors::ONLY_B,
        });
        self.client.empty(Request::VmBind { vm: self.vm, binds })?;
        Ok(bo)
    }
    fn own_ids(&self) -> [u32; 9] {
        let mut ids = [0; 9];
        ids[..3].copy_from_slice(&[self.vm, self.queue, self.sync]);
        for (index, buffer) in self.buffers.iter().enumerate() {
            ids[index + 3] = buffer.as_ref().map_or(0, |b| b.id);
        }
        ids
    }
    fn execute(&mut self, vectors: &Vectors<'_>, target: Target, hint: Target) -> Result<()> {
        self.buffer(2)?.write(&vectors.arguments(target))?;
        let mut commands = Vec::new();
        commands
            .try_reserve_exact(vectors::COMMAND_BYTES)
            .map_err(|_| Error::NoMemory)?;
        commands.extend_from_slice(&vectors.commands(hint));
        let point = self
            .last_point
            .checked_add(1)
            .ok_or(Failure::Protocol("fence point exhausted"))?;
        let mut syncs = Vec::new();
        syncs.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        syncs.push(SubmitSync {
            timeline: true,
            point: Point {
                handle: self.sync,
                value: point,
            },
        });
        self.client.empty(Request::Submit {
            queue: self.queue,
            in_sync_count: 0,
            syncs,
            commands,
        })?;
        let mut points = Vec::new();
        points.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        points.push(Point {
            handle: self.sync,
            value: point,
        });
        let deadline = sys::clock()
            .checked_add(5_000_000_000)
            .and_then(|value| i64::try_from(value).ok())
            .ok_or(Failure::Protocol("absolute device wait deadline"))?;
        if !matches!(
            self.client.success(Request::SyncWait {
                timeline: true,
                points,
                flags: 3, // WAIT_ALL | WAIT_FOR_SUBMIT
                absolute_timeout_ns: deadline,
            })?,
            (Reply::Wait { first_signaled: 0 }, None)
        ) {
            return Err(Failure::Protocol("real output fence wait"));
        }
        let mut handles = Vec::new();
        handles.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        handles.push(self.sync);
        if !matches!(
            self.client.success(Request::SyncQuery {
                handles,
                last_submitted: false,
            })?,
            (Reply::Query(points), None) if points.as_slice() == [point]
        ) {
            return Err(Failure::Protocol("completed output fence query"));
        }
        self.last_point = point;
        println!(
            "agx isolation {}: actual compute fence {point} complete, target={target:?}",
            self.client.name
        );
        Ok(())
    }
    fn reject_foreign(&mut self, bo: u32) -> Result<()> {
        if !vectors::is_foreign(&self.own_ids(), bo) {
            return Err(Failure::Protocol("probe ID also exists in A"));
        }
        self.client.denied_foreign(Request::BoMap { bo })?;
        let mut binds = Vec::new();
        binds.try_reserve_exact(1).map_err(|_| Error::NoMemory)?;
        binds.push(Bind {
            flags: 6,
            bo,
            offset: 0,
            bytes: PAGE_BYTES as u64,
            address: vectors::ONLY_B,
        });
        self.client
            .denied_foreign(Request::VmBind { vm: self.vm, binds })?;
        self.client.denied_foreign(Request::ObjectBind {
            bo,
            offset: 0,
            bytes: 16,
        })?;
        Ok(())
    }
}

struct Harness {
    result: Channel,
    realms: [Option<Realm>; 2],
    stage: u32,
    completed: u64,
    // A failed explicit ordinary-handle close is retained without retry/Drop.
    uncertain_alias_close: Option<Handle>,
}
impl Harness {
    fn realm(&self, side: usize) -> Result<&Realm> {
        self.realms[side]
            .as_ref()
            .ok_or(Failure::Protocol("missing renderer"))
    }
    fn realm_mut(&mut self, side: usize) -> Result<&mut Realm> {
        self.realms[side]
            .as_mut()
            .ok_or(Failure::Protocol("missing renderer"))
    }
    fn execute(&mut self, side: usize, vectors: &Vectors<'_>, target: Target) -> Result<()> {
        // A's unmapped destination is intentionally not a direct attachment;
        // every other real target is mapped in the issuing queue's own VM.
        let hint = if side == 0 { Target::Shared } else { target };
        self.realm_mut(side)?.execute(vectors, target, hint)?;
        self.completed += 1;
        Ok(())
    }
    fn check_outputs(&self, guard_a: u8, written: [bool; 3], pattern: u32) -> Result<()> {
        for ((side, buffer), (guard, filled)) in [(0, 4), (1, 4), (1, 5)].into_iter().zip(
            [guard_a, B_INITIAL, B_ONLY_INITIAL]
                .into_iter()
                .zip(written),
        ) {
            self.realm(side)?
                .buffer(buffer)?
                .check(guard, filled.then_some(pattern))?;
        }
        Ok(())
    }
    fn run(&mut self, factory: Channel, vectors: &Vectors<'_>) -> Result<()> {
        println!(
            "agx isolation: trusted harness, two restricted renderer connections; GPU-VM protection only"
        );
        let mut digests = [[0; 32]; 2];
        let a_initial = vectors.payload().initial;
        for (side, name, initial) in [(0, "A", a_initial), (1, "B", B_INITIAL)] {
            self.stage = 10 + side as u32 * 10;
            let raw = dross_rt::protocol::gpu::connect(factory.as_handle().as_raw())?;
            // SAFETY: CONNECT returned a new uniquely owned untyped slot; the
            // actual Channel type/restricted rights are verified next.
            let endpoint = unsafe { OwnedHandle::<Untyped>::from_raw(raw) };
            self.realms[side] = Some(Realm::new(name, channel(endpoint, true)?));
            digests[side] = self.realm_mut(side)?.initialize(vectors, initial)?;
        }
        drop(factory); // private harness admission only; never forwarded to apps
        if digests[0] != digests[1] {
            return Err(Failure::Protocol("connection device identity differs"));
        }
        let foreign_bo = self.realm_mut(1)?.add_only_b()?;
        if !vectors::is_foreign(&self.realm(0)?.own_ids(), foreign_bo) {
            return Err(Failure::Protocol("B-only BO is not absent in A"));
        }
        let pattern = vectors.payload().pattern;
        self.check_outputs(a_initial, [false; 3], pattern)?;

        self.stage = 30;
        self.execute(0, vectors, Target::Shared)?;
        self.check_outputs(a_initial, [true, false, false], pattern)?;
        println!("agx isolation: A same-VA store changed only A, full-page guards intact");

        self.stage = 40;
        self.realm(0)?.buffer(4)?.fill(A_RESET)?;
        self.execute(0, vectors, Target::OnlyB)?;
        self.check_outputs(A_RESET, [false; 3], pattern)?;
        println!("agx isolation: A unmapped store completed without modifying either B page");

        self.stage = 50;
        self.execute(1, vectors, Target::OnlyB)?;
        self.check_outputs(A_RESET, [false, false, true], pattern)?;
        println!("agx isolation: B mapped control store succeeded after A's unmapped store");

        self.stage = 60;
        self.realm_mut(0)?.reject_foreign(foreign_bo)?;
        self.check_outputs(A_RESET, [false, false, true], pattern)?;
        println!(
            "agx isolation: A foreign BoMap/VmBind/ObjectBind rejected ENOENT, no Memory grant"
        );

        self.stage = 70;
        self.execute(1, vectors, Target::Shared)?;
        self.check_outputs(A_RESET, [false, true, true], pattern)?;
        self.stage = 80;
        self.execute(0, vectors, Target::Shared)?;
        self.check_outputs(A_RESET, [true; 3], pattern)?;
        self.stage = 90;
        println!(
            "agx isolation: PASS five real compute fences, both connections usable, all guards intact"
        );
        Ok(())
    }
    fn report(&self, result: &Result<()>) {
        let status: i32 = if result.is_ok() { 0 } else { 1 };
        if let Err(error) = result {
            println!(
                "agx isolation: FAILED stage={} completed={} {error}; retaining all resources",
                self.stage, self.completed
            );
        }
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(b"AGXISO1\0");
        bytes[8..12].copy_from_slice(&status.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.stage.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.completed.to_le_bytes());
        // One nonblocking result send. Failure does not close a client or
        // cancel anything. The retained harness remains visible in kernel logs.
        match Message::try_from_bytes(&bytes).and_then(|message| {
            self.result
                .try_send(message)
                .map_err(|failure| failure.error)
        }) {
            Ok(()) => println!("agx isolation: result reported; parked until owner epoch reset"),
            Err(error) => {
                println!("agx isolation: result send failed {error:?}; parked retaining resources")
            }
        }
    }
}

pub fn run_isolation(boot: Handle) -> i32 {
    let inputs = match Inputs::read(boot) {
        Ok(inputs) => inputs,
        Err(error) => {
            println!("agx isolation: bootstrap rejected {error}; no renderer admitted");
            return 1;
        }
    };
    let bytes = match inputs.payload_bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            println!("agx isolation: payload snapshot rejected {error}; no renderer admitted");
            return 1;
        }
    };
    let mut harness = Harness {
        result: inputs.result,
        realms: core::array::from_fn(|_| None),
        stage: 1,
        completed: 0,
        uncertain_alias_close: None,
    };
    let result = match Vectors::new(&bytes) {
        Ok(vectors) => harness.run(inputs.factory, &vectors),
        Err(_) => Err(Failure::Protocol("qualified fill payload hash/parser")),
    };
    harness.report(&result);
    loop {
        // No implicit teardown even after successful GPU-VM protection checks.
        // Real final-job current-ASC-slot/context retirement is a separate gate.
        core::hint::black_box(&harness);
        dross_rt::thread::sleep(Duration::from_secs(1));
    }
}

impl Buffer {
    fn release_aliases(&mut self, uncertain: &mut Option<Handle>) -> Result<()> {
        if uncertain.is_some() {
            return Err(Failure::Protocol(
                "earlier ordinary close remains uncertain",
            ));
        }
        let mapping = self
            .mapping
            .take()
            .ok_or(Failure::Protocol("ordinary mapping already absent"))?;
        if let Err(failure) = mapping.unmap() {
            self.mapping = Some(failure.mapping);
            return Err(Failure::Native(failure.error));
        }
        let memory = self
            .memory
            .take()
            .ok_or(Failure::Protocol("ordinary Memory already absent"))?;
        // Consume the wrapper before explicit close, never close a borrowed raw
        // slot behind its owner. On failure retain the opaque slot without a
        // retry/Drop or an assumption that it was closed. The harness parks.
        let raw = memory.into_raw();
        if let Err(error) = sys::close(raw) {
            *uncertain = Some(raw);
            return Err(Failure::Native(error));
        }
        Ok(())
    }
}

impl Realm {
    fn unmap_app(&mut self, vectors: &Vectors<'_>) -> Result<()> {
        let mut binds = Vec::new();
        binds.try_reserve_exact(6).map_err(|_| Error::NoMemory)?;
        for (index, buffer) in self.buffers.iter().enumerate() {
            if buffer.is_none() {
                continue;
            }
            let address = match index {
                0..=3 => vectors.payload().sections[index].address,
                4 => vectors.payload().output,
                5 => vectors::ONLY_B,
                _ => return Err(Failure::Protocol("unexpected BO slot")),
            };
            binds.push(Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: PAGE_BYTES as u64,
                address,
            });
        }
        self.client.empty(Request::VmBind { vm: self.vm, binds })
    }
}

impl Harness {
    fn close_after_compute(&mut self, vectors: &Vectors<'_>) -> Result<()> {
        use crate::close_sequence::{Sequence, Step};
        let mut sequence = Sequence::after_compute(self.completed, self.stage)
            .map_err(|_| Failure::Protocol("five checked compute submissions required"))?;
        while let Some(step) = sequence.next() {
            self.stage = sequence.stage();
            println!("agx close: stage={} {step:?}", self.stage);
            match step {
                Step::Queue(side) => {
                    let realm = self.realm_mut(side)?;
                    realm
                        .client
                        .empty(Request::QueueDestroy { queue: realm.queue })?;
                }
                Step::Unmap(side) => self.realm_mut(side)?.unmap_app(vectors)?,
                Step::Sync(side) => {
                    let realm = self.realm_mut(side)?;
                    realm
                        .client
                        .empty(Request::SyncDestroy { sync: realm.sync })?;
                }
                Step::Vm(side) => {
                    let realm = self.realm_mut(side)?;
                    // Busy/error is a retained failure. Do not retry through a
                    // different path, clear the current slot or infer authority
                    // from the already-completed fences/DestroyContext reply.
                    realm.client.empty(Request::VmDestroy { vm: realm.vm })?;
                }
                Step::Bo { side, index } => {
                    let realm = self.realm_mut(side)?;
                    let bo = realm.buffer(index)?.id;
                    realm.client.empty(Request::BoClose { bo })?;
                }
                Step::CheckAliases => {
                    // Retained ordinary references must still own the frames
                    // after every BO close. Inspect guards before releasing any.
                    self.check_outputs(A_RESET, [true; 3], vectors.payload().pattern)?;
                }
                Step::ReleaseAliases(side) => {
                    let realm = self.realms[side]
                        .as_mut()
                        .ok_or(Failure::Protocol("missing renderer"))?;
                    for buffer in realm.buffers.iter_mut().flatten() {
                        buffer.release_aliases(&mut self.uncertain_alias_close)?;
                    }
                }
            }
            // No timestamp object was created by the shared compute route:
            // foreign ObjectBind was required to fail. There is therefore no
            // owned ObjectUnbind to send or hidden timestamp authority to drop.
            sequence
                .confirmed(step)
                .map_err(|_| Failure::Protocol("teardown order"))?;
        }
        self.stage = sequence.stage();
        if self.uncertain_alias_close.is_some()
            || self.realms.iter().flatten().any(|realm| {
                realm
                    .buffers
                    .iter()
                    .flatten()
                    .any(|buffer| buffer.mapping.is_some() || buffer.memory.is_some())
            })
        {
            return Err(Failure::Protocol("ordinary alias release incomplete"));
        }
        println!(
            "agx close: PASS five real jobs, both queues/VMs and all BOs explicitly closed; guards verified, ordinary aliases released"
        );
        Ok(())
    }
    fn report_close(&self, result: &Result<()>) -> core::result::Result<(), Error> {
        if result.is_ok() && (self.completed != 5 || self.stage != 320) {
            return Err(Error::InvalidArgs);
        }
        if let Err(error) = result {
            println!(
                "agx close: FAILED stage={} completed={} {error}; parking with remaining custody",
                self.stage, self.completed
            );
        }
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(b"AGXCLS1\0");
        bytes[8..12].copy_from_slice(&i32::from(result.is_err()).to_le_bytes());
        bytes[12..16].copy_from_slice(&self.stage.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.completed.to_le_bytes());
        self.result
            .try_send(Message::try_from_bytes(&bytes)?)
            .map_err(|failure| failure.error)
    }
}

pub fn run_close(boot: Handle) -> i32 {
    let inputs = match Inputs::read(boot) {
        Ok(inputs) => inputs,
        Err(error) => {
            println!("agx close: bootstrap rejected {error}; no renderer admitted");
            return 1;
        }
    };
    let bytes = match inputs.payload_bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            println!("agx close: payload snapshot rejected {error}; no renderer admitted");
            return 1;
        }
    };
    let mut harness = Harness {
        result: inputs.result,
        realms: core::array::from_fn(|_| None),
        stage: 1,
        completed: 0,
        uncertain_alias_close: None,
    };
    let result = match Vectors::new(&bytes) {
        Ok(vectors) => harness
            .run(inputs.factory, &vectors)
            .and_then(|()| harness.close_after_compute(&vectors)),
        Err(_) => Err(Failure::Protocol("qualified fill payload hash/parser")),
    };
    let report = harness.report_close(&result);
    if result.is_ok() && report.is_ok() {
        // Every client teardown operation has an actual checked reply, guards were
        // read while ordinary aliases remained valid, and their checked release
        // has finished. Closing these client channels is now ordinary process
        // exit; the owner still independently proves its empty realm graph.
        println!("agx close: distinct success reported; exiting0 after checked teardown");
        return 0;
    }
    if let Err(error) = report {
        println!("agx close: result send failed {error:?}; parking with remaining custody");
    }
    loop {
        core::hint::black_box(&harness);
        dross_rt::thread::sleep(Duration::from_secs(1));
    }
}
