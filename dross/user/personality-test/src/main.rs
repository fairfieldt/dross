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
    barrier_message_passing();
    #[cfg(not(target_arch = "x86_64"))]
    icache_multihart(b.handle("system").unwrap());
    task_snapshots(b.handle("system").unwrap());
    let image = b.handle("fixture").unwrap();
    overlapping_syscall(image);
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
    let concurrent_start = sys::clock();
    let mut children = alloc::vec::Vec::new();
    for _ in 0..8 {
        children.push(
            sys::spawn_linux_served(client, image, &["fixture", "normal"], &[], None, None)
                .unwrap(),
        );
    }
    for child in children {
        let wait_ms = if cfg!(target_arch = "riscv64") {
            60_000
        } else {
            20_000
        };
        assert_eq!(sys::process_wait(child, sys::after_ms(wait_ms)).unwrap(), 0);
        sys::close(child).unwrap();
    }
    println!(
        "personality: concurrent fixtures completed in {} ms",
        (sys::clock() - concurrent_start) / 1_000_000
    );
    sys::close(client).unwrap();
    assert_eq!(sys::process_wait(daemon, sys::after_ms(10_000)).unwrap(), 0);
    sys::close(daemon).unwrap();
    println!(
        "personality: concurrent calls, copy faults, direct Linux clocks, native bypass, fork, exec and namespace passed"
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
        // Even a correctly sized context supplied by userspace has no forwarding authority.
        let mut forged_call = alloc::vec![0; wire::CALL_BYTES];
        forged_call[..wire::REQUEST_BYTES].copy_from_slice(&request.encode());
        sys::channel_write(forger, &forged_call, &[theirs]).unwrap();
        let (n, nh, forwarded) = sys::personality_next(service, None, &mut bytes, &mut handles).unwrap();
        assert_eq!((n, nh, forwarded), (wire::CALL_BYTES, 1, false));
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
        #[cfg(target_arch = "x86_64")]
        assert_eq!((context[9], context[18]), (request.args[0], 0x23));
        #[cfg(target_arch = "riscv64")]
        {
            assert_eq!(wire::CALL_BYTES, wire::REQUEST_BYTES + 36 * 8);
            assert_eq!(context[10], request.args[0]);
            assert_eq!(context[17], request.number);
            assert_eq!(context[4], 0xfedcba9876543210);
            assert_eq!(context[dross_rt::abi::task::REGISTER_WORDS], context[4]);
            assert!(context[32] < dross_rt::abi::USER_TOP);
            assert_eq!(context[33] & (1 << 8), 0);
        }
        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(wire::CALL_BYTES, wire::REQUEST_BYTES + 36 * 8);
            assert_eq!(context[0], request.args[0]);
            assert_eq!(context[8], request.number);
            assert_eq!(context[34], 0xfedcba9876543210);
            assert_eq!(context[dross_rt::abi::task::REGISTER_WORDS], context[34]);
            assert!(context[32] < dross_rt::abi::USER_TOP);
            assert_eq!(context[33] & 0xf, 0);
        }
        let reply = handles[0];
        let read_only = sys::dup(reply, rights::READ).unwrap();
        assert_eq!(copy(number::PERSONALITY_READ, read_only, request.args[0], &mut value), Err(Error::AccessDenied));
        sys::close(read_only).unwrap();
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
    #[cfg(not(target_arch = "x86_64"))]
    assert_eq!(
        sys::process_vm(
            p.handle(),
            dross_rt::abi::task::PROTECT,
            dross_rt::abi::USER_TOP - 4096,
            4096,
            dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE
        ),
        Err(Error::AccessDenied)
    );
    p.start(entry, stack).unwrap()
}

