#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::abi::{Error, rights};
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    process_controls();
    task_snapshots(b.handle("system").unwrap());
    let image = b.handle("fixture").unwrap();
    let server = b.handle("server").unwrap();
    let (client, service) = sys::channel_create().unwrap();
    // Missing rights must fail before creating a child or moving bootstrap.
    let read_only = sys::dup(client, rights::READ).unwrap();
    assert_eq!(
        sys::spawn_linux_served(read_only, image, &["fixture"], &[], None, None),
        Err(Error::AccessDenied)
    );
    sys::close(read_only).unwrap();
    let no_transfer = sys::dup(client, rights::READ | rights::WRITE).unwrap();
    assert_eq!(
        sys::spawn_linux_served(no_transfer, image, &["fixture"], &[], None, None),
        Err(Error::AccessDenied)
    );
    sys::close(no_transfer).unwrap();
    let daemon = bootstrap::spawn(
        server,
        "unixd",
        Builder::default()
            .handle("service", service)
            .value("hostname", "served")
            .handle(
                "rootfs",
                sys::dup(
                    b.handle("rootfs").unwrap(),
                    rights::READ | rights::MAP | rights::TRANSFER,
                )
                .unwrap(),
            ),
        u64::MAX,
    )
    .unwrap();
    let malformed_image = sys::mem_create(4096, 0).unwrap();
    let (boot, retained) = sys::channel_create().unwrap();
    assert_eq!(
        sys::spawn_linux_served(client, malformed_image, &["invalid"], &[], Some(boot), None),
        Err(Error::BadElf)
    );
    sys::channel_write(boot, b"restored", &[]).unwrap();
    let mut check = [0; 8];
    sys::channel_read(retained, &mut check, &mut [], sys::after_ms(5000)).unwrap();
    assert_eq!(&check, b"restored");
    for h in [boot, retained, malformed_image] {
        sys::close(h).unwrap();
    }
    let mut children = alloc::vec::Vec::new();
    for _ in 0..8 {
        children.push(
            sys::spawn_linux_served(client, image, &["fixture", "normal"], &[], None, None)
                .unwrap(),
        );
    }
    for child in children {
        assert_eq!(sys::process_wait(child, sys::after_ms(20_000)).unwrap(), 0);
        sys::close(child).unwrap();
    }
    sys::close(client).unwrap();
    assert_eq!(sys::process_wait(daemon, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(daemon).unwrap();
    println!(
        "personality: concurrent calls, copy faults, native bypass, fork, exec and namespace passed"
    );
    for mode in 0..6 {
        let (client, service) = sys::channel_create().unwrap();
        let worker = if mode != 0 {
            Some(
                dross_rt::thread::spawn(u64::MAX, move || {
                    use dross_rt::abi::personality as wire;
                    let mut bytes = [0; wire::CALL_BYTES];
                    let mut handles = [Handle(0)];
                    let (_, nh) =
                        sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000))
                            .unwrap();
                    assert_eq!(nh, 1);
                    match mode {
                        1 => sys::channel_write(handles[0], b"bad", &[]).unwrap(),
                        2 => sys::channel_write(
                            handles[0],
                            &wire::header(wire::READ, 0, 0, wire::MAX_COPY as u64 + 1),
                            &[],
                        )
                        .unwrap(),
                        3 => {
                            sys::channel_write(handles[0], &wire::header(wire::READ, 0, 0, 0), &[])
                                .unwrap();
                            let mut status = [0; 8];
                            sys::channel_read(
                                handles[0],
                                &mut status,
                                &mut [],
                                sys::after_ms(5000),
                            )
                            .unwrap();
                            sys::channel_write(
                                handles[0],
                                &wire::header(wire::LEGACY, 0, 0, 0),
                                &[],
                            )
                            .unwrap();
                        }
                        4 => {
                            let extra = sys::notify_create().unwrap();
                            sys::channel_write(
                                handles[0],
                                &wire::header(wire::COMPLETE, 0, 0, 0),
                                &[extra],
                            )
                            .unwrap();
                        }
                        _ => {
                            let pause = sys::notify_create().unwrap();
                            let _ = sys::notify_wait(pause, sys::after_ms(6000));
                            sys::close(pause).unwrap();
                            assert_eq!(
                                sys::channel_write(
                                    handles[0],
                                    &wire::header(wire::COMPLETE, 0, 0, 0),
                                    &[]
                                ),
                                Err(Error::PeerClosed)
                            );
                        }
                    }
                    sys::close(handles[0]).unwrap();
                    sys::close(service).unwrap();
                })
                .unwrap(),
            )
        } else {
            sys::close(service).unwrap();
            None
        };
        let child = load_fixture(client, image, "failure");
        assert_eq!(sys::process_wait(child, sys::after_ms(10_000)).unwrap(), 0);
        sys::close(child).unwrap();
        sys::close(client).unwrap();
        if let Some(worker) = worker {
            sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
            sys::close(worker).unwrap();
        }
    }
    println!("personality: server death, malformed replies, forbidden fallback and timeout passed");
    execution_context(image);
    execution_replace(image);
    launch_rights(image);
    copy_test(image);
    println!("personality: memory protocol and expired call capability passed");
    next_test(image);
    println!("personality: calls served without waking the caller passed");
    0
}

