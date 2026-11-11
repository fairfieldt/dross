// SPDX-License-Identifier: GPL-2.0-or-later
//! Native service: explicit SMC state channel and two independently restricted
//! endpoints. No hardware address, allocation domain, reset or sleep capability.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use powerd::{apple::StateSource, battery::Snapshot, wire};
dross_rt::main!(main);

fn poll(channel: &mut Option<Handle>, control: bool, snapshot: Option<Snapshot>) {
    let Some(endpoint) = *channel else {
        return;
    };
    let mut bytes = [0; wire::MAX_REQUEST_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let received = sys::channel_read(endpoint, &mut bytes, &mut handles, 0);
    let reply = match received {
        Ok((length, count)) => {
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let now = sys::clock();
            match wire::decode(&bytes[..length], count, now) {
                Ok(request) => Some(wire::respond(request, snapshot, now, control)),
                Err(Some(rejection)) => Some(wire::Reply::status(
                    rejection.header.ordinal,
                    rejection.header.request_id,
                    rejection.status,
                )),
                Err(None) => None,
            }
        }
        Err(Error::TimedOut | Error::ShouldWait) => return,
        Err(_) => None,
    };
    if reply.is_none_or(|r| sys::channel_write(endpoint, r.bytes(), &[]).is_err()) {
        // A malformed/stalled peer loses only this read-only/control endpoint.
        // It cannot stop SMC, free driver custody or initiate a power transition.
        let _ = sys::close(endpoint);
        *channel = None;
    }
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("power bootstrap");
    let mut source = StateSource::new(b.handle("smc").expect("restricted SMC state channel"));
    let mut status = Some(b.handle("status").expect("read-only power endpoint"));
    let mut control = b.handle("control");
    let mut snapshot = None;
    let mut query_at = 0;
    println!("powerd: read-only Apple state; suspend unsupported");
    if let Some(ready) = b.handle("ready") {
        sys::channel_write(ready, b"ready", &[]).expect("power ready");
    }
    loop {
        let now = sys::clock();
        if !source.lost() && now >= query_at {
            snapshot = source.query(sys::after_ms(1000)).ok();
            query_at = sys::after_ms(1000);
        }
        poll(&mut status, false, snapshot);
        poll(&mut control, true, snapshot);
        // Raw owner transport stays held even after public/control disconnect.
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(20));
    }
}