fn overlapping_syscall(image: Handle) {
    use dross_rt::abi::{personality as wire, task};
    use dross_unixd::loader::Owned;
    #[cfg(target_arch = "x86_64")]
    const OVERLAP: u64 = 228;
    #[cfg(not(target_arch = "x86_64"))]
    const OVERLAP: u64 = 113;

    let (client, service) = sys::channel_create().unwrap();
    let client = Owned::new(client);
    let service = Owned::new(service);
    for (endpoint, mode) in [(0, task::SUPERVISOR_LINUX), (client.handle().0 as u64, 2)] {
        assert_eq!(
            sys::raw(dross_rt::abi::sys::PROCESS_CREATE, [0, endpoint, 0, 0, 0, mode]),
            Err(Error::InvalidArgs),
        );
    }
    let child = Owned::new(load_fixture(client.handle(), image, "overlap"));
    let receive = || {
        let mut bytes = [0; wire::CALL_BYTES];
        let mut handles = [Handle(0)];
        let (n, nh) = sys::channel_read(service.handle(), &mut bytes, &mut handles, sys::after_ms(5000)).unwrap();
        assert_eq!((n, nh), (wire::CALL_BYTES, 1));
        (wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap(), Owned::new(handles[0]))
    };
    let (request, reply) = receive();
    assert_eq!(request.number, OVERLAP);
    assert_eq!(request.pid, sys::process_info(child.handle()).unwrap().pid);
    assert_eq!(request.args[0], 1);
    assert_ne!(request.args[1], 0);
    assert_eq!(request.args[2..], [0x12345678, 44, 55, 66]);
    sys::channel_write(reply.handle(), &wire::header(wire::COMPLETE, 0x2468, 0, 0), &[]).unwrap();
    drop(reply);

    let (fault, reply) = receive();
    assert_eq!((fault.number, fault.pid, fault.tid), (wire::FAULT, request.pid, request.tid));
    sys::channel_write(reply.handle(), &wire::header(wire::EXIT, 0, 1, 0), &[]).unwrap();
    assert_eq!(sys::process_wait(child.handle(), sys::after_ms(5000)).unwrap(), 0);
    println!("personality: overlapping syscall and native fault reached the generic supervisor");
}

