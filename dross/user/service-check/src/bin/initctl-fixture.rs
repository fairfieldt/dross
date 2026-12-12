//! Stand-ins for user/init/tools/test-initctl-vm.py. `%role=smc`: the SMC owner's restart route to powerd; it
//! acknowledges a restart or power-off and does nothing, so init's kernel fallback must follow. `%role=park`: a
//! program that runs until it is ended and never answers a stop (as `oscar-session`, the graphics owner whose drain
//! never comes, it wedges init's session end). `%role=restart %target=NAME`: asks init to restart service NAME and
//! waits for it to be done; `%op=stop` stops it instead, and `%op=kill` ends its run as a crash would.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use powerd::restart::{Reply, Request, Route, Status, REPLY_BYTES, REQUEST_BYTES};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("initctl-fixture bootstrap");
    let program = b.value("program").unwrap_or("?");
    match b.value("role") {
        Some("smc") => smc(&b),
        Some("controller") => {
            let service = dross_rt::service::Service::from(&b);
            sys::channel_write(b.handle("ready").unwrap(), b"ready", &[]).unwrap();
            while !service.stop_requested() {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(20));
            }
            let status = b.value_u64("exit").unwrap_or(0) as i32;
            println!("shutdown fixture: controller received stop, exiting {status}");
            status
        }
        Some("arm-flush-failure") => {
            sys::channel_write(b.handle("arm").unwrap(), b"fail", &[]).unwrap();
            0
        }
        Some("bound-prepare") => {
            use dross_abi::{Error, personality::UnmountError};
            let system = b.handle("system").unwrap();
            let result = sys::system_prepare_exit_until(system, true, sys::after_ms(1500));
            println!("shutdown fixture: bound kernel prepare returned {result:?}");
            i32::from(result != Err(UnmountError::Transport(Error::NotSupported)))
        }
        Some("legacy-prepare") => legacy_prepare(&b),
        Some("restart") => restart(&b),
        Some("attachment") => attachment(&b),
        _ => {
            println!("initctl-fixture: {program} running; it never answers a stop");
            let wait = sys::notify_create().expect("park");
            loop {
                let _ = sys::notify_wait(wait, dross_rt::FOREVER);
            }
        }
    }
}

fn legacy_prepare(b: &Bootstrap) -> i32 {
    use dross_abi::{Error, personality::UnmountError, rights, sys::PERSONALITY_REGISTER};
    use dross_rt::bootstrap::{self, Builder};

    let system = b.handle("system").unwrap();
    let (launch, service) = sys::channel_create().unwrap();
    let grant = sys::dup(system, rights::ALL).unwrap();
    let seed = Builder::default().handle("service", service).handle("resource/system", grant);
    let child = bootstrap::spawn(b.handle("unixd").unwrap(), "legacy-unixd", seed, u64::MAX).unwrap();
    sys::raw(PERSONALITY_REGISTER, [system.0 as u64, launch.0 as u64, 0, 0, 0, 0]).unwrap();
    sys::unix_mount(system, b.handle("fast").unwrap(), "/fast").unwrap();
    sys::unix_mount(system, b.handle("slow").unwrap(), "/slow").unwrap();
    let first = sys::system_prepare_exit_until(system, true, sys::after_ms(1500));
    println!("shutdown fixture: legacy prepare returned {first:?}");
    let second = sys::system_prepare_exit_until(system, true, sys::after_ms(5000));
    println!("shutdown fixture: legacy retry returned {second:?}");
    sys::process_terminate(child, 0).unwrap();
    i32::from(first != Err(UnmountError::Transport(Error::TimedOut)) || second != Ok(()))
}

fn restart(b: &Bootstrap) -> i32 {
    use dross_rt::initctl::{CONNECT, NAME_BYTES, Op, REPLY_BYTES, REQUEST, REQUEST_BYTES, Record};

    if let Some(path) = b.value("replace") {
        use dross_rt::{deadline::Deadline, protocol::filesystem::Directory};
        let mut files = Directory::from_bootstrap(b, "files").expect("staging directory");
        let deadline = Deadline::at_monotonic_ns(sys::after_ms(5_000));
        if let Some(source) = b.value("source") {
            files.rename(source, "bin/live.source", deadline).expect("install build record");
        }
        files.rename(path, "bin/live", deadline).expect("install service image");
    }
    let target = b.value("target").expect("restart target").as_bytes();
    assert!(!target.is_empty() && target.len() <= NAME_BYTES && target.iter().all(u8::is_ascii_graphic));
    let initctl = b.handle("initctl").expect("initctl route");
    let (client, server) = sys::channel_create().expect("initctl connection");
    let mut connect = [0; 8];
    connect[..4].copy_from_slice(CONNECT);
    connect[4..].copy_from_slice(&sys::process_self_id().to_le_bytes());
    sys::channel_write(initctl, &connect, &[server]).expect("connect to initctl");
    let mut request = [0; REQUEST_BYTES];
    request[..4].copy_from_slice(REQUEST);
    let op = match b.value("op") {
        Some("stop") => Op::Stop,
        Some("kill") => Op::Kill,
        _ => Op::Restart,
    };
    request[4..8].copy_from_slice(&(op as u32).to_le_bytes());
    request[16..16 + target.len()].copy_from_slice(target);
    sys::channel_write(client, &request, &[]).expect("send restart request");
    let mut reply = [0; REPLY_BYTES];
    let (size, _) = sys::channel_read(client, &mut reply, &mut [], sys::after_ms(90_000)).expect("initctl reply");
    assert_eq!(&reply[..size], Record::done(0).encode(), "initctl restart reply");
    0
}

fn attachment(b: &Bootstrap) -> i32 {
    let input = b.handle("input").expect("disk file attachment");
    let size = sys::mem_size(input).expect("disk file memory");
    assert_eq!(sys::vm_map(input, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE),
        Err(dross_rt::Error::AccessDenied), "disk file attachment is read-only");
    let at = sys::vm_map(input, 0, size, 0, dross_abi::vm::READ).expect("disk file mapping");
    let marker = b"native file attachment\n\0";
    assert!(size >= marker.len() as u64);
    // SAFETY: this range is within the read-only mapping, which is live until process exit.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, marker.len()) };
    assert_eq!(bytes, marker);
    sys::channel_write(b.handle("ready").expect("attachment ready"), b"file", &[]).expect("report disk attachment");
    0
}

fn smc(b: &Bootstrap) -> ! {
    let restart = b.handle("restart").expect("restart route");
    if let Some(ready) = b.handle("ready") {
        let _ = sys::channel_write(ready, b"ready", &[]);
    }
    loop {
        let mut bytes = [0u8; REQUEST_BYTES + 1];
        let Ok((n, h)) = sys::channel_read(restart, &mut bytes, &mut [], dross_rt::FOREVER) else { continue };
        let now = sys::clock();
        let Some((route, request)) = [Route::Smc, Route::SmcOff].into_iter()
            .find_map(|route| Request::decode(&bytes[..n], h, route, now).map(|r| (route, r))) else {
            println!("initctl-fixture: model SMC: invalid request");
            continue;
        };
        println!("initctl-fixture: model SMC acknowledged {}; it does not reset", if route == Route::Smc { "a restart" } else { "a power-off" });
        let reply: [u8; REPLY_BYTES] = Reply { status: Status::CommandAcknowledged, epoch: request.epoch }.encode(route);
        let _ = sys::channel_write(restart, &reply, &[]);
    }
}