/// Copies through a stopped caller's reply channel leave it stopped, and PERSONALITY_NEXT tells the kernel's calls from
/// anything else written to the service channel.
fn next_test(image: Handle) {
    use dross_rt::abi::{personality as wire, sys as number};
    let (client, service) = sys::channel_create().unwrap();
    let forger = sys::dup(client, rights::ALL).unwrap();
    let worker = dross_rt::thread::spawn(u64::MAX, move || {
        let mut bytes = alloc::vec![0; wire::CALL_BYTES];
        let mut handles = [Handle(0); 2];
        // A request anyone with the service channel could write is not the kernel's.
        let (forged, theirs) = sys::channel_create().unwrap();
        let request = wire::Request { number: 39, pid: 1, tid: 1, args: [0; 6] };
        sys::channel_write(forger, &request.encode(), &[theirs]).unwrap();
        let (n, nh, forwarded) = sys::personality_next(service, None, &mut bytes, &mut handles).unwrap();
        assert_eq!((n, nh, forwarded), (wire::REQUEST_BYTES, 1, false));
        let copy = |number: u64, reply: Handle, address: u64, value: &mut u64| {
            sys::raw(number, [reply.0 as u64, address, value as *mut u64 as u64, 8, 0, 0])
        };
        let mut value = 0u64;
        assert_eq!(copy(number::PERSONALITY_READ, handles[0], 4096, &mut value), Err(Error::WrongType));
        sys::close(handles[0]).unwrap();
        sys::close(forged).unwrap();
        sys::close(forger).unwrap();
        let (n, nh, forwarded) = sys::personality_next(service, None, &mut bytes, &mut handles).unwrap();
        assert_eq!((n, nh, forwarded), (wire::CALL_BYTES, 1, true));
        let request = wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap();
        assert_eq!(request.number, 1000);
        let context = wire::decode_context(&bytes).unwrap();
        assert_eq!((context[9], context[18]), (request.args[0], 0x23));
        let reply = handles[0];
        assert_eq!(copy(number::PERSONALITY_READ, reply, request.args[0], &mut value), Ok(8));
        assert_eq!(value, 0x12345678);
        value = 0xabcdef;
        assert_eq!(copy(number::PERSONALITY_WRITE, reply, request.args[0], &mut value), Ok(8));
        // Faults as a copy through the caller would, and the caller is still there for the next one.
        assert_eq!(copy(number::PERSONALITY_READ, reply, 1, &mut value), Err(Error::InvalidArgs));
        assert_eq!(copy(number::PERSONALITY_WRITE, reply, 1, &mut value), Err(Error::InvalidArgs));
        let expired = sys::dup(reply, rights::ALL).unwrap();
        let (_, nh, forwarded) = sys::personality_next(service, Some((reply, 0)), &mut bytes, &mut handles).unwrap();
        assert!(forwarded);
        assert_eq!(nh, 1);
        // That the same thread has called again means the first call is over: its authority has gone.
        assert_eq!(copy(number::PERSONALITY_READ, expired, request.args[0], &mut value), Err(Error::PeerClosed));
        sys::close(expired).unwrap();
        sys::channel_write(handles[0], &wire::header(wire::EXIT, 0, 1, 0), &[]).unwrap();
        sys::close(handles[0]).unwrap();
        sys::close(service).unwrap();
    })
    .unwrap();
    let child = load_fixture(client, image, "c");
    assert_eq!(sys::process_wait(child, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(child).unwrap();
    sys::close(client).unwrap();
    sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
    sys::close(worker).unwrap();
}

fn copy_test(image: Handle) {
    use dross_rt::abi::personality as wire;
    let (client, service) = sys::channel_create().unwrap();
    let worker = dross_rt::thread::spawn(u64::MAX, move || {
        let mut bytes = [0; wire::CALL_BYTES];
        let mut handles = [Handle(0)];
        let (n, nh) =
            sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        assert_eq!(n, wire::CALL_BYTES);
        let req = wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap();
        assert_eq!(nh, 1);
        assert_eq!(req.number, 1000);
        let reply = handles[0];
        sys::channel_write(reply, &wire::header(wire::READ, 0, req.args[0], 8), &[]).unwrap();
        let mut output = [0; 16];
        let (n, _) = sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(n, 16);
        assert_eq!(
            u64::from_le_bytes(output[8..].try_into().unwrap()),
            0x12345678
        );
        let mut write = wire::header(wire::WRITE, 0, req.args[0], 8).to_vec();
        write.extend_from_slice(&0xabcdefu64.to_le_bytes());
        sys::channel_write(reply, &write, &[]).unwrap();
        sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(&output[..8], &[0; 8]);
        sys::channel_write(reply, &wire::header(wire::READ, 0, 1, 8), &[]).unwrap();
        let (n, _) = sys::channel_read(reply, &mut output, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(n, 8);
        assert_eq!(i64::from_le_bytes(output[..8].try_into().unwrap()), -14);
        sys::channel_write(reply, &wire::header(wire::COMPLETE, 0, 0, 0), &[]).unwrap();
        let pause = sys::notify_create().unwrap();
        let _ = sys::notify_wait(pause, sys::after_ms(100));
        sys::close(pause).unwrap();
        assert_eq!(
            sys::channel_write(reply, &wire::header(wire::COMPLETE, 99, 0, 0), &[]),
            Err(Error::PeerClosed)
        );
        sys::close(reply).unwrap();
        sys::close(service).unwrap();
    })
    .unwrap();
    let child = load_fixture(client, image, "copy");
    assert_eq!(sys::process_wait(child, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(child).unwrap();
    sys::close(client).unwrap();
    sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
    sys::close(worker).unwrap();
}

fn load_fixture(endpoint: Handle, image: Handle, mode: &str) -> Handle {
    use dross_unixd::loader::{self, Memory, Owned};
    let account = Owned::new(sys::account_child(Handle(0), 64 << 20).unwrap());
    let image = Memory::adopt(sys::dup(image, rights::READ | rights::MAP).unwrap(), false).unwrap();
    let argv = alloc::format!("fixture\0{mode}\0");
    let (p, entry, stack) = loader::load(
        &image,
        b"fixture",
        argv.as_bytes(),
        &[],
        [0; 4],
        account.handle(),
        endpoint,
        None,
        None,
    )
    .unwrap();
    p.start(entry, stack).unwrap()
}

fn process_controls() {
    use dross_rt::abi::{task, vm};
    let process = sys::process_create(None, None, "controlled", None).unwrap();
    assert_eq!(sys::process_info(process).unwrap().threads, 0);
    let memory = sys::mem_create(4096, 0).unwrap();
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    // Native exit(42), without depending on an executable loader or libc.
    let code = [
        0x48u8, 0xc7, 0xc0, 1, 0, 0, 0x40, 0x48, 0xc7, 0xc7, 42, 0, 0, 0, 0x0f, 0x05, 0x0f, 0x0b,
    ];
    for (i, byte) in code.iter().enumerate() {
        unsafe {
            ((at as *mut u8).add(i)).write_volatile(*byte);
        }
    }
    let executable = sys::dup(memory, rights::READ | rights::EXECUTE | rights::MAP).unwrap();
    let mapping = task::Map {
        offset: 0,
        length: 4096,
        address: 0x400000,
        flags: vm::READ | vm::EXECUTE,
    };
    let inspect = sys::dup(process, rights::READ).unwrap();
    assert_eq!(
        sys::process_map(inspect, executable, mapping),
        Err(Error::AccessDenied)
    );
    assert_eq!(sys::process_terminate(inspect, 1), Err(Error::AccessDenied));
    assert_eq!(
        sys::process_start(inspect, 0x400000, 0x500000, 0, u64::MAX),
        Err(Error::AccessDenied)
    );
    sys::process_map(process, executable, mapping).unwrap();
    assert_eq!(
        sys::process_vm(process, task::PROTECT, 0x400000, 4096, vm::READ | vm::WRITE),
        Err(Error::AccessDenied)
    );
    let stack = sys::mem_create(4096, 0).unwrap();
    sys::process_map(
        process,
        stack,
        task::Map {
            offset: 0,
            length: 4096,
            address: 0x500000,
            flags: vm::READ | vm::WRITE,
        },
    )
    .unwrap();
    assert_eq!(sys::process_info(process).unwrap().mapped_bytes, 8192);
    let mut context = task::Context::default();
    context.registers[17] = 0x400000;
    context.registers[20] = 0x501000;
    context.registers[18] = 8;
    context.registers[19] = u64::MAX;
    context.registers[21] = 16;
    context.tls = u64::MAX;
    assert_eq!(
        sys::process_start_context(process, &context, u64::MAX),
        Err(Error::InvalidArgs)
    );
    context.tls = 0;
    let stack_view = sys::vm_map(stack, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    // Preparing the second store must not publish a child or apply the first.
    unsafe {
        (stack_view as *mut u32).write_volatile(0xfeedbeef);
    }
    let mut actions = task::StartupActions {
        exit_word: 0x500004,
        parent_tid: 0x500000,
        child_tid: 0,
        flags: 3,
    };
    let start = |actions: &task::StartupActions| {
        sys::raw(
            dross_rt::abi::sys::PROCESS_START_CONTEXT,
            [
                process.0 as u64,
                &context as *const _ as u64,
                u64::MAX,
                actions as *const _ as u64,
                0,
                0,
            ],
        )
    };
    for _ in 0..8 {
        assert_eq!(start(&actions), Err(Error::OutOfRange));
        assert_eq!(sys::process_info(process).unwrap().threads, 0);
        assert_eq!(
            unsafe { (stack_view as *const u32).read_volatile() },
            0xfeedbeef
        );
    }
    actions.child_tid = 0x500004;
    let thread = Handle(start(&actions).unwrap() as u32);
    assert_eq!(sys::process_wait(process, sys::after_ms(5000)).unwrap(), 42);
    assert_ne!(
        unsafe { (stack_view as *const u32).read_volatile() },
        0xfeedbeef
    );
    assert_eq!(
        unsafe { ((stack_view + 4) as *const u32).read_volatile() },
        0
    );
    sys::vm_unmap(stack_view, 4096).unwrap();
    sys::thread_wait(thread, sys::after_ms(5000)).unwrap();
    for h in [thread, inspect, stack, executable, memory, process] {
        sys::close(h).unwrap();
    }
    sys::vm_unmap(at, 4096).unwrap();
    println!(
        "personality: generic process construction, rights, mapping ceilings and context validation passed"
    );
}

fn launch_rights(image: Handle) {
    use dross_unixd::loader::Owned;
    let process = Owned::new(sys::process_create(None, None, "readonly-result", None).unwrap());
    let limited = sys::dup(
        process.handle(),
        rights::READ | rights::WAIT | rights::TRANSFER,
    )
    .unwrap();
    let (client, service) = sys::channel_create().unwrap();
    let worker = dross_rt::thread::spawn(u64::MAX, move || {
        let mut bytes = alloc::vec![0; 65536];
        let mut handles = [Handle(0); 5];
        let (_, nh) =
            sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        sys::channel_write(handles[0], &0i64.to_le_bytes(), &[limited]).unwrap();
        for h in &handles[..nh] {
            sys::close(*h).unwrap();
        }
        sys::close(service).unwrap();
    })
    .unwrap();
    let child = sys::spawn_linux_served(client, image, &["fixture"], &[], None, None).unwrap();
    assert_eq!(sys::process_terminate(child, 1), Err(Error::AccessDenied));
    assert_eq!(sys::process_info(child).unwrap().threads, 0);
    sys::close(child).unwrap();
    sys::close(client).unwrap();
    sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
    sys::close(worker).unwrap();
    println!("personality: launch rollback and returned capability rights passed");
}

fn execution_context(image: Handle) {
    use dross_rt::abi::{personality as wire, task};
    use dross_unixd::loader::{self, Memory, Owned};
    let account = Owned::new(sys::account_child(Handle(0), 64 << 20).unwrap());
    let image = Memory::adopt(sys::dup(image, rights::READ | rights::MAP).unwrap(), false).unwrap();
    let (client, service) = sys::channel_create().unwrap();
    let (ready, notification) = sys::channel_create().unwrap();
    let (process, entry, stack) = loader::load(
        &image,
        b"fixture",
        b"fixture\0jump\0",
        &[],
        [0; 4],
        account.handle(),
        client,
        None,
        None,
    )
    .unwrap();
    let source = process.handle();
    let worker = dross_rt::thread::spawn(u64::MAX, move || {
        let mut bytes = [0; wire::CALL_BYTES];
        let mut handles = [Handle(0)];
        sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        let request = wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap();
        assert_eq!(request.number, 1001);
        let destination = request.args[0];
        sys::channel_write(handles[0], &wire::header(wire::COMPLETE, 0, 0, 0), &[]).unwrap();
        sys::close(handles[0]).unwrap();
        sys::channel_write(notification, b"ready", &[]).unwrap();
        sys::close(notification).unwrap();
        sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        assert_eq!(wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap().number, wire::UPCALL);
        let reply = handles[0];
        sys::channel_write(reply, &wire::header(wire::CAPTURE, 0, 0, 0), &[]).unwrap();
        let mut context_bytes = [0; 8 + 23 * 8];
        let mut snapshot = [Handle(0); 4];
        let (n, nh) = sys::channel_read(
            reply,
            &mut context_bytes,
            &mut snapshot,
            sys::after_ms(5000),
        )
        .unwrap();
        assert_eq!(n, context_bytes.len());
        assert_eq!(nh, 4);
        for h in &snapshot[1..] {
            sys::close(*h).unwrap();
        }
        let snapshot = Owned::new(snapshot[0]);
        let mut context = task::Context::default();
        for (word, raw) in context
            .registers
            .iter_mut()
            .zip(context_bytes[8..8 + 22 * 8].chunks_exact(8))
        {
            *word = u64::from_le_bytes(raw.try_into().unwrap());
        }
        context.tls = u64::from_le_bytes(context_bytes[8 + 22 * 8..].try_into().unwrap());
        context.registers[17] = destination;
        context.registers[20] = (context.registers[20].saturating_sub(128) & !15) - 8;
        let child =
            Owned::new(sys::process_create(None, Some(client), "snapshot-child", None).unwrap());
        sys::process_copy_space(source, child.handle(), false).unwrap();
        let thread = Owned::new(
            sys::process_start_snapshot(child.handle(), snapshot.handle(), &context).unwrap(),
        );
        assert_eq!(
            sys::process_wait(child.handle(), sys::after_ms(5000)).unwrap(),
            0
        );
        sys::thread_wait(thread.handle(), sys::after_ms(5000)).unwrap();
        let mut message = wire::header(wire::RESUME, 0, 0, 23 * 8).to_vec();
        for word in context.registers {
            message.extend_from_slice(&word.to_le_bytes());
        }
        message.extend_from_slice(&context.tls.to_le_bytes());
        sys::channel_write(reply, &message, &[snapshot.handle()]).unwrap();
        let _ = snapshot.take();
        sys::close(reply).unwrap();
        sys::close(service).unwrap();
    })
    .unwrap();
    let (process, thread) = process.start_with_thread(entry, stack).unwrap();
    let mut got = [0; 5];
    sys::channel_read(ready, &mut got, &mut [], sys::after_ms(5000)).unwrap();
    sys::close(ready).unwrap();
    sys::thread_interrupt(thread).unwrap();
    assert_eq!(
        sys::process_wait(process, sys::after_ms(10_000)).unwrap(),
        0
    );
    sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
    for h in [worker, thread, process, client] {
        sys::close(h).unwrap();
    }
    println!(
        "personality: CPU upcall, captured registers, address-space clone and FPU snapshots passed"
    );
}

fn execution_replace(image: Handle) {
    use dross_rt::abi::{personality as wire, task, vm};
    use dross_unixd::loader::Owned;
    for bad in [true, false] {
        let (client, service) = sys::channel_create().unwrap();
        let worker = dross_rt::thread::spawn(u64::MAX, move || {
            let mut bytes = [0; wire::CALL_BYTES];
            let mut handles = [Handle(0)];
            sys::channel_read(service, &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
            assert_eq!(wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap().number, 1002);
            let reply = Owned::new(handles[0]);
            let target = Owned::new(sys::process_create(None, None, "replacement", None).unwrap());
            let memory = Owned::new(sys::mem_create(4096, 0).unwrap());
            let at = sys::vm_map(memory.handle(), 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
            let code = [
                0x48u8, 0xc7, 0xc0, 1, 0, 0, 0x40, 0x48, 0xc7, 0xc7, 43, 0, 0, 0, 0x0f, 0x05, 0x0f,
                0x0b,
            ];
            for (i, byte) in code.iter().enumerate() {
                unsafe {
                    (at as *mut u8).add(i).write_volatile(*byte);
                }
            }
            sys::process_map(
                target.handle(),
                memory.handle(),
                task::Map {
                    offset: 0,
                    length: 4096,
                    address: 0x400000,
                    flags: vm::READ | vm::EXECUTE,
                },
            )
            .unwrap();
            let stack = Owned::new(sys::mem_create(4096, 0).unwrap());
            sys::process_map(
                target.handle(),
                stack.handle(),
                task::Map {
                    offset: 0,
                    length: 4096,
                    address: 0x500000,
                    flags: vm::READ | vm::WRITE,
                },
            )
            .unwrap();
            let mut context = task::Context::default();
            context.registers[17] = 0x400000;
            context.registers[20] = 0x501000;
            let mut message = wire::header(wire::REPLACE, 0, 0, 23 * 8).to_vec();
            for word in context.registers {
                message.extend_from_slice(&word.to_le_bytes());
            }
            message.extend_from_slice(&context.tls.to_le_bytes());
            if bad {
                // A wrong snapshot type must be rejected before replacing any mappings.
                sys::channel_write(reply.handle(), &message, &[target.handle(), stack.handle()])
                    .unwrap();
                let _ = target.take();
                let _ = stack.take();
            } else {
                sys::channel_write(reply.handle(), &message, &[target.handle()]).unwrap();
                let _ = target.take();
            }
            sys::vm_unmap(at, 4096).unwrap();
            sys::close(service).unwrap();
        })
        .unwrap();
        let child = load_fixture(client, image, if bad { "bad-replace" } else { "replace" });
        assert_eq!(
            sys::process_wait(child, sys::after_ms(10_000)).unwrap(),
            if bad { 0 } else { 43 }
        );
        sys::thread_wait(worker, sys::after_ms(5000)).unwrap();
        for h in [worker, child, client] {
            sys::close(h).unwrap();
        }
    }
    println!("personality: atomic execution replacement and validation rollback passed");
}

fn task_snapshots(system: Handle) {
    use dross_rt::abi::{sys as native, task::Snapshot};
    let denied = sys::dup(system, rights::WRITE).unwrap();
    let mut snapshot = Snapshot::default();
    assert_eq!(
        sys::raw(
            native::TASK_NEXT,
            [denied.0 as u64, 0, &mut snapshot as *mut _ as u64, 0, 0, 0]
        ),
        Err(Error::AccessDenied)
    );
    sys::close(denied).unwrap();
    let tid = sys::raw(native::THREAD_SELF, [0; 6]).unwrap();
    let mut after = 0;
    let mut found = false;
    loop {
        let next = sys::raw(
            native::TASK_NEXT,
            [
                system.0 as u64,
                after,
                &mut snapshot as *mut _ as u64,
                0,
                0,
                0,
            ],
        )
        .unwrap();
        if next == 0 {
            break;
        }
        assert!(next > after);
        assert_eq!(next, snapshot.pid);
        assert!(snapshot.runnable <= 1);
        if next == tid {
            assert!(snapshot.name.starts_with(b"personality-test"));
            found = true;
        }
        after = next;
    }
    assert!(found);
    println!("personality: read-only task enumeration and authority checks passed");
}
