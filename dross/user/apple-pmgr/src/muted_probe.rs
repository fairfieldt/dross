// SPDX-License-Identifier: GPL-2.0-only
//! Private native qualification requester. No device or DMA capability.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pmgr::muted::{Outcome, Request, SNAPSHOT_BYTES, decode_snapshot};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("muted probe bootstrap");
    let channel = b.handle("owner").expect("private owner endpoint");
    apple_pmgr::client::check_channel(channel).expect("owner channel");
    let epoch = b.value_u64("boot-epoch").expect("boot epoch");
    assert!(epoch != 0, "boot epoch");
    let started = sys::clock();
    let r = Request {
        boot: epoch,
        session: 1,
        deadline: started
            .checked_add(admac_muted_plan::LIMIT_NS)
            .expect("deadline"),
    };
    sys::channel_write(channel, &r.encode(), &[]).expect("muted request");
    let mut bytes = [0; SNAPSHOT_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let result = sys::channel_read(channel, &mut bytes, &mut handles, r.deadline);
    let outcome = result
        .ok()
        .and_then(|(n, h)| decode_snapshot(&bytes[..n], h, r, started, sys::clock()));
    match outcome {
        Some((Outcome::PoweredReadOnly { sizes }, capture)) => {
            println!(
                "admac-muted: powered RO sizes={} {} capture={}..{} sequence={}; no DMA proof",
                sizes[0], sizes[1], capture.started, capture.finished, capture.sequence
            );
            for i in 0..54 {
                println!(
                    "admac-muted: raw[{}] {:08x} {:08x}",
                    i, capture.before[i], capture.after[i]
                );
            }
        }
        Some((
            Outcome::RetainedFailure {
                attempted_store,
                fault,
            },
            _,
        )) => println!(
            "admac-muted: retained failure store={} fault={}",
            attempted_store, fault
        ),
        None => println!("admac-muted: retained without valid reply"),
    }
    // Keep private endpoint/attachments alive even after timeout/invalid reply.
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1000));
    }
}
