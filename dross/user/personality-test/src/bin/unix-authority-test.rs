//! Native driver for the Unix authority VM fixture.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Error, Handle,
    abi::{MSG_HANDLES, personality as wire, rights},
    bootstrap::{self, Bootstrap, Builder},
    println, sys, unix_admin,
};

dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    match b.value("mode") {
        Some("providers") => {
            if let Some(probe) = b.handle("probe") {
                assert_eq!(
                    sys::spawn_linux(probe, &["authority-probe"], &[], None),
                    Err(Error::NotFound)
                );
                println!("unix authority: mixed graph without a default instance");
            }
            mount_service(b.handle("files").unwrap());
            network_service(b.handle("net").unwrap(), 1);
            if let Some(ready) = b.handle("ready") {
                sys::channel_write(ready, b"ready", &[]).unwrap();
            }
            // Init's check and shutdown use these providers after this thread parks.
            let wait = sys::notify_create().unwrap();
            let _ = sys::notify_wait(wait, dross_rt::FOREVER);
        }
        Some("instances") => instances(&b),
        Some("borrow-client") => borrow_client(&b),
        Some("rv-launcher-check") => rv_launcher_check(&b),
        Some("launcher-check") => {
            let endpoint = b.handle("unix-launch").unwrap();
            let image = b.handle("probe").unwrap();
            let process = sys::spawn_linux_on(
                Some(endpoint),
                image,
                &["authority-probe", "import"],
                &[],
                None,
            )
            .unwrap();
            assert_eq!(sys::process_wait(process, sys::after_ms(10_000)), Ok(0));
            sys::close(process).unwrap();
            first_import_probes(endpoint, image);
            println!("unix authority: native client launched through delegated endpoint");
        }
        Some("native-only") => {
            assert!(b.handle("server").is_none() && b.handle("system").is_none());
            let (a, b) = sys::channel_create().unwrap();
            sys::channel_write(a, b"native", &[]).unwrap();
            let mut data = [0; 6];
            assert_eq!(
                sys::channel_read(b, &mut data, &mut [], sys::after_ms(1_000)),
                Ok((6, 0))
            );
            assert_eq!(&data, b"native");
            println!("unix authority: native boot without Unix instance");
        }
        _ => panic!("fixture mode"),
    }
    0
}

fn rv_launcher_check(boot: &Bootstrap) {
    let probe = boot.handle("module/oscar-authority-probe").unwrap();
    let args = ["authority-probe", "import"];
    let default = sys::spawn_linux(probe, &args, &[], None);
    if boot.value("expect-default") == Some("yes") {
        let process = default.unwrap();
        assert_eq!(sys::process_wait(process, sys::after_ms(10_000)), Ok(0));
        sys::close(process).unwrap();
        println!("unix authority: RV legacy bundle retained its default");
    } else {
        assert_eq!(default, Err(Error::NotFound));
        println!("unix authority: RV declared instance-only bundle omitted its default");
    }
    let endpoint = boot.handle("unix-launch").unwrap();
    let process = sys::spawn_linux_on(Some(endpoint), probe, &args, &[], None).unwrap();
    assert_eq!(sys::process_wait(process, sys::after_ms(10_000)), Ok(0));
    sys::close(process).unwrap();
    let control = boot.handle("control").unwrap();
    let mut stop = [0; 4];
    assert_eq!(
        sys::channel_read(control, &mut stop, &mut [], sys::after_ms(15_000)),
        Ok((4, 0))
    );
    assert_eq!(&stop, b"stop");
    sys::channel_write(control, &0i64.to_le_bytes(), &[]).unwrap();
}

struct Instance {
    process: Handle,
    launch: Handle,
    admin: Handle,
}

impl Instance {
    fn start(server: Handle, diagnostics: Handle) -> Self {
        let (launch, service) = sys::channel_create().unwrap();
        let (admin, control) = sys::channel_create().unwrap();
        let diagnostic_grant = sys::dup(diagnostics, rights::READ | rights::TRANSFER).unwrap();
        let process = bootstrap::spawn(
            server,
            "unixd",
            Builder::default()
                .handle("service", service)
                .handle("admin", control)
                .handle("diagnostics", diagnostic_grant),
            u64::MAX,
        )
        .unwrap();
        Self {
            process,
            launch,
            admin,
        }
    }

