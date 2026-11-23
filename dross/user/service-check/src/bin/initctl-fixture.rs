//! Stand-ins for user/init/tools/test-initctl-vm.py. `%role=smc`: the SMC owner's restart route to powerd; it
//! acknowledges a restart or power-off and does nothing, so init's kernel fallback must follow. `%role=park`: a
//! program that runs until it is ended and never answers a stop (as `oscar-session`, the graphics owner whose drain
//! never comes, it wedges init's session end).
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
        Some("prepare") => {
            use dross_abi::{Error, personality::UnmountError};
            let system = b.handle("system").unwrap();
            let result = sys::system_prepare_exit_until(system, true, sys::after_ms(1500));
            println!("shutdown fixture: first prepare returned {result:?}");
            i32::from(result != Err(UnmountError::Transport(Error::TimedOut)))
        }
        _ => {
            println!("initctl-fixture: {program} running; it never answers a stop");
            let wait = sys::notify_create().expect("park");
            loop {
                let _ = sys::notify_wait(wait, dross_rt::FOREVER);
            }
        }
    }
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
