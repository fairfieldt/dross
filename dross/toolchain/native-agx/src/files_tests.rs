//! Host-only transport/ownership fixtures. No GPU execution is supplied here.
use super::*;
use crate::client::Received;
use apple_agx_service::wire::{self, Encoded, Op, Point};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
    thread,
};

#[derive(Clone)]
struct Memory {
    bytes: u64,
    byte: Arc<AtomicU8>,
}
#[derive(Default)]
struct Block {
    op: Option<Op>,
    entered: bool,
    released: bool,
}
#[derive(Default)]
struct Server {
    next: AtomicU32,
    clock: AtomicU64,
    rows: Mutex<BTreeMap<u32, (Kind, u32)>>,
    bos: Mutex<BTreeMap<u32, Memory>>,
    calls: Mutex<Vec<Request>>,
    fail: Mutex<Option<(Op, Error)>>,
    lose: Mutex<Option<Op>>,
    /// The owner takes this long to answer this op, on the fixture's clock.
    slow: Mutex<Option<(Op, u64)>>,
    expire_after: Mutex<Option<Op>>,
    block: Mutex<Block>,
    changed: Condvar,
    /// The owner's end of the connection is closed (it exited, or retired the realm and closed it).
    closed: std::sync::atomic::AtomicBool,
}
impl Server {
    fn create(&self, kind: Kind, vm: u32) -> u32 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(self.rows.lock().unwrap().insert(id, (kind, vm)).is_none());
        id
    }
    fn remove(&self, id: u32, kind: Kind) {
        assert_eq!(self.rows.lock().unwrap().remove(&id).unwrap().0, kind);
    }
    fn block(&self, op: Op) {
        *self.block.lock().unwrap() = Block {
            op: Some(op),
            ..Default::default()
        };
    }
    fn wait_blocked(&self) {
        let mut block = self.block.lock().unwrap();
        while !block.entered {
            let (next, timeout) = self
                .changed
                .wait_timeout(block, Duration::from_secs(2))
                .unwrap();
            assert!(
                !timeout.timed_out(),
                "fixture did not reach actual transport call"
            );
            block = next;
        }
    }
    fn release(&self) {
        self.block.lock().unwrap().released = true;
        self.changed.notify_all();
    }
    fn pause(&self, op: Op) {
        let mut block = self.block.lock().unwrap();
        if block.op == Some(op) {
            block.entered = true;
            self.changed.notify_all();
            while !block.released {
                block = self.changed.wait(block).unwrap();
            }
        }
    }
    fn count(&self, op: Op) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.op() == op)
            .count()
    }
}
#[derive(Clone)]
struct Owner(Arc<Server>);
impl Transport for Owner {
    type Memory = Memory;
    fn clock(&self) -> u64 {
        self.0.clock.load(Ordering::SeqCst)
    }
    fn memory_size(&self, memory: &Memory) -> Result<u64> {
        Ok(memory.bytes)
    }
    fn peer_closed(&self) -> bool {
        self.0.closed.load(Ordering::SeqCst)
    }
    fn exchange(&self, packet: &Encoded, deadline: u64) -> Result<Received<Memory>> {
        assert!(deadline > self.clock());
        let request = wire::decode_request(
            &packet.channel_bytes().unwrap(),
            packet.header.body_memory.then_some(packet.body.as_slice()),
        )
        .unwrap();
        let op = request.request.op();
        self.0.calls.lock().unwrap().push(request.request.clone());
        self.0.pause(op);
        let failed = {
            let mut failure = self.0.fail.lock().unwrap();
            if failure.is_some_and(|(expected, _)| expected == op) {
                failure.take()
            } else {
                None
            }
        };
        let mut memory = None;
        let reply = if let Some((_, error)) = failed {
            Err(-error.0)
        } else {
            Ok(match request.request {
                Request::Hello => Reply::Hello(Hello {
                    uapi_sha256: wire::MESA_UAPI_SHA256,
                    features: wire::REQUIRED_MESA_FEATURES,
                    major: 1,
                    minor: 0,
                    patch: 0,
                    name: "asahi".into(),
                    date: "host fixture".into(),
                    description: "no GPU executor".into(),
                    compatible: "test,agx".into(),
                }),
                Request::GetTime => Reply::Time(19),
                Request::VmCreate { .. } => Reply::VmCreated(self.0.create(Kind::Vm, 0)),
                Request::QueueCreate { vm, .. } => {
                    Reply::QueueCreated(self.0.create(Kind::Queue, vm))
                }
                Request::ObjectBind { .. } => Reply::ObjectBound(self.0.create(Kind::Object, 0)),
                Request::SyncCreate { .. } => Reply::SyncCreated(self.0.create(Kind::Sync, 0)),
                Request::BoCreate { size, vm, .. } => {
                    let size = (size + 16383) & !16383;
                    let bo = self.0.create(Kind::Bo, vm);
                    self.0.bos.lock().unwrap().insert(
                        bo,
                        Memory {
                            bytes: size,
                            byte: Arc::new(AtomicU8::new(0x51)),
                        },
                    );
                    Reply::BoCreated { bo, size }
                }
                Request::BoMap { bo } => {
                    let grant = self.0.bos.lock().unwrap().get(&bo).unwrap().clone();
                    let size = grant.bytes;
                    memory = Some(grant);
                    Reply::BoMap { size }
                }
                Request::QueueDestroy { queue } => {
                    self.0.remove(queue, Kind::Queue);
                    Reply::Empty
                }
                Request::ObjectUnbind { object } => {
                    self.0.remove(object, Kind::Object);
                    Reply::Empty
                }
                Request::VmDestroy { vm } => {
                    assert!(
                        !self
                            .0
                            .rows
                            .lock()
                            .unwrap()
                            .values()
                            .any(|&(kind, parent)| kind == Kind::Queue && parent == vm)
                    );
                    self.0.remove(vm, Kind::Vm);
                    Reply::Empty
                }
                Request::SyncDestroy { sync } => {
                    self.0.remove(sync, Kind::Sync);
                    Reply::Empty
                }
                Request::BoClose { bo } => {
                    self.0.remove(bo, Kind::Bo);
                    self.0.bos.lock().unwrap().remove(&bo);
                    Reply::Empty
                }
                Request::SyncSignal { .. } => {
                    self.0.release();
                    Reply::Empty
                }
                Request::SyncWait { .. } => Reply::Wait { first_signaled: 0 },
                Request::VmBind { .. } => Reply::Empty,
                _ => return Err(Error::UNSUPPORTED),
            })
        };
        {
            let mut loss = self.0.lose.lock().unwrap();
            if *loss == Some(op) {
                loss.take();
                return Err(Error::NO_DEVICE);
            }
        }
        if let Some((_, ns)) = self.0.slow.lock().unwrap().filter(|(slow, _)| *slow == op) {
            let now = self.0.clock.fetch_add(ns, Ordering::SeqCst) + ns;
            if now >= deadline {
                return Err(Error::NO_DEVICE);
            }
        }
        if *self.0.expire_after.lock().unwrap() == Some(op) {
            self.0.clock.store(CLOSE_NS + 1, Ordering::SeqCst);
        }
        let reply = wire::encode_reply(&wire::ReplyPacket {
            request_id: request.request_id,
            op,
            result: reply,
        })
        .unwrap();
        Ok(Received {
            bytes: reply.channel_bytes().unwrap(),
            memory,
        })
    }
}
type Registry = Mutex<Files<Owner>>;
fn fixture() -> (Arc<Registry>, Arc<Server>, i32) {
    let server = Arc::new(Server::default());
    let connection = Connection::admit(Owner(server.clone())).unwrap();
    let mut files = Files::default();
    let anchor = files.initialize(connection).unwrap();
    (Arc::new(Mutex::new(files)), server, anchor)
}
fn call(files: &Registry, fd: i32, request: Request) -> Result<Reply> {
    let operation = files.lock().unwrap().acquire(fd)?;
    operation.request(request)
}
fn close(files: &Registry, fd: i32) -> Result<()> {
    let final_file = files.lock().unwrap().close(fd)?;
    if let Some(file) = final_file {
        file.finish_close()?;
    }
    Ok(())
}
fn vm(files: &Registry, fd: i32) -> u32 {
    let Reply::VmCreated(id) = call(
        files,
        fd,
        Request::VmCreate {
            kernel_start: 0x3000000000,
            kernel_end: 0x3800000000,
        },
    )
    .unwrap() else {
        panic!()
    };
    id
}
fn bo(files: &Registry, fd: i32) -> u32 {
    let Reply::BoCreated { bo, .. } = call(
        files,
        fd,
        Request::BoCreate {
            size: 16384,
            flags: 0,
            vm: 0,
        },
    )
    .unwrap() else {
        panic!()
    };
    bo
}

