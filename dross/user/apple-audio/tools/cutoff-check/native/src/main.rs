// SPDX-License-Identifier: GPL-2.0-or-later
//! Kernel117 qualification client. Native mode has only the fixed low-check
//! capsule, no codec/I2C/PCM/DMA/high capability. QEMU uses typed ordinary RAM.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    abi::{self, audio_cutoff as op, rights, vm},
    bootstrap::{self, Bootstrap, Builder},
    deadline::Deadline,
    println, sys, thread,
};
dross_rt::main!(main);
fn wait(n: u64) {
    thread::sleep_until(Deadline::at_monotonic_ns(n))
}
fn observe(h: Handle, e: u64, deadline: u64, tag: &str) -> op::Snapshot {
    wait(deadline.saturating_add(20_000_000));
    let s = sys::audio_cutoff_query(h, e).unwrap();
    assert_eq!(s.version, op::VERSION);
    assert_eq!(s.error, 0);
    assert_eq!(s.phase, 3);
    assert_eq!(s.last_deadline_ns, deadline);
    assert_eq!(s.armed_deadline_ns, 0);
    assert!(s.irq_entry_ns >= deadline);
    assert!(s.irq_lock_ns >= s.irq_entry_ns);
    assert!(s.low_started_ns >= s.irq_lock_ns);
    assert!(s.low_completed_ns >= s.low_started_ns);
    assert_eq!(s.pin_before & 1, 0);
    assert_eq!(s.pin_after, s.pin_before);
    assert_eq!(s.power_before & 255, 255);
    assert_eq!(s.power_after & 255, 255);
    assert_eq!(s.high_writes, 0);
    println!(
        "AUDIO CUTOFF LOW: {tag} gen={} deadline={} irq={} acquired={} store_start={} readback={} late_ns={} max_wait={} max_hold={} pin={:#x}/{:#x} power={:#x}/{:#x} low_writes={} high_writes={}",
        s.generation,
        deadline,
        s.irq_entry_ns,
        s.irq_lock_ns,
        s.low_started_ns,
        s.low_completed_ns,
        s.low_completed_ns - deadline,
        s.max_gate_wait_ns,
        s.max_gate_hold_ns,
        s.pin_before,
        s.pin_after,
        s.power_before,
        s.power_after,
        s.low_writes,
        s.high_writes
    );
    s
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    if let Some(owner) = b.handle("exit-owner") {
        let epoch = sys::audio_cutoff_claim(owner).unwrap();
        assert_eq!(sys::dup(owner, rights::ALL), Err(Error::AccessDenied));
        let (tx, rx) = sys::channel_create().unwrap();
        assert_eq!(sys::channel_write(tx, b"", &[owner]), Err(Error::AccessDenied));
        sys::close(tx).unwrap();
        sys::close(rx).unwrap();
        let deadline = sys::audio_cutoff_begin(owner, epoch).unwrap();
        assert!(deadline > sys::clock());
        // No explicit close, revoke or process termination. The last thread
        // leaves through the scheduler's normal exit path.
        sys::thread_exit();
    }
    let descriptor = b.handle("descriptor").expect("cutoff descriptor");
    let d = Bootstrap::read(descriptor).unwrap();
    sys::close(descriptor).unwrap();
    let fixture = match d.value("profile") {
        Some("qemu-cutoff-ram-v1") => true,
        Some("j413-ap88-low-check-v1") => false,
        _ => panic!("cutoff profile"),
    };
    let low = d.handle("cutoff-low").unwrap();
    assert_eq!(sys::dup(low, rights::ALL), Err(Error::AccessDenied));
    assert_eq!(
        sys::resource_sub(low, op::NATIVE_LOW_SCOPE, 1),
        Err(Error::AccessDenied)
    );
    assert_eq!(sys::mem_physical(low, 0, 4096), Err(Error::WrongType));
    if fixture {
        assert_eq!(d.handles.len(), 5);
        assert_eq!(
            sys::raw(
                abi::sys::AUDIO_CUTOFF,
                [low.0 as u64, op::FIXTURE_RUN, 0, 0, 0, 0]
            ),
            Ok(4095)
        );
    } else {
        assert_eq!(d.handles.len(), 1)
    }
    let epoch = sys::audio_cutoff_claim(low).unwrap();
    assert_eq!(epoch, 1);
    assert_eq!(
        sys::audio_cutoff_begin(low, epoch),
        Err(Error::NotSupported)
    );
    assert_eq!(
        sys::raw(
            abi::sys::AUDIO_CUTOFF,
            [low.0 as u64, op::LOW_CHECK, epoch, 0, 0, 1]
        ),
        Err(Error::InvalidArgs)
    );
    if fixture {
        assert!(sys::cpu_count() > 1);
        thread::spawn_joinable(1, move || {
            assert_eq!(
                sys::audio_cutoff_low_check(low, epoch),
                Err(Error::AccessDenied)
            );
            assert_eq!(
                sys::audio_cutoff_revoke(low, epoch),
                Err(Error::AccessDenied)
            );
            assert_eq!(
                sys::audio_cutoff_query(low, epoch),
                Err(Error::AccessDenied)
            );
        })
        .unwrap()
        .join()
        .unwrap();
    }
    // Actual SVC117 must reject untrusted correlation values without closing
    // this healthy low-only epoch or affecting its later legitimate checks.
    for guessed in [0, 2, u64::MAX] {
        assert_eq!(
            sys::audio_cutoff_low_check(low, guessed),
            Err(Error::AccessDenied)
        );
    }
    let deadline = sys::audio_cutoff_low_check(low, epoch).unwrap();
    let first = observe(low, epoch, deadline, "idle");
    assert_eq!(first.low_writes, 1);
    assert_eq!(first.flags & op::FLAG_RAM_ONLY != 0, fixture);
    // Controlled finite workloads are receipts for this exact run/size, not
    // worst-case coverage of the kernel, remote contention or a native profile.
    let deadline = sys::audio_cutoff_low_check(low, epoch).unwrap();
    let start = sys::clock();
    let m = sys::mem_create(16 << 20, 0).unwrap();
    let at = sys::vm_map(m, 0, 16 << 20, 0, vm::READ | vm::WRITE).unwrap();
    unsafe {
        core::ptr::write_volatile(at as *mut u8, 17);
        core::ptr::write_volatile((at + (16 << 20) - 1) as *mut u8, 19)
    };
    sys::vm_unmap(at, 16 << 20).unwrap();
    sys::close(m).unwrap();
    println!(
        "AUDIO CUTOFF WORKLOAD: cpu0 allocate/map/unmap/drop16MiB start={} end={}",
        start,
        sys::clock()
    );
    let second = observe(low, epoch, deadline, "vm16MiB");
    assert_eq!(second.low_writes, 2);
    let deadline = sys::audio_cutoff_low_check(low, epoch).unwrap();
    let start = sys::clock();
    let mut handles = alloc::vec::Vec::new();
    for _ in 0..512 {
        handles.push(sys::notify_create().unwrap())
    }
    for h in handles {
        sys::close(h).unwrap()
    }
    println!(
        "AUDIO CUTOFF WORKLOAD: cpu0 create/close512notifications start={} end={}",
        start,
        sys::clock()
    );
    let third = observe(low, epoch, deadline, "handles512");
    assert_eq!(third.low_writes, 3);
    if fixture {
        let owner = d.handle("cutoff-owner").unwrap();
        let e = sys::audio_cutoff_claim(owner).unwrap();
        let deadline = sys::audio_cutoff_begin(owner, e).unwrap();
        let armed = sys::audio_cutoff_query(owner, e).unwrap();
        assert_eq!(armed.high_writes, 1);
        assert!(armed.armed_deadline_ns > 0);
        wait(deadline.saturating_add(20_000_000));
        let expired = sys::audio_cutoff_query(owner, e).unwrap();
        assert!(matches!(expired.phase, 4 | 5));
        assert_eq!(expired.armed_deadline_ns, 0);
        assert_eq!(expired.high_writes, 1);
        assert!(expired.low_writes >= 2);
        assert_eq!(sys::audio_cutoff_begin(owner, e), Err(Error::PeerClosed));
        sys::close(owner).unwrap();
        // The kernel RAM adapter publishes HIGH through a read-only page and
        // waits for CPU1's actual close hook to mark loss BEFORE Gate acquisition.
        // This forces the integrated post-high check/repair, not a model callback.
        let close_owner = d.handle("cutoff-close-owner").unwrap();
        let progress = d.handle("fixture-progress").unwrap();
        let at = sys::vm_map(progress, 0, 4096, 0, vm::READ).unwrap();
        let e = sys::audio_cutoff_claim(close_owner).unwrap();
        assert_eq!(
            sys::raw(
                abi::sys::AUDIO_CUTOFF,
                [close_owner.0 as u64, op::FIXTURE_ARM_HIGH_CLOSE, e, 0, 0, 0]
            ),
            Ok(0)
        );
        static READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        let worker = thread::spawn_joinable(1, move || {
            READY.store(true, core::sync::atomic::Ordering::Release);
            let marker = unsafe { &*(at as *const core::sync::atomic::AtomicU64) };
            let until = sys::after_ms(1000);
            while marker.load(core::sync::atomic::Ordering::Acquire) != 1 {
                assert!(sys::clock() < until, "high-close marker timeout");
                core::hint::spin_loop();
            }
            sys::close(close_owner).unwrap();
        })
        .unwrap();
        while !READY.load(core::sync::atomic::Ordering::Acquire) {
            sys::yield_now()
        }
        assert_eq!(
            sys::audio_cutoff_begin(close_owner, e),
            Err(Error::PeerClosed)
        );
        worker.join().unwrap();
        assert_eq!(
            sys::raw(
                abi::sys::AUDIO_CUTOFF,
                [low.0 as u64, op::FIXTURE_REPORT_HIGH_CLOSE, 0, 0, 0, 0]
            ),
            Ok(1)
        );
        sys::vm_unmap(at, 4096).unwrap();
        sys::close(progress).unwrap();
        let exit_owner = d.handle("cutoff-exit-owner").unwrap();
        let dormant = sys::process_create(None, None, "cutoff-map-target", None).unwrap();
        assert_eq!(
            sys::process_map(dormant, exit_owner, abi::task::Map {
                offset: 0, length: 4096, address: 0, flags: vm::READ | vm::WRITE,
            }),
            Err(Error::WrongType)
        );
        sys::close(dormant).unwrap();
        let (tx, rx) = sys::channel_create().unwrap();
        sys::close(rx).unwrap();
        assert_eq!(sys::channel_write(tx, b"", &[exit_owner]), Err(Error::PeerClosed));
        sys::close(tx).unwrap();
        let child = bootstrap::spawn(
            b.handle("image").unwrap(),
            "cutoff-owner-exit",
            Builder::default().handle("exit-owner", exit_owner),
            0,
        ).unwrap();
        assert_eq!(sys::process_wait(child, sys::after_ms(2000)), Ok(0));
        assert_eq!(
            sys::raw(abi::sys::AUDIO_CUTOFF, [low.0 as u64, op::FIXTURE_REPORT_EXIT, 0, 0, 0, 0]),
            Ok(1)
        );
        sys::close(child).unwrap();
        println!("AUDIO CUTOFF CPU: preclaim transfer, peer-close rollback, bound transfer refusal and final thread cutoff PASS");
        println!(
            "AUDIO CUTOFF CPU: actual SVC117 + resource/close/death admission + remote high-close race + CPU0 generic-timer expiry PASS; RAM only"
        );
    }
    sys::audio_cutoff_revoke(low, epoch).unwrap();
    sys::close(low).unwrap();
    println!(
        "AUDIO CUTOFF LOW: PASS; same-low store/readback receipts only, no physical speaker-mute or250ms protection proof"
    );
    0
}