    fn provide(&self, mount: &str, address: u8) {
        let (client, provider) = sys::channel_create().unwrap();
        mount_service(provider);
        assert_eq!(
            unix_admin::mount(self.launch, client, "/denied"),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            unix_admin::mount(self.admin, client, ""),
            Err(Error::InvalidArgs)
        );
        unix_admin::mount(self.admin, client, mount).unwrap();
        sys::close(client).unwrap();

        let (client, provider) = sys::channel_create().unwrap();
        network_service(provider, address);
        unix_admin::register_net(self.admin, client).unwrap();
        assert_eq!(
            unix_admin::register_net(self.admin, client),
            Err(Error::Busy)
        );
        sys::close(client).unwrap();
    }

    fn check(&self, probe: Handle, mode: &str) {
        let process = sys::spawn_linux_served(
            self.launch,
            probe,
            &["authority-probe", mode],
            &[],
            None,
            None,
        )
        .unwrap();
        assert_eq!(sys::process_wait(process, sys::after_ms(15_000)), Ok(0));
        sys::close(process).unwrap();
    }
}

fn instances(b: &Bootstrap) {
    let probe = b.handle("probe").unwrap();
    let server = b.handle("server").unwrap();
    let actor = b.handle("actor").unwrap();
    let system = b.handle("system").unwrap();
    assert_eq!(
        sys::spawn_linux(probe, &["authority-probe"], &[], None),
        Err(Error::NotFound)
    );
    let diagnostics =
        sys::dup(system, rights::READ | rights::TRANSFER | rights::DUPLICATE).unwrap();
    sys::system_memory_info(diagnostics).unwrap();
    assert_eq!(sys::system_reset(diagnostics, 0), Err(Error::AccessDenied));
    assert_eq!(
        sys::system_prepare_exit(diagnostics),
        Err(Error::AccessDenied)
    );

    let a = Instance::start(server, diagnostics);
    let b = Instance::start(server, diagnostics);
    a.provide("/authority-a", 1);
    b.provide("/authority-b", 2);
    assert_eq!(
        sys::spawn_linux_served(a.admin, probe, &["authority-probe", "a"], &[], None, None),
        Err(Error::InvalidArgs)
    );
    launch_ownership_and_account(a.launch, probe, system);
    a.check(probe, "a");
    b.check(probe, "b");
    a.check(probe, "denied");
    a.check(probe, "import");
    b.check(probe, "import");
    reject_ordinary_borrow(a.launch);
    borrow_peer_lifetime(actor);
    println!("unix authority: independent mounts, networks and denied reset");

    // Keep a root registration unanswered while its Unix server dies. The
    // private reply must close instead of waiting on the other instance.
    let (client, fs) = sys::channel_create().unwrap();
    let admin = a.admin;
    let pending = dross_rt::thread::spawn(u64::MAX, move || {
        assert_eq!(
            unix_admin::mount(admin, client, "/"),
            Err(Error::PeerClosed)
        );
        sys::close(client).unwrap();
    })
    .unwrap();
    let mut opcode = [0; 4];
    assert_eq!(
        sys::channel_read(fs, &mut opcode, &mut [], sys::after_ms(5_000)),
        Ok((4, 0))
    );
    assert_eq!(u32::from_le_bytes(opcode), 11);
    sys::process_terminate(a.process, 19).unwrap();
    assert_eq!(sys::process_wait(a.process, sys::after_ms(5_000)), Ok(19));
    assert_eq!(sys::thread_wait(pending, sys::after_ms(5_000)), Ok(()));
    sys::close(pending).unwrap();
    sys::close(fs).unwrap();
    let (client, provider) = sys::channel_create().unwrap();
    assert_eq!(
        unix_admin::register_net(a.admin, client),
        Err(Error::PeerClosed)
    );
    assert_eq!(
        sys::spawn_linux_served(a.launch, probe, &["authority-probe", "a"], &[], None, None),
        Err(Error::PeerClosed)
    );
    for handle in [client, provider, a.admin, a.launch, a.process] {
        sys::close(handle).unwrap();
    }
    sys::close(b.admin).unwrap();
    b.check(probe, "b");
    sys::close(b.launch).unwrap();
    assert_eq!(sys::process_wait(b.process, sys::after_ms(5_000)), Ok(0));
    sys::close(b.process).unwrap();
    println!("unix authority: peer death contained and launch survives admin close");
}