#[test]
fn open_scopes_are_distinct_dup_is_an_alias_and_anchor_stays_metadata_only() {
    let (files, server, anchor) = fixture();
    assert_eq!(
        call(
            &files,
            anchor,
            Request::VmCreate {
                kernel_start: 0x3000000000,
                kernel_end: 0x3800000000
            }
        ),
        Err(Error::ACCESS)
    );
    let a = files.lock().unwrap().open(anchor).unwrap();
    let b = files.lock().unwrap().open(anchor).unwrap();
    assert_eq!(
        files
            .lock()
            .unwrap()
            .acquire(a)
            .unwrap()
            .identity()
            .compatible,
        "test,agx"
    );
    let duplicate = files.lock().unwrap().duplicate(a, 4096).unwrap();
    let avm = vm(&files, a);
    let bvm = vm(&files, b);
    assert_eq!(server.count(Op::Hello), 1);
    close(&files, a).unwrap();
    assert_eq!(server.count(Op::VmDestroy), 0);
    assert_eq!(
        call(&files, duplicate, Request::GetTime),
        Ok(Reply::Time(19))
    );
    assert_eq!(
        call(&files, b, Request::VmDestroy { vm: avm }),
        Err(Error::BAD_FD)
    );
    close(&files, duplicate).unwrap();
    assert!(!server.rows.lock().unwrap().contains_key(&avm));
    assert!(server.rows.lock().unwrap().contains_key(&bvm));
    assert_eq!(call(&files, b, Request::GetTime), Ok(Reply::Time(19)));
    close(&files, b).unwrap();
    assert!(server.rows.lock().unwrap().is_empty());
    assert!(matches!(
        files.lock().unwrap().close(anchor),
        Err(Error::ACCESS)
    ));
}

