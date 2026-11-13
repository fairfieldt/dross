// SPDX-License-Identifier: GPL-2.0-only
//! Private native qualification requester. No device or DMA capability.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pmgr::muted::{DIAGNOSTIC_BYTES, Outcome, Request, decode_diagnostic};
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
    let mut bytes = [0; DIAGNOSTIC_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let result = sys::channel_read(channel, &mut bytes, &mut handles, r.deadline);
    let outcome = result
        .ok()
        .and_then(|(n, h)| decode_diagnostic(&bytes[..n], h, r, started, sys::clock()));
    if let Some((_, _, d)) = outcome {
        println!(
            "admac-muted: diagnostic site={:?} step={} kernel_cache={} call_error={} cache_query_error={} advances={} last_phase={} word_index={} raw_available={} reference={:x} raw={:x}",
            d.site,
            d.policy,
            d.flags & 1 != 0,
            d.call_error as i64,
            d.query_error as i64,
            d.advances,
            d.advance_phase,
            d.word as i64 - 1,
            d.flags & 2 != 0,
            d.reference,
            d.raw
        );
        if d.flags & 1 != 0 {
            println!(
                "admac-muted: cached-deny epoch={} phase={} error={} irq_seen={} irq_at={} irq_duplicate={} irq_source={} attempted_store={}",
                d.epoch,
                d.phase,
                d.error,
                d.irq_seen,
                d.irq_at,
                d.irq_duplicate,
                d.irq_source,
                d.attempted_store
            );
        } else {
            println!("admac-muted: cached-deny unavailable");
        }
        if let Some(m) = d.cached_admission() {
            println!(
                "admac-muted: cached-admission origin_phase={} rule={:?} word={} mask={:08x} expected={:08x} raw={:08x} masked={:08x}",
                d.advance_phase,
                m.rule,
                m.word,
                m.mask,
                m.expected,
                m.raw,
                m.raw & m.mask
            );
        }
    }
    match outcome {
        Some((Outcome::PoweredReadOnly { sizes }, capture, _)) => {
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
