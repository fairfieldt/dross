// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed one-use private restart client. It has no System, hardware or files.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, sys};
use powerd::restart::{self, Reply, Request, Route};
dross_rt::main!(main);
fn park() -> ! {
    loop { dross_rt::thread::sleep(Duration::from_secs(1)); }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("restart client bootstrap");
    assert_eq!(b.handles.len(), 1, "only private transition channel");
    let channel = b.handle("control").expect("private transition channel");
    restart::check_channel(channel).expect("restart channel type/rights");
    // Only the trusted static qualification config supplies this test mode.
    // Keep the sole channel slot open; no restart IPC or deadline is created.
    match b.value("qualification-mode") {
        None => {},
        Some("no-request-control") => {
            sys::log("restart client: no-request control; channel retained");
            park();
        },
        Some(_) => {
            sys::log("restart client: invalid qualification mode; retained");
            park();
        },
    }
    // Allow init to finish the fixed static launch graph; this is not an owner
    // readiness or quiescence proof. Init will check the complete live graph.
    dross_rt::thread::sleep(Duration::from_millis(100));
    let request = Request {
        epoch: 1,
        deadline: sys::after_ms(2000),
        drained: false,
    };
    let result = (|| {
        sys::channel_write(channel, &request.encode(Route::Control), &[])?;
        let mut bytes = [0; restart::REPLY_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, h) = sys::channel_read(channel, &mut bytes, &mut handles, request.deadline)?;
        for handle in &handles[..h] {
            let _ = sys::close(*handle);
        }
        Reply::decode(&bytes[..n], h, Route::Control, request, sys::clock())
            .ok_or(dross_rt::Error::InvalidArgs)
    })();
    dross_rt::println!("restart client: {result:?}; no reset completion proof, retained");
    park()
}