#[test]
fn final_close_uses_attested_names_in_dependency_order() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let vm = vm(&files, fd);
    let bo = bo(&files, fd);
    call(
        &files,
        fd,
        Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: 0x1100000000,
        },
    )
    .unwrap();
    call(
        &files,
        fd,
        Request::ObjectBind {
            bo,
            offset: 0,
            bytes: 8,
        },
    )
    .unwrap();
    call(&files, fd, Request::SyncCreate { signaled: false }).unwrap();
    close(&files, fd).unwrap();
    let ops: Vec<_> = server
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(Request::op)
        .collect();
    assert_eq!(
        &ops[ops.len() - 5..],
        &[
            Op::QueueDestroy,
            Op::ObjectUnbind,
            Op::VmDestroy,
            Op::SyncDestroy,
            Op::BoClose
        ]
    );
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn explicit_destroy_is_not_repeated_by_final_close() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let vm = vm(&files, fd);
    let bo = bo(&files, fd);
    call(&files, fd, Request::BoClose { bo }).unwrap();
    call(&files, fd, Request::VmDestroy { vm }).unwrap();
    close(&files, fd).unwrap();
    assert_eq!(server.count(Op::BoClose), 1);
    assert_eq!(server.count(Op::VmDestroy), 1);
}

#[test]
fn partial_initialization_failure_retires_the_prior_vm() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    *server.fail.lock().unwrap() = Some((Op::BoCreate, Error::NO_MEMORY));
    assert_eq!(
        call(
            &files,
            fd,
            Request::BoCreate {
                size: 16384,
                flags: 0,
                vm: 0
            }
        ),
        Err(Error::NO_MEMORY)
    );
    close(&files, fd).unwrap();
    assert_eq!(server.count(Op::VmDestroy), 1);
    assert_eq!(server.count(Op::BoClose), 0);
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn successful_create_is_owned_before_c_copyout_can_fail() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    // Discard the successful reply, as a caller whose later copy-out faults does.
    let _ = vm(&files, fd);
    close(&files, fd).unwrap();
    assert_eq!(server.count(Op::VmDestroy), 1);
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn lost_create_reply_never_invents_an_id_or_proves_close() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    *server.lose.lock().unwrap() = Some(Op::VmCreate);
    assert_eq!(
        call(
            &files,
            fd,
            Request::VmCreate {
                kernel_start: 0x3000000000,
                kernel_end: 0x3800000000
            }
        ),
        Err(Error::NO_DEVICE)
    );
    let retained = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(retained.finish_close(), Err(Error::NO_DEVICE));
    let state = retained.state.lock().unwrap();
    assert_eq!(state.phase, Phase::Retained);
    assert_eq!(state.resources.len(), 1);
    assert!(state.resources[0].id.is_none());
    assert_eq!(server.count(Op::VmDestroy), 0);
    assert_eq!(server.rows.lock().unwrap().len(), 1);
    assert!(matches!(
        files.lock().unwrap().open(anchor),
        Err(Error::NO_DEVICE)
    ));
}