fn first_import_probes(endpoint: Handle, image: Handle) {
    let memory = sys::mem_create(4096, 0).unwrap();
    let mut children = alloc::vec::Vec::new();
    for _ in 0..12 {
        let grant = sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER).unwrap();
        let process = sys::spawn_linux_on(
            Some(endpoint),
            image,
            &["authority-probe", "first-import"],
            &[],
            Some(grant),
        )
        .unwrap();
        children.push(process);
    }
    for process in children {
        assert_eq!(sys::process_wait(process, sys::after_ms(5_000)), Ok(0));
        sys::close(process).unwrap();
    }
    sys::close(memory).unwrap();
}

fn launch_ownership_and_account(endpoint: Handle, image: Handle, system: Handle) {
    let limited_image = sys::dup(image, rights::READ).unwrap();
    let (peer, boot) = sys::channel_create().unwrap();
    assert_eq!(
        sys::spawn_linux_on(
            Some(endpoint),
            limited_image,
            &["authority-probe", "hold"],
            &[],
            Some(boot)
        ),
        Err(Error::AccessDenied)
    );
    assert!(sys::mem_size(limited_image).is_ok());
    sys::close(limited_image).unwrap();
    sys::channel_write(boot, b"preserved", &[]).unwrap();
    let mut bytes = [0; 9];
    assert_eq!(
        sys::channel_read(peer, &mut bytes, &mut [], sys::after_ms(5_000)),
        Ok((9, 0))
    );
    assert_eq!(&bytes, b"preserved");

    const LIMIT: u64 = 16 << 20;
    let account = sys::account_create(system, LIMIT).unwrap();
    let process = sys::spawn_linux_served(
        endpoint,
        image,
        &["authority-probe", "hold"],
        &[],
        Some(boot),
        Some(account),
    )
    .unwrap();
    let mut ready = [0];
    assert_eq!(
        sys::channel_read(peer, &mut ready, &mut [], sys::after_ms(5_000)),
        Ok((1, 0))
    );
    assert_eq!(&ready, b"r");
    assert_eq!(sys::account_processes(account), Ok(1));
    let [used, _, limit] = sys::account_info(account).unwrap();
    assert!(used != 0 && used <= LIMIT && limit == LIMIT);
    sys::channel_write(peer, b"q", &[]).unwrap();
    assert_eq!(sys::process_wait(process, sys::after_ms(5_000)), Ok(0));
    for handle in [process, account, peer] {
        sys::close(handle).unwrap();
    }
    println!("unix authority: explicit launch image rights, bootstrap and account checked");
}

fn reject_ordinary_borrow(endpoint: Handle) {
    let (reply, receiver) = sys::channel_create().unwrap();
    let request = wire::Request {
        number: wire::BORROW,
        pid: 0,
        tid: 0,
        args: [wire::IMPORT_FD, 0, 0, 0, 0, 0],
    };
    sys::channel_write(endpoint, &request.encode(), &[receiver]).unwrap();
    let mut status = [0; 8];
    assert_eq!(
        sys::channel_read(reply, &mut status, &mut [], sys::after_ms(5_000)),
        Ok((8, 0))
    );
    assert_eq!(i64::from_le_bytes(status), Error::AccessDenied as i64);
    sys::close(reply).unwrap();
}

fn borrow_client(boot: &Bootstrap) {
    let memory = sys::mem_create(4096, 0).unwrap();
    let read_only = sys::dup(memory, rights::READ | rights::MAP).unwrap();
    sys::close(memory).unwrap();
    if boot.value("expected") == Some("closed") {
        assert_eq!(
            sys::supervisor_borrow(99, read_only),
            Err(Error::PeerClosed)
        );
        assert_eq!(
            sys::supervisor_borrow(99, read_only),
            Err(Error::PeerClosed)
        );
    } else {
        assert_eq!(sys::import_unix_fd(read_only), Err(Error::NotSupported));
    }
    assert_eq!(sys::mem_size(read_only), Ok(4096));
    sys::close(read_only).unwrap();
}

