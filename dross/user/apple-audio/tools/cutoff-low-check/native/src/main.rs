// SPDX-License-Identifier: GPL-2.0-or-later
//! One already-low timing check. No codec/PCM/DMA/MMIO or high operation.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    abi::{self, audio_cutoff as op, rights},
    bootstrap::Bootstrap,
    deadline::Deadline,
    println, sys, thread,
};
dross_rt::main!(main);
fn object_info(h: Handle) -> [u64; 6] {
    let mut info = [0; 6];
    sys::raw(
        abi::sys::OBJECT_INFO,
        [h.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )
    .unwrap();
    info
}
fn show(label: &str, s: &op::Snapshot) {
    println!(
        "AP88 LOW {label}: epoch={} phase={} error={} gen={} armed={} due={} irq={} lock={} action_start={} readback={} pin={:#x}/{:#x} power={:#x}/{:#x} writes={}/{} wait_max={} hold_max={} cpu={} daif={:#x}",
        s.epoch,
        s.phase,
        s.error,
        s.generation,
        s.armed_deadline_ns,
        s.last_deadline_ns,
        s.irq_entry_ns,
        s.irq_lock_ns,
        s.low_started_ns,
        s.low_completed_ns,
        s.pin_before,
        s.pin_after,
        s.power_before,
        s.power_after,
        s.low_writes,
        s.high_writes,
        s.max_gate_wait_ns,
        s.max_gate_hold_ns,
        s.last_gate_cpu,
        s.last_gate_daif
    );
}
fn active_gpio(raw: u64) -> bool {
    raw & 255 == 255 && raw & ((1 << 31) | (1 << 28) | (1 << 11) | (1 << 10)) == 0
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert_eq!(
        b.handles.iter().filter(|(n, _)| n == "descriptor").count(),
        1
    );
    for (name, handle) in &b.handles {
        if name == "pci" {
            sys::close(*handle).unwrap();
        } else {
            assert_eq!(name, "descriptor", "unexpected bootstrap capability");
        }
    }
    let descriptor = b.handle("descriptor").expect("descriptor");
    let d = Bootstrap::read(descriptor).unwrap();
    sys::close(descriptor).unwrap();
    let (scope, flags, fixture) = match d.value("profile") {
        Some("j413-ap88-low-check-v1") => (
            op::NATIVE_LOW_SCOPE,
            op::FLAG_LOW_ONLY | op::FLAG_GPIO_PMGR_RAW_PAGE_TCB | op::FLAG_NO_NATIVE_HIGH_PROFILE,
            false,
        ),
        Some("qemu-cutoff-ram-v1") => (
            op::FIXTURE_SCOPE,
            op::FLAG_LOW_ONLY | op::FLAG_RAM_ONLY | op::FLAG_NO_NATIVE_HIGH_PROFILE,
            true,
        ),
        _ => panic!("unknown low-only profile"),
    };
    assert_eq!(
        d.handles.iter().filter(|(n, _)| n == "cutoff-low").count(),
        1
    );
    let low = d.handle("cutoff-low").unwrap();
    if fixture {
        assert_eq!(d.handles.len(), 5);
        // The shared RAM fixture also contains unused test capabilities. This
        // program closes them before CLAIM; it never claims/calls their APIs.
        for name in ["cutoff-owner", "cutoff-close-owner", "cutoff-exit-owner", "fixture-progress"] {
            let extra = d.handle(name).expect("exact RAM fixture capsule");
            assert_ne!(extra, low);
            sys::close(extra).unwrap();
        }
    } else {
        assert_eq!(d.handles.len(), 1)
    }
    let info = object_info(low);
    assert_eq!(
        (info[0], info[1], info[2], info[3], info[5]),
        (
            8,
            (rights::READ | rights::WRITE | rights::TRANSFER) as u64,
            1,
            11,
            scope
        )
    );
    let epoch = sys::audio_cutoff_claim(low).unwrap();
    assert_eq!(epoch, 1);
    assert_eq!(object_info(low)[1], (rights::READ | rights::WRITE) as u64);
    let initial = sys::audio_cutoff_query(low, epoch).unwrap();
    show("claimed", &initial);
    assert_eq!(
        (initial.version, initial.scope, initial.flags),
        (op::VERSION, scope, flags)
    );
    assert_eq!(
        (
            initial.epoch,
            initial.phase,
            initial.error,
            initial.generation
        ),
        (epoch, 1, 0, 0)
    );
    assert_eq!(
        (
            initial.armed_deadline_ns,
            initial.low_writes,
            initial.high_writes
        ),
        (0, 0, 0)
    );
    assert_eq!(
        sys::audio_cutoff_low_check(low, 0),
        Err(Error::AccessDenied)
    );
    let after_rejection = sys::audio_cutoff_query(low, epoch).unwrap();
    assert_eq!(
        (
            after_rejection.phase,
            after_rejection.generation,
            after_rejection.low_writes,
            after_rejection.high_writes
        ),
        (1, 0, 0, 0)
    );
    let before = sys::clock();
    let deadline = sys::audio_cutoff_low_check(low, epoch).unwrap();
    let returned = sys::clock();
    assert!(returned >= before);
    assert!(deadline >= before.checked_add(op::LOW_CHECK_NS).unwrap());
    assert!(deadline <= returned.checked_add(op::LOW_CHECK_NS).unwrap());
    println!(
        "AP88 LOW arm: requested={} returned={} due={} fixed_ns={} ram_only={}",
        before,
        returned,
        deadline,
        op::LOW_CHECK_NS,
        fixture
    );
    // Userspace may be delayed. The static kernel timer, not this sleep/query,
    // performs expiry. No polling cadence or wall-time bound is inferred here.
    thread::sleep_until(Deadline::at_monotonic_ns(
        deadline.saturating_add(20_000_000),
    ));
    let s = sys::audio_cutoff_query(low, epoch).unwrap();
    show("expired", &s);
    assert_eq!((s.version, s.scope, s.flags), (op::VERSION, scope, flags));
    assert_eq!((s.epoch, s.phase, s.error, s.generation), (epoch, 3, 0, 1));
    assert_eq!((s.armed_deadline_ns, s.last_deadline_ns), (0, deadline));
    assert_eq!((s.low_writes, s.high_writes), (1, 0));
    assert!(s.irq_entry_ns > 0 && s.irq_entry_ns <= s.irq_lock_ns);
    assert!(s.irq_lock_ns <= s.low_started_ns && s.low_started_ns <= s.low_completed_ns);
    assert!(s.low_started_ns >= deadline);
    assert_eq!(s.pin_before & 1, 0);
    assert_eq!(s.pin_after, s.pin_before);
    assert_eq!((s.pin_after >> 5) & 3, 0);
    assert_eq!((s.pin_after >> 1) & 7, 1);
    assert_eq!(s.pin_after & (1 << 21), 0);
    assert!(active_gpio(s.power_before) && active_gpio(s.power_after));
    println!(
        "AP88 LOW receipt: action_readback_late_ns={} latch_only=1",
        s.low_completed_ns - deadline
    );
    let close_before = sys::clock();
    sys::close(low).unwrap();
    let close_after = sys::clock();
    assert_eq!(sys::audio_cutoff_query(low, epoch), Err(Error::BadHandle));
    println!(
        "AP88 LOW closed: before={} after={} status=0",
        close_before, close_after
    );
    println!("AP88 LOW CHECK PASS: latch readback only; no speaker-mute or250ms proof");
    0
}