#[test]
fn final_close_waits_for_admitted_create_without_holding_registry_lock() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    server.block(Op::VmCreate);
    let operation = files.lock().unwrap().acquire(fd).unwrap();
    let worker = thread::spawn(move || {
        operation.request(Request::VmCreate {
            kernel_start: 0x3000000000,
            kernel_end: 0x3800000000,
        })
    });
    server.wait_blocked();
    let closing = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(closing.state.lock().unwrap().in_flight, 1);
    let closer = thread::spawn(move || closing.finish_close());
    assert_eq!(call(&files, anchor, Request::GetTime), Ok(Reply::Time(19)));
    assert!(files.lock().unwrap().acquire(fd).is_err());
    server.release();
    worker.join().unwrap().unwrap();
    closer.join().unwrap().unwrap();
    assert_eq!(server.count(Op::VmDestroy), 1);
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn admitted_wait_and_signal_can_finish_while_last_close_waits() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let Reply::SyncCreated(sync) =
        call(&files, fd, Request::SyncCreate { signaled: false }).unwrap()
    else {
        panic!()
    };
    let waiting = files.lock().unwrap().acquire(fd).unwrap();
    let signaling = files.lock().unwrap().acquire(fd).unwrap();
    server.block(Op::SyncWait);
    let worker = thread::spawn(move || {
        waiting.request(Request::SyncWait {
            timeline: true,
            points: vec![Point {
                handle: sync,
                value: 9,
            }],
            flags: 4,
            absolute_timeout_ns: i64::MAX,
        })
    });
    server.wait_blocked();
    let closing = files.lock().unwrap().close(fd).unwrap().unwrap();
    let closer = thread::spawn(move || closing.finish_close());
    assert_eq!(
        signaling.request(Request::SyncSignal {
            timeline: true,
            points: vec![Point {
                handle: sync,
                value: 9
            }]
        }),
        Ok(Reply::Empty)
    );
    drop(signaling);
    worker.join().unwrap().unwrap();
    closer.join().unwrap().unwrap();
    assert_eq!(server.count(Op::SyncDestroy), 1);
}

#[test]
fn dup_and_final_close_race_cannot_close_or_retire_twice() {
    for _ in 0..32 {
        let (files, server, anchor) = fixture();
        let fd = files.lock().unwrap().open(anchor).unwrap();
        vm(&files, fd);
        let table = files.clone();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let other = barrier.clone();
        let duplicate = thread::spawn(move || {
            other.wait();
            table.lock().unwrap().duplicate(fd, 0)
        });
        barrier.wait();
        close(&files, fd).unwrap();
        match duplicate.join().unwrap() {
            Ok(alias) => close(&files, alias).unwrap(),
            Err(error) => assert_eq!(error, Error::BAD_FD),
        }
        assert_eq!(server.count(Op::VmDestroy), 1);
        assert!(server.rows.lock().unwrap().is_empty());
    }
}