fn set_context(context: &mut dross_rt::abi::task::Context, pc: u64, sp: u64) {
    #[cfg(target_arch = "x86_64")]
    {
        context.registers[17] = pc;
        context.registers[20] = sp;
    }
    #[cfg(target_arch = "riscv64")]
    {
        context.registers[32] = pc;
        context.registers[2] = sp;
    }
    #[cfg(target_arch = "aarch64")]
    {
        context.registers[32] = pc;
        context.registers[31] = sp;
    }
}
fn context_stack(context: &dross_rt::abi::task::Context) -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        context.registers[20]
    }
    #[cfg(target_arch = "riscv64")]
    {
        context.registers[2]
    }
    #[cfg(target_arch = "aarch64")]
    {
        context.registers[31]
    }
}
fn native_exit_code(status: u32, tagged: bool) -> alloc::vec::Vec<u8> {
    let number = dross_rt::abi::sys::PROCESS_EXIT as u32
        | if tagged { dross_rt::abi::NATIVE as u32 } else { 0 };
    #[cfg(target_arch = "x86_64")]
    {
        let mut code = alloc::vec![0x48, 0xc7, 0xc0];
        code.extend_from_slice(&number.to_le_bytes());
        code.extend_from_slice(&[0x48, 0xc7, 0xc7]);
        code.extend_from_slice(&status.to_le_bytes());
        code.extend_from_slice(&[0x0f, 0x05, 0x0f, 0x0b]);
        code
    }
    #[cfg(target_arch = "riscv64")]
    {
        [
            0x000008b7u32 | (number & !0xfff),
            0x00088893 | ((number & 0xfff) << 20),
            0x00000513 | status << 20,
            0x00000073,
            0x00100073,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    }
    // movz x8,number[31:16],lsl #16; movk x8,number[15:0]; movz x0,#status; svc #0; brk #0
    #[cfg(target_arch = "aarch64")]
    {
        [0xd2a00008u32 | ((number >> 16) << 5), 0xf2800008 | ((number & 0xffff) << 5),
         0xd2800000 | status << 5, 0xd4000001, 0xd4200000]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    }
}
fn process_controls() {
    use dross_rt::abi::{task, vm};
    let process = sys::process_create(None, None, "controlled", None).unwrap();
    assert_eq!(sys::process_info(process).unwrap().threads, 0);
    let memory = sys::mem_create(4096, 0).unwrap();
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    // Legacy untagged native exit(42), without an executable loader or libc.
    let code = native_exit_code(42, false);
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
    set_context(&mut context, 0x400000, 0x501000);
    #[cfg(target_arch = "x86_64")]
    {
        context.registers[18] = 8;
        context.registers[19] = u64::MAX;
        context.registers[21] = 16;
        context.tls = u64::MAX;
        assert_eq!(
            sys::process_start_context(process, &context, u64::MAX),
            Err(Error::InvalidArgs)
        );
        context.tls = 0;
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        context.registers[33] = u64::MAX;
        context.tls = u64::MAX;
        context.registers[32] = dross_rt::abi::USER_TOP;
        assert_eq!(
            sys::process_start_context(process, &context, u64::MAX),
            Err(Error::InvalidArgs)
        );
        context.registers[32] = 0x400000;
    }
    assert_eq!(sys::process_barrier(inspect), Err(Error::AccessDenied));
    sys::process_barrier(process).unwrap();
    assert_eq!(sys::process_icache(inspect, 0, 0), Err(Error::AccessDenied));
    assert_eq!(
        sys::process_icache(process, 0x500000, 0x501000),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        sys::process_icache(process, 0x900000, 0x901000),
        Err(Error::AccessDenied)
    );
    assert_eq!(
        sys::process_icache(process, 0x401000, 0x400000),
        Err(Error::OutOfRange)
    );
    sys::process_icache(process, 0x400000, 0x401000).unwrap();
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
        let mut context_bytes = [0; 8 + task::CONTEXT_BYTES];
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
            .zip(context_bytes[8..8 + task::REGISTER_WORDS * 8].chunks_exact(8))
        {
            *word = u64::from_le_bytes(raw.try_into().unwrap());
        }
        context.tls = u64::from_le_bytes(
            context_bytes[8 + task::REGISTER_WORDS * 8..]
                .try_into()
                .unwrap(),
        );
        let stack = context_stack(&context).saturating_sub(128) & !15;
        #[cfg(target_arch = "x86_64")]
        let stack = stack - 8;
        set_context(&mut context, destination, stack);
        snapshot_read_checks(snapshot.handle());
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
        let mut message = wire::header(wire::RESUME, 0, 0, task::CONTEXT_BYTES as u64).to_vec();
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
            let code = native_exit_code(43, true);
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
            set_context(&mut context, 0x400000, 0x501000);
            let mut message =
                wire::header(wire::REPLACE, 0, 0, task::CONTEXT_BYTES as u64).to_vec();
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

fn snapshot_read_checks(snapshot: Handle) {
    let mut bytes = [0; 528];
    let denied = sys::dup(snapshot, rights::EXECUTE).unwrap();
    assert_eq!(
        sys::execution_read(denied, 0, &mut bytes),
        Err(Error::AccessDenied)
    );
    sys::close(denied).unwrap();
    assert_eq!(
        sys::execution_read(snapshot, 4096, &mut bytes[..1]),
        Err(Error::OutOfRange)
    );
    assert_eq!(
        sys::execution_read(snapshot, 4095, &mut bytes[..2]),
        Err(Error::OutOfRange)
    );
    assert_eq!(
        sys::execution_read(snapshot, u64::MAX, &mut bytes[..1]),
        Err(Error::OutOfRange)
    );
    sys::execution_read(snapshot, 4096, &mut []).unwrap();
    #[cfg(target_arch = "x86_64")]
    {
        sys::execution_read(snapshot, 400, &mut bytes[..8]).unwrap();
        assert_eq!(
            u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            0x123456789abcdef0
        );
    }
    #[cfg(target_arch = "riscv64")]
    {
        sys::execution_read(snapshot, 0, &mut bytes[..264]).unwrap();
        assert_eq!(
            u64::from_le_bytes(bytes[248..256].try_into().unwrap()),
            0x123456789abcdef0
        );
        assert_eq!(
            u64::from_le_bytes(bytes[256..264].try_into().unwrap()),
            0x60
        );
    }
    // The vector registers, then FPCR.
    #[cfg(target_arch = "aarch64")]
    {
        sys::execution_read(snapshot, 0, &mut bytes).unwrap();
        assert_eq!(
            u64::from_le_bytes(bytes[496..504].try_into().unwrap()),
            0x123456789abcdef0
        );
        assert_eq!(
            u64::from_le_bytes(bytes[512..520].try_into().unwrap()),
            0x400000
        );
    }
    println!(
        "personality: sealed execution reads enforce rights and bounds, and preserve live FP state"
    );
}

#[cfg(target_arch = "riscv64")]
core::arch::global_asm!(
    r#"
.pushsection .rodata
.option push
.option norvc
.balign 4
.global personality_icache_monitor
personality_icache_monitor:
    mv s0, a0
1:  lw t0, 0(s0)
    bnez t0, 2f
    ld a0, 24(s0)
    beqz a0, 1b
    li a1, -1
    li a7, {WAIT_NR}
    ecall
    j 1b
2:
    li t1, 0x400000
    jalr ra, t1, 0
    sd a0, 8(s0)
    sd tp, 16(s0)
    fence rw, rw
    sw zero, 0(s0)
    j 1b
.global personality_icache_monitor_end
personality_icache_monitor_end:
.option pop
.popsection
"#,
    WAIT_NR = const dross_rt::abi::NATIVE | dross_rt::abi::sys::NOTIFY_WAIT,
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    r#"
.pushsection .rodata
.balign 4
.global personality_icache_monitor
personality_icache_monitor:
    mov x19, x0
1:  ldr w9, [x19]
    cbnz w9, 2f
    ldr x0, [x19, #24]
    cbz x0, 1b
    mov x1, #-1
    movz x8, #{WAIT_LOW}
    movk x8, #{WAIT_HIGH}, lsl #16
    svc #0
    b 1b
2:
    movz x9, #0x40, lsl #16
    blr x9
    str x0, [x19, #8]
    mrs x9, tpidr_el0
    str x9, [x19, #16]
    dmb ish
    str wzr, [x19]
    b 1b
.global personality_icache_monitor_end
personality_icache_monitor_end:
.popsection
"#,
    WAIT_LOW = const (dross_rt::abi::NATIVE | dross_rt::abi::sys::NOTIFY_WAIT) & 0xffff,
    WAIT_HIGH = const (dross_rt::abi::NATIVE | dross_rt::abi::sys::NOTIFY_WAIT) >> 16,
);
/// A function's instructions returning 7, then the one that returns 42 instead; and which register starts a thread's argument.
#[cfg(target_arch = "riscv64")]
const MONITOR_CODE: ([u32; 2], u32, usize) = ([0x00700513, 0x00008067], 0x02a00513, 10);
#[cfg(target_arch = "aarch64")]
const MONITOR_CODE: ([u32; 2], u32, usize) = ([0x528000e0, 0xd65f03c0], 0x52800540, 0);

#[cfg(not(target_arch = "x86_64"))]
fn icache_multihart(system: Handle) {
    use dross_rt::abi::{task, vm};
    use dross_unixd::loader::Owned;
    unsafe extern "C" {
        static personality_icache_monitor: u8;
        static personality_icache_monitor_end: u8;
    }
    let process = Owned::new(sys::process_create(None, None, "icache-harts", None).unwrap());
    let code = Owned::new(sys::mem_create(4096, 0).unwrap());
    let monitor = Owned::new(sys::mem_create(4096, 0).unwrap());
    let state = Owned::new(sys::mem_create(4096, 0).unwrap());
    let stack = Owned::new(sys::mem_create(8192, 0).unwrap());
    let code_at = sys::vm_map(code.handle(), 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    let monitor_at = sys::vm_map(monitor.handle(), 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    let state_at = sys::vm_map(state.handle(), 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
    unsafe {
        (code_at as *mut u32).write_volatile(MONITOR_CODE.0[0]);
        ((code_at + 4) as *mut u32).write_volatile(MONITOR_CODE.0[1]);
        let start = &raw const personality_icache_monitor as *const u8;
        let end = &raw const personality_icache_monitor_end as *const u8;
        let length = (end as usize).checked_sub(start as usize).unwrap();
        assert!(length < 4096);
        core::ptr::copy_nonoverlapping(start, monitor_at as *mut u8, length);
    }
    for (memory, address, length, flags) in [
        (code.handle(), 0x400000, 4096, vm::READ | vm::EXECUTE),
        (monitor.handle(), 0x500000, 4096, vm::READ | vm::EXECUTE),
        (state.handle(), 0x600000, 4096, vm::READ | vm::WRITE),
        (stack.handle(), 0x700000, 8192, vm::READ | vm::WRITE),
    ] {
        sys::process_map(
            process.handle(),
            memory,
            task::Map {
                offset: 0,
                length,
                address,
                flags,
            },
        )
        .unwrap();
    }
    let count = sys::cpu_count().min(2);
    let mut threads = alloc::vec::Vec::new();
    for cpu in 0..count {
        let mut context = task::Context::default();
        set_context(&mut context, 0x500000, 0x701000 + u64::from(cpu) * 4096);
        context.registers[MONITOR_CODE.2] = 0x600000 + u64::from(cpu) * 32;
        threads.push(Owned::new(
            sys::process_start_context(process.handle(), &context, u64::from(cpu)).unwrap(),
        ));
    }
    // Both harts first execute the original code with their initial TP.
    for cpu in 0..count {
        let base = state_at + u64::from(cpu) * 32;
        monitor_sample(base, None);
        assert_eq!(unsafe { ((base + 8) as *const u64).read_volatile() }, 7);
        assert_eq!(unsafe { ((base + 16) as *const u64).read_volatile() }, 0);
    }
    unsafe {
        (code_at as *mut u32).write_volatile(MONITOR_CODE.1);
    }
    sys::process_icache(process.handle(), 0, 0).unwrap();
    for (cpu, thread) in threads.iter().enumerate() {
        let value = 0xfedcba9876543210u64 + cpu as u64;
        sys::raw(
            dross_rt::abi::sys::THREAD_SETTINGS,
            [thread.handle().0 as u64, 0, value, 0, 0, 0],
        )
        .unwrap();
        let base = state_at + cpu as u64 * 32;
        let deadline = sys::after_ms(5000);
        loop {
            monitor_sample(base, None);
            assert_eq!(unsafe { ((base + 8) as *const u64).read_volatile() }, 42);
            if unsafe { ((base + 16) as *const u64).read_volatile() } == value {
                break;
            }
            assert!(
                sys::clock() < deadline,
                "busy user TP update was not applied"
            );
        }
    }
    println!(
        "personality: executable updates visible on {count} harts after native cache synchronization"
    );
    // Switch the same user loops into native notification waits and verify that
    // an update made while they are blocked reaches the actual user TP register.
    let mut notifications = alloc::vec::Vec::new();
    for cpu in 0..count {
        let notify = Owned::new(sys::notify_create().unwrap());
        let waiter = sys::dup(notify.handle(), rights::WAIT | rights::TRANSFER).unwrap();
        let slot = sys::raw(
            dross_rt::abi::sys::PROCESS_HANDLE_INSERT,
            [process.handle().0 as u64, waiter.0 as u64, 0, 0, 0, 0],
        )
        .unwrap();
        unsafe {
            ((state_at + u64::from(cpu) * 32 + 24) as *mut u64).write_volatile(slot);
        }
        notifications.push(notify);
    }
    let pid = sys::process_info(process.handle()).unwrap().pid;
    let deadline = sys::after_ms(5000);
    while !native_process_blocked(system, pid) {
        assert!(
            sys::clock() < deadline,
            "native monitor threads never blocked"
        );
        sys::yield_now();
    }
    for (cpu, thread) in threads.iter().enumerate() {
        let value = 0xabcdef9876543210u64 + cpu as u64;
        sys::raw(
            dross_rt::abi::sys::THREAD_SETTINGS,
            [thread.handle().0 as u64, 0, value, 0, 0, 0],
        )
        .unwrap();
        let base = state_at + cpu as u64 * 32;
        monitor_sample(base, Some(notifications[cpu].handle()));
        assert_eq!(
            unsafe { ((base + 16) as *const u64).read_volatile() },
            value
        );
        assert_eq!(unsafe { ((base + 8) as *const u64).read_volatile() }, 42);
    }
    println!("personality: remote busy and blocked threads apply untrusted TP updates");
    sys::process_terminate(process.handle(), 9).unwrap();
    assert_eq!(
        sys::process_wait(process.handle(), sys::after_ms(5000)).unwrap(),
        9
    );
    for thread in threads {
        sys::thread_wait(thread.handle(), sys::after_ms(5000)).unwrap();
    }
    for (address, length) in [(code_at, 4096), (monitor_at, 4096), (state_at, 4096)] {
        sys::vm_unmap(address, length).unwrap();
    }
}

fn barrier_message_passing() {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicU64, Ordering};
    use dross_unixd::loader::Owned;
    if sys::cpu_count() < 2 {
        return;
    }
    struct Trial {
        epoch: AtomicU64,
        done: [AtomicU64; 2],
        words: [AtomicU64; 2],
        reads: [AtomicU64; 2],
    }
    let trial = Arc::new(Trial {
        epoch: AtomicU64::new(0),
        done: core::array::from_fn(|_| AtomicU64::new(0)),
        words: core::array::from_fn(|_| AtomicU64::new(0)),
        reads: core::array::from_fn(|_| AtomicU64::new(0)),
    });
    let process = Owned::new(sys::process_create(None, None, "barrier-authority", None).unwrap());
    let mut workers = alloc::vec::Vec::new();
    for cpu in 0..2 {
        let state = trial.clone();
        let process = process.handle();
        workers.push(Owned::new(
            dross_rt::thread::spawn(cpu as u64, move || {
                for epoch in 1..=128 {
                    while state.epoch.load(Ordering::Acquire) != epoch {
                        sys::yield_now();
                    }
                    state.words[cpu].store(1, Ordering::Relaxed);
                    sys::process_barrier(process).unwrap();
                    state.reads[cpu].store(
                        state.words[1 - cpu].load(Ordering::Relaxed),
                        Ordering::Relaxed,
                    );
                    state.done[cpu].store(epoch, Ordering::Release);
                }
            })
            .unwrap(),
        ));
    }
    let deadline = sys::after_ms(20_000);
    for epoch in 1..=128 {
        trial.words[0].store(0, Ordering::Relaxed);
        trial.words[1].store(0, Ordering::Relaxed);
        trial.epoch.store(epoch, Ordering::Release);
        while trial
            .done
            .iter()
            .any(|done| done.load(Ordering::Acquire) != epoch)
        {
            assert!(
                sys::clock() < deadline,
                "concurrent remote barriers stalled"
            );
            sys::yield_now();
        }
        assert!(
            trial.reads[0].load(Ordering::Relaxed) != 0
                || trial.reads[1].load(Ordering::Relaxed) != 0,
            "remote barriers permitted store-buffering on both harts"
        );
    }
    for worker in workers {
        sys::thread_wait(worker.handle(), sys::after_ms(5000)).unwrap();
    }
    println!(
        "personality: concurrent remote barriers preserve two-hart message passing across128 rounds"
    );
}

#[cfg(not(target_arch = "x86_64"))]
fn monitor_sample(base: u64, wake: Option<Handle>) {
    unsafe {
        ((base + 8) as *mut u64).write_volatile(0);
        (base as *mut u64).write_volatile(1);
    }
    if let Some(wake) = wake {
        sys::notify_signal(wake, 1).unwrap();
    }
    let deadline = sys::after_ms(5000);
    while unsafe { (base as *const u64).read_volatile() } != 0 {
        assert!(sys::clock() < deadline, "native executable monitor stalled");
        sys::yield_now();
    }
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}
#[cfg(not(target_arch = "x86_64"))]
fn native_process_blocked(system: Handle, pid: u64) -> bool {
    let mut after = 0;
    let mut task = dross_rt::abi::task::Snapshot::default();
    loop {
        let next = sys::raw(
            dross_rt::abi::sys::TASK_NEXT,
            [system.0 as u64, after, &mut task as *mut _ as u64, 0, 0, 0],
        )
        .unwrap();
        if next == 0 {
            return false;
        }
        if next == pid {
            return task.runnable == 0;
        }
        after = next;
    }
}
