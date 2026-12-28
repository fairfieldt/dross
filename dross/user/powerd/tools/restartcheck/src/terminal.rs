// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed private terminal-retained client: no System, device or reset authority.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, sys};
use powerd::retained::{self, Request, Route};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("retained client bootstrap");
    assert_eq!(b.handles.len(), 1, "sole private terminal control");
    let channel = b.handle("control").expect("private terminal control");
    powerd::restart::check_channel(channel).expect("terminal channel rights/type");
    let qualification = match b.value("qualification-profile") {
        None => false,
        Some("agx-five-elf-v1" | "agx-observed-held-v1" | "agx-observed-reset-after-seal-v1") => true,
        _ => panic!("fixed qualification profile"),
    };
    let no_request = match b.value("qualification-mode") {
        None => false,
        Some("no-request-control") if qualification => true,
        _ => panic!("fixed qualification mode"),
    };
    // Fixed startup allowance is outside the request. Never renewed on missing
    // readiness/owner; the one request still has only its original two seconds.
    dross_rt::thread::sleep(Duration::from_millis(if qualification {
        5000
    } else {
        100
    }));
    if no_request {
        powerd::restart::receipt(format_args!(
            "terminal client: no-request control; sole channel retained; zero terminal IPC"
        ));
        loop {
            dross_rt::thread::sleep(Duration::from_secs(1));
        }
    }
    let result = retained::call(
        channel,
        Route::Control,
        Request {
            epoch: 1,
            deadline: sys::after_ms(2000),
            drained: false,
        },
    );
    powerd::restart::receipt(format_args!(
        "terminal client: {result:?}; all custody retained"
    ));
    loop {
        dross_rt::thread::sleep(Duration::from_secs(1));
    }
}