#[test]
fn ordinary_cpu_memory_alias_survives_file_and_gem_retirement() {
    let (files, server, anchor) = fixture();
    let a = files.lock().unwrap().open(anchor).unwrap();
    let b = files.lock().unwrap().open(anchor).unwrap();
    let bo = bo(&files, a);
    let operation = files.lock().unwrap().acquire(a).unwrap();
    let cookie = operation.map_cookie(bo).unwrap();
    let (mapping, offset) = operation.memory(cookie, 4096).unwrap();
    assert_eq!(offset, 0);
    let other = files.lock().unwrap().acquire(b).unwrap();
    assert!(matches!(other.memory(cookie, 4096), Err(Error::BAD_FD)));
    drop(other);
    mapping.byte.store(0xa5, Ordering::SeqCst);
    drop(operation);
    close(&files, a).unwrap();
    assert!(server.bos.lock().unwrap().is_empty());
    assert_eq!(mapping.byte.load(Ordering::SeqCst), 0xa5);
    mapping.byte.store(0x17, Ordering::SeqCst);
    assert_eq!(mapping.byte.load(Ordering::SeqCst), 0x17);
    close(&files, b).unwrap();
}

#[test]
fn cleanup_failure_retains_names_and_poisons_other_files() {
    let (files, server, anchor) = fixture();
    let a = files.lock().unwrap().open(anchor).unwrap();
    let b = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, a);
    *server.fail.lock().unwrap() = Some((Op::VmDestroy, Error(5)));
    let retained = files.lock().unwrap().close(a).unwrap().unwrap();
    assert_eq!(retained.finish_close(), Err(Error(5)));
    assert_eq!(retained.state.lock().unwrap().phase, Phase::Retained);
    assert_eq!(server.rows.lock().unwrap().len(), 1);
    assert!(matches!(
        files.lock().unwrap().acquire(b),
        Err(Error::NO_DEVICE)
    ));
}

#[test]
fn cleanup_deadline_never_claims_remaining_resources_released() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    call(&files, fd, Request::SyncCreate { signaled: false }).unwrap();
    *server.expire_after.lock().unwrap() = Some(Op::VmDestroy);
    let retained = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(retained.finish_close(), Err(Error::NO_DEVICE));
    assert_eq!(server.count(Op::SyncDestroy), 0);
    assert_eq!(server.rows.lock().unwrap().len(), 1);
    assert_eq!(retained.state.lock().unwrap().phase, Phase::Retained);
}

#[test]
fn lost_destroy_reply_is_not_retried_or_accepted_as_retirement() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let vm = vm(&files, fd);
    *server.lose.lock().unwrap() = Some(Op::VmDestroy);
    let retained = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(retained.finish_close(), Err(Error::NO_DEVICE));
    assert_eq!(server.count(Op::VmDestroy), 1);
    // The test owner completed the effect; the client did not receive its proof.
    assert!(server.rows.lock().unwrap().is_empty());
    let state = retained.state.lock().unwrap();
    assert_eq!(state.phase, Phase::Retained);
    assert_eq!(state.resources.len(), 1);
    assert_eq!(state.resources[0].id, Some(vm));
}

#[test]
fn admitted_call_timeout_roots_a_later_attested_resource_without_normal_close() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    server.block(Op::VmCreate);
    let operation = files.lock().unwrap().acquire(fd).unwrap();
    let worker = thread::spawn(move || {
        operation.request(Request::VmCreate {
            kernel_start: 0x3000000000,
            kernel_end: 0x3800000000,
        })
    });
    server.wait_blocked();
    let retained = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(retained.finish_close(), Err(Error::NO_DEVICE));
    assert_eq!(retained.state.lock().unwrap().phase, Phase::Retained);
    server.release();
    assert_eq!(worker.join().unwrap(), Err(Error::NO_DEVICE));
    assert_eq!(server.count(Op::VmDestroy), 0);
    assert_eq!(server.rows.lock().unwrap().len(), 1);
    let state = retained.state.lock().unwrap();
    assert_eq!(state.resources.len(), 1);
    assert!(state.resources[0].id.is_some());
    assert_eq!(state.in_flight, 0);
}

