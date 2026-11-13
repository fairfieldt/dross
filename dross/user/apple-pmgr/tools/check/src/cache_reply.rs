// SPDX-License-Identifier: GPL-2.0-only
//! QEMU-only hypothetical cached reply. Only Channels; no hardware grants.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pmgr::{
    diagnostic::{Diagnostic, Site},
    muted::{Capture, Request},
};
use dross_abi::{Error, sio_admac_deny as abi};
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let server = b.handle("server").unwrap();
    let ready = b.handle("ready").unwrap();
    assert_eq!(b.handles.len(), 2, "Channel-only CPU fixture");
    for h in [server, ready] {
        apple_pmgr::client::check_channel(h).unwrap();
    }
    let epoch = b.value_u64("boot-epoch").unwrap();
    let deadline = sys::clock() + 2_000_000_000;
    let mut bytes = [0; 32];
    let mut handles = [Handle(0); 64];
    let (n, h) = sys::channel_read(server, &mut bytes, &mut handles, deadline).unwrap();
    let request = Request::decode(&bytes[..n], h, epoch, sys::clock()).unwrap();
    let words = apple_sio_admac_deny_probe::model::image();
    let mut observed = words;
    observed[16] = 0x80;
    let snapshot = abi::Snapshot {
        version: 1,
        scope: abi::SCOPE,
        epoch: 1,
        phase: 12,
        error: 5,
        observed,
        ..Default::default()
    };
    let mut d = Diagnostic {
        site: Site::DenyAdvance,
        call_error: Error::Busy as u64,
        advances: 54,
        advance_phase: 1,
        ..Default::default()
    };
    d.cache_failed_advance(&snapshot);
    assert_eq!(d.cached_admission().unwrap().word, 16);
    let reply = apple_pmgr::muted::diagnostic_reply(
        request,
        1,
        Err(admac_muted_plan::Fault::Guard),
        false,
        sys::clock(),
        Capture::default(),
        d,
    );
    assert_eq!(reply.len(), 712);
    sys::channel_write(server, &reply, &[]).unwrap();
    dross_rt::println!("pmgr-cache-cpu: hypothetical scan1/error-mask refusal sent; Channels only");
    sys::channel_write(ready, b"ready", &[]).unwrap();
    0
}