fn borrow_client_start(image: Handle, expected: &str) -> (Handle, Handle) {
    let (launch, service) = sys::channel_create().unwrap();
    let boot = Builder::default()
        .value("mode", "borrow-client")
        .value("expected", expected)
        .send()
        .unwrap();
    let process =
        sys::spawn_native_supervised(image, "borrow-client", Some(boot), u64::MAX, None, launch)
            .unwrap();
    sys::close(launch).unwrap();
    (process, service)
}

fn read_borrow(service: Handle, operation: u64) -> Handle {
    let mut bytes = [0; wire::REQUEST_BYTES];
    let mut handles = [Handle(0); 5];
    assert_eq!(
        sys::personality_next_flags(service, None, &mut bytes, &mut handles),
        Ok((wire::REQUEST_BYTES, 2, wire::NEXT_BORROWED))
    );
    let request = wire::Request::decode(&bytes).unwrap();
    assert_eq!(request.number, wire::BORROW);
    assert_eq!(request.args, [operation, 0, 0, 0, 0, 0]);
    let mut info = [0u64; 6];
    sys::raw(
        dross_rt::abi::sys::OBJECT_INFO,
        [handles[1].0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(info[1], u64::from(rights::READ | rights::MAP));
    sys::close(handles[1]).unwrap();
    handles[0]
}

fn borrow_peer_lifetime(image: Handle) {
    let (old, old_service) = borrow_client_start(image, "closed");
    let waiting = read_borrow(old_service, 99);
    let (new, new_service) = borrow_client_start(image, "reply");
    let reply = read_borrow(new_service, wire::IMPORT_FD);
    sys::close(old_service).unwrap();
    sys::close(waiting).unwrap();
    sys::channel_write(reply, &(Error::BadSyscall as i64).to_le_bytes(), &[]).unwrap();
    for process in [old, new] {
        assert_eq!(sys::process_wait(process, sys::after_ms(5_000)), Ok(0));
        sys::close(process).unwrap();
    }
    sys::close(reply).unwrap();
    sys::close(new_service).unwrap();
    println!("unix authority: borrowed rights, provenance and stale peer checked");
}

fn spawn_provider(serve: impl FnOnce() + Send + 'static) {
    let thread = dross_rt::thread::spawn(u64::MAX, serve).unwrap();
    sys::close(thread).unwrap();
}

fn mount_service(endpoint: Handle) {
    spawn_provider(move || {
        let mut request = [0; 4];
        while let Ok((4, 0)) = sys::channel_read(endpoint, &mut request, &mut [], dross_rt::FOREVER)
        {
            match u32::from_le_bytes(request) {
                11 => sys::channel_write(endpoint, &[0; 9], &[]).unwrap(),
                19 => {
                    let _ = sys::channel_write(endpoint, &0i64.to_le_bytes(), &[]);
                    break;
                }
                _ => panic!("unexpected mount request"),
            }
        }
        sys::close(endpoint).unwrap();
    });
}

fn network_service(endpoint: Handle, host: u8) {
    spawn_provider(move || {
        let mut request = [0; 8];
        let mut handle = [Handle(0); MSG_HANDLES];
        while let Ok((8, 1)) =
            sys::channel_read(endpoint, &mut request, &mut handle, dross_rt::FOREVER)
        {
            assert_eq!(&request, b"ONET\x02\0\0\0");
            let socket = handle[0];
            let mut op = [0; 4];
            assert_eq!(
                sys::channel_read(socket, &mut op, &mut [], sys::after_ms(2_000)),
                Ok((4, 0))
            );
            assert_eq!(u32::from_le_bytes(op), 0);
            sys::channel_write(socket, &[0; 8], &[]).unwrap();
            assert_eq!(
                sys::channel_read(socket, &mut op, &mut [], sys::after_ms(2_000)),
                Ok((4, 0))
            );
            assert_eq!(u32::from_le_bytes(op), 9);
            let mut address = [0; 24];
            address[8] = 2; // AF_INET
            address[12..16].copy_from_slice(&[127, 0, 0, host]);
            sys::channel_write(socket, &address, &[]).unwrap();
            sys::close(socket).unwrap();
        }
        sys::close(endpoint).unwrap();
    });
}