#[test]
fn ioctl_lease_extends_through_post_reply_copyout() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let operation = files.lock().unwrap().acquire(fd).unwrap();
    let (replied, received) = std::sync::mpsc::channel();
    let (copyout, continue_copyout) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let Reply::VmCreated(id) = operation
            .request(Request::VmCreate {
                kernel_start: 0x3000000000,
                kernel_end: 0x3800000000,
            })
            .unwrap()
        else {
            panic!()
        };
        replied.send(id).unwrap();
        continue_copyout.recv().unwrap();
        // The native wrapper similarly retains this operation until the C
        // projector finishes STORE, even though its RPC reply arrived earlier.
        let caller_output = id;
        drop(operation);
        caller_output
    });
    let id = received.recv().unwrap();
    let final_file = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(final_file.state.lock().unwrap().in_flight, 1);
    let closer = thread::spawn(move || final_file.finish_close());
    assert_eq!(server.count(Op::VmDestroy), 0);
    copyout.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), id);
    closer.join().unwrap().unwrap();
    assert_eq!(server.count(Op::VmDestroy), 1);
}

#[test]
fn a_lost_anchor_reconnects_through_the_factory_only_when_one_is_given() {
    let (files, server, anchor) = fixture();
    let old = files.lock().unwrap().open(anchor).unwrap();
    let old_vm = vm(&files, old);
    *server.fail.lock().unwrap() = Some((Op::GetTime, Error::NO_DEVICE));
    assert_eq!(call(&files, old, Request::GetTime), Err(Error::NO_DEVICE));
    // No factory: the program's first connection was its only one.
    assert_eq!(files.lock().unwrap().open(anchor), Err(Error::NO_DEVICE));
    let restarted = Arc::new(Server::default());
    let factory = restarted.clone();
    let mut refused = true;
    files.lock().unwrap().set_reconnect(Box::new(move || {
        if std::mem::take(&mut refused) {
            return Err(Error::NO_DEVICE);
        }
        Connection::admit(Owner(factory.clone()))
    }));
    // A failed reconnect leaves the anchor as it was, and the next open tries again.
    assert_eq!(files.lock().unwrap().open(anchor), Err(Error::NO_DEVICE));
    let fresh = files.lock().unwrap().open(anchor).unwrap();
    assert_eq!(restarted.count(Op::Hello), 1);
    assert_eq!(call(&files, fresh, Request::GetTime), Ok(Reply::Time(19)));
    vm(&files, fresh);
    assert!(restarted.rows.lock().unwrap().len() == 1);
    // Files of the old connection stay lost, and a second open shares the new connection.
    assert_eq!(call(&files, old, Request::VmDestroy { vm: old_vm }), Err(Error::NO_DEVICE));
    let second = files.lock().unwrap().open(anchor).unwrap();
    assert_eq!(call(&files, second, Request::GetTime), Ok(Reply::Time(19)));
    assert_eq!(restarted.count(Op::Hello), 1);
    // Only the anchor reconnects; a lost ordinary file is not a factory.
    assert_eq!(files.lock().unwrap().open(old), Err(Error::NO_DEVICE));
    assert!(matches!(files.lock().unwrap().close(anchor), Err(Error::ACCESS)));
}

#[test]
fn a_lost_anchor_reconnects_when_the_driver_only_asks_about_it() {
    // Device enumeration checks the anchor (validity, stat, ioctls) before any open.
    let (files, server, anchor) = fixture();
    let old = files.lock().unwrap().open(anchor).unwrap();
    *server.fail.lock().unwrap() = Some((Op::GetTime, Error::NO_DEVICE));
    assert_eq!(call(&files, old, Request::GetTime), Err(Error::NO_DEVICE));
    assert!(files.lock().unwrap().acquire(anchor).is_err());
    let restarted = Arc::new(Server::default());
    let factory = restarted.clone();
    files.lock().unwrap().set_reconnect(Box::new(move || Connection::admit(Owner(factory.clone()))));
    files.lock().unwrap().revive(anchor).unwrap();
    assert!(files.lock().unwrap().acquire(anchor).is_ok());
    assert_eq!(restarted.count(Op::Hello), 1);
    // A live anchor is left alone, and a lost ordinary file is not a factory.
    files.lock().unwrap().revive(anchor).unwrap();
    files.lock().unwrap().revive(old).unwrap();
    assert_eq!(restarted.count(Op::Hello), 1);
    assert!(files.lock().unwrap().acquire(old).is_err());
    let duplicate = files.lock().unwrap().duplicate(anchor, 0).unwrap();
    assert!(files.lock().unwrap().acquire(duplicate).is_ok());
}

#[test]
fn a_destroy_slower_than_one_rpc_margin_still_closes_inside_the_close_window() {
    // As at a session end on hallow, where agxd's queue retirement took about 0.9 s of a 1 s close.
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    *server.slow.lock().unwrap() = Some((Op::VmDestroy, 1_500_000_000));
    close(&files, fd).unwrap();
    assert!(server.rows.lock().unwrap().is_empty());
    // An answer later than the whole window is a failed close: custody is retained, not presumed released.
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    *server.slow.lock().unwrap() = Some((Op::VmDestroy, CLOSE_NS + 1));
    assert_eq!(close(&files, fd), Err(Error::NO_DEVICE));
}

#[test]
fn a_lost_file_closes_once_its_owner_has_gone_and_an_owner_answers_again() {
    // #2056: vkQuake destroyed its lost VkDevice after an agxd restart, and the close parked its main thread.
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    *server.fail.lock().unwrap() = Some((Op::GetTime, Error::NO_DEVICE));
    assert_eq!(call(&files, fd, Request::GetTime), Err(Error::NO_DEVICE));
    server.closed.store(true, Ordering::SeqCst);
    let restarted = Arc::new(Server::default());
    let factory = restarted.clone();
    files.lock().unwrap().set_reconnect(Box::new(move || Connection::admit(Owner(factory.clone()))));
    let lost = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(lost.finish_close(), Err(Error::NO_DEVICE));
    assert!(lost.owner_gone());
    // An owner answers through the factory, and the anchor is now its connection.
    assert_eq!(files.lock().unwrap().reach_owner(), Ok(true));
    assert_eq!(restarted.count(Op::Hello), 1);
    lost.abandon();
    assert_eq!(lost.state.lock().unwrap().phase, Phase::Closed);
    assert!(lost.state.lock().unwrap().resources.is_empty());
    // Nothing was sent to either owner for it, and the program goes on with the new one.
    assert_eq!(server.count(Op::VmDestroy), 0);
    assert_eq!(restarted.count(Op::VmDestroy), 0);
    let fresh = files.lock().unwrap().open(anchor).unwrap();
    assert_eq!(call(&files, fresh, Request::GetTime), Ok(Reply::Time(19)));
    // A live anchor is reached without another connection.
    assert_eq!(files.lock().unwrap().reach_owner(), Ok(true));
    assert_eq!(restarted.count(Op::Hello), 1);
}

#[test]
fn a_lost_file_whose_owner_is_still_there_is_not_known_retired() {
    // A reply that never came, or a malformed one, with the owner's end open: the realm may still run.
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    vm(&files, fd);
    *server.fail.lock().unwrap() = Some((Op::GetTime, Error::NO_DEVICE));
    assert_eq!(call(&files, fd, Request::GetTime), Err(Error::NO_DEVICE));
    let lost = files.lock().unwrap().close(fd).unwrap().unwrap();
    assert_eq!(lost.finish_close(), Err(Error::NO_DEVICE));
    assert!(!lost.owner_gone());
}

#[test]
fn without_a_factory_no_owner_is_reached_and_a_failed_reconnect_is_an_error() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    *server.fail.lock().unwrap() = Some((Op::GetTime, Error::NO_DEVICE));
    assert_eq!(call(&files, fd, Request::GetTime), Err(Error::NO_DEVICE));
    server.closed.store(true, Ordering::SeqCst);
    assert_eq!(files.lock().unwrap().reach_owner(), Ok(false));
    // The next run isn't up yet: the caller tries again, and parks once its bound has passed.
    files.lock().unwrap().set_reconnect(Box::new(|| Err(Error::NO_DEVICE)));
    assert_eq!(files.lock().unwrap().reach_owner(), Err(Error::NO_DEVICE));
}

fn bind(bo: u32, address: u64, flags: u32) -> wire::Bind {
    wire::Bind {
        flags,
        bo,
        offset: 0,
        bytes: 16384,
        address,
    }
}
/// A VM with `n` BOs bound, and the BOs.
fn bound(files: &Registry, fd: i32, n: u64) -> (u32, Vec<u32>) {
    let vm = vm(files, fd);
    let bos: Vec<u32> = (0..n).map(|_| bo(files, fd)).collect();
    for (i, &bo) in bos.iter().enumerate() {
        let binds = vec![bind(bo, 0x1000000 + i as u64 * 16384, 6)];
        call(files, fd, Request::VmBind { vm, binds }).unwrap();
    }
    (vm, bos)
}
fn free(files: &Registry, fd: i32, vm: u32, bos: &[u32]) {
    for (i, &bo) in bos.iter().enumerate() {
        let binds = vec![bind(bo, 0x1000000 + i as u64 * 16384, 1)];
        assert_eq!(
            call(files, fd, Request::VmBind { vm, binds }),
            Ok(Reply::Empty)
        );
        assert_eq!(call(files, fd, Request::BoClose { bo }), Ok(Reply::Empty));
    }
}

#[test]
fn a_run_of_frees_goes_to_the_owner_as_one_vm_bind_before_the_next_call() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let (vm, bos) = bound(&files, fd, 3);
    let binds = server.count(Op::VmBind);
    free(&files, fd, vm, &bos);
    assert_eq!(server.count(Op::VmBind), binds);
    assert_eq!(server.count(Op::BoClose), 0);
    call(&files, fd, Request::GetTime).unwrap();
    assert_eq!(server.count(Op::VmBind), binds + 1);
    let calls = server.calls.lock().unwrap().clone();
    let batch = calls
        .iter()
        .rev()
        .find_map(|r| match r {
            Request::VmBind { binds, .. } => Some(binds.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(batch.iter().map(|b| b.bo).collect::<Vec<_>>(), bos);
    assert_eq!(server.count(Op::BoClose), 3);
    // The closes went after the unbinds, and before the call that sent them.
    let ops: Vec<Op> = calls.iter().map(Request::op).collect();
    assert_eq!(
        &ops[ops.len() - 5..],
        &[
            Op::VmBind,
            Op::BoClose,
            Op::BoClose,
            Op::BoClose,
            Op::GetTime
        ]
    );
    assert!(
        bos.iter()
            .all(|bo| !server.rows.lock().unwrap().contains_key(bo))
    );
    close(&files, fd).unwrap();
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn a_bind_after_held_unbinds_goes_after_them_and_a_lone_close_is_not_held() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let (vm, bos) = bound(&files, fd, 2);
    let binds = vec![bind(bos[0], 0x1000000, 1)];
    call(&files, fd, Request::VmBind { vm, binds }).unwrap();
    // The freed range bound again, to the other BO: the held unbind goes first.
    let binds = vec![bind(bos[1], 0x1000000, 6)];
    call(&files, fd, Request::VmBind { vm, binds }).unwrap();
    let calls = server.calls.lock().unwrap().clone();
    let last: Vec<u32> = calls[calls.len() - 2..]
        .iter()
        .map(|r| match r {
            Request::VmBind { binds, .. } => binds[0].flags,
            _ => panic!("{r:?}"),
        })
        .collect();
    assert_eq!(last, [1, 6]);
    // Nothing held: a close goes at once.
    call(&files, fd, Request::BoClose { bo: bos[0] }).unwrap();
    assert_eq!(server.count(Op::BoClose), 1);
    close(&files, fd).unwrap();
}

#[test]
fn a_refused_batch_goes_again_one_unbind_at_a_time() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let (vm, bos) = bound(&files, fd, 3);
    let binds = server.count(Op::VmBind);
    free(&files, fd, vm, &bos);
    *server.fail.lock().unwrap() = Some((Op::VmBind, Error::INVALID));
    call(&files, fd, Request::GetTime).unwrap();
    assert_eq!(server.count(Op::VmBind), binds + 1 + 3);
    assert_eq!(server.count(Op::BoClose), 3);
    close(&files, fd).unwrap();
    assert!(server.rows.lock().unwrap().is_empty());
}

#[test]
fn a_final_close_drops_held_unbinds_and_still_closes_held_bos() {
    let (files, server, anchor) = fixture();
    let fd = files.lock().unwrap().open(anchor).unwrap();
    let (vm, bos) = bound(&files, fd, 2);
    let binds = server.count(Op::VmBind);
    free(&files, fd, vm, &bos);
    close(&files, fd).unwrap();
    assert_eq!(server.count(Op::VmBind), binds);
    assert_eq!(server.count(Op::VmDestroy), 1);
    assert_eq!(server.count(Op::BoClose), 2);
    assert!(server.rows.lock().unwrap().is_empty());
}
