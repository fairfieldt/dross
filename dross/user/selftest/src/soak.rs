//! Deterministic mixed native churn with global and per-account reclamation checks.
use super::*;
use dross_abi::event;
use dross_rt::sys::SystemMemoryInfo;

pub fn worker(boot: &Bootstrap) -> i32 {
    let seed = boot.value_u64("seed").unwrap();
    let (sender, receiver) = sys::channel_create().unwrap();
    let memory = sys::mem_create(64 << 10, 0).unwrap();
    let address = sys::vm_map(memory, 0, 64 << 10, 0, vm::READ | vm::WRITE).unwrap();
    // SAFETY: the mapping is writable and owned until the unmap below.
    unsafe { (address as *mut u64).write_volatile(seed); }
    sys::channel_write(sender, b"churn", &[memory]).unwrap();
    assert_eq!(sys::mem_size(memory), Err(Error::BadHandle));
    let mut bytes = [0; 5]; let mut handles = [Handle(0)];
    assert_eq!(sys::channel_read(receiver, &mut bytes, &mut handles, sys::after_ms(2000)), Ok((5, 1)));
    assert_eq!(&bytes, b"churn");
    sys::close(handles[0]).unwrap();
    // SAFETY: closing the handle must preserve the live mapping's backing.
    assert_eq!(unsafe { (address as *const u64).read_volatile() }, seed);
    sys::vm_unmap(address, 64 << 10).unwrap();
    sys::close(sender).unwrap(); sys::close(receiver).unwrap();

    let notification = sys::notify_create().unwrap();
    let gate = sys::notify_create().unwrap();
    let queue = sys::event_queue_create(1).unwrap();
    let id = sys::object_subscribe(queue, notification, event::PENDING, seed).unwrap();
    let mut worker = thread::spawn_joinable((sys::cpu_count() - 1) as u64, move || {
        sys::notify_wait(gate, sys::after_ms(5000)).unwrap();
        sys::notify_signal(notification, 1).unwrap();
    }).unwrap();
    let control = boot.handle("control").unwrap();
    sys::channel_write(control, b"ready", &[]).unwrap();
    let mut go = [0; 2];
    assert_eq!(sys::channel_read(control, &mut go, &mut [], sys::after_ms(5000)), Ok((2, 0)));
    assert_eq!(&go, b"go");
    sys::notify_signal(gate, 1).unwrap();
    let observed = sys::event_queue_wait(queue, sys::after_ms(2000)).unwrap();
    assert_eq!(observed.subscription, id); assert_eq!(observed.key, seed);
    worker.wait_until(sys::after_ms(2000)).unwrap();
    sys::subscription_cancel(queue, id).unwrap();
    sys::close(queue).unwrap(); sys::close(notification).unwrap();
    sys::close(gate).unwrap(); sys::close(control).unwrap();

    // An unreachable channel owns its own receiver and a payload. Closing its
    // last external endpoint must eventually collect both, including the charge.
    let (a, b) = sys::channel_create().unwrap();
    let payload = sys::mem_create(64 << 10, 0).unwrap();
    sys::channel_write(a, &[], &[b, payload]).unwrap();
    sys::close(a).unwrap();
    0
}

fn batch(image: Handle, account: Handle, seed: u64) {
    let mut children = [Handle(0); 2];
    let mut controls = [Handle(0); 2];
    for (i, child) in children.iter_mut().enumerate() {
        let (parent, worker) = sys::channel_create().unwrap();
        controls[i] = parent;
        *child = bootstrap::spawn_in(account, image, "churn-worker",
            Builder::default().value("mode", "churn-worker").value("seed", &alloc::format!("{}", seed + i as u64))
                .handle("control", worker),
            if i == 0 { 0 } else { (sys::cpu_count() - 1) as u64 }).unwrap();
    }
    // Hold both child threads alive before either worker can finish. Warmup and
    // measured batches therefore reach the same scheduler reservation peak.
    for control in controls {
        let mut ready = [0; 5];
        assert_eq!(sys::channel_read(control, &mut ready, &mut [], sys::after_ms(5000)), Ok((5, 0)));
        assert_eq!(&ready, b"ready");
    }
    for control in controls { sys::channel_write(control, b"go", &[]).unwrap(); }
    for child in children {
        assert_eq!(sys::process_wait(child, sys::after_ms(5000)), Ok(0));
        sys::close(child).unwrap();
    }
    for control in controls { sys::close(control).unwrap(); }
    let deadline = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
}

/// Readings 10 ms apart that must agree before one is taken: 3 for an epoch, and for the baseline more than a
/// second's worth, longer than any other program's periodic activity. Beside the log reader, a reading can still
/// settle inside one of its waits, which holds a small kernel object for a while (heap_used 64 bytes over the
/// baseline, results/soak-log-reader/baa89b863 run 5); each epoch therefore also waits for the exact values.
const SETTLED: u32 = 3;
const BASELINE_SETTLED: u32 = 120;

fn sample(system: Handle, timer: Handle) -> SystemMemoryInfo {
    sample_for(system, timer, SETTLED)
}

fn sample_for(system: Handle, timer: Handle, settled: u32) -> SystemMemoryInfo {
    // Require repeated identical readings, with no pending heap reclamation.
    // This gives outstanding cross-CPU cleanup a chance to finish without
    // assigning a residual-byte tolerance to the global result.
    // Room for a few windows: one interrupted by another program's activity starts again.
    let deadline = sys::after_ms(2000 + settled as u64 * 40);
    let mut previous = sys::system_memory_info(system).unwrap();
    let mut stable = 0;
    while sys::clock() < deadline {
        assert_eq!(sys::notify_wait(timer, sys::after_ms(10)), Err(Error::TimedOut));
        // A channel gone since the last collection still has its registry entry, and with it the 256 bytes of its Pair
        // an Arc keeps for a Weak: whether there is one depends on the timing of the last collection.
        sys::channel_collect(system).unwrap();
        let now = sys::system_memory_info(system).unwrap();
        if now == previous && !now.reclaim_pending { stable += 1; } else { stable = 0; }
        if stable == settled { return now; }
        previous = now;
    }
    panic!("global memory did not settle: {previous:?}");
}

fn report(epoch: u64, info: SystemMemoryInfo) {
    println!("stability: sample epoch={} physical_free={} heap_committed={} heap_used={} stack_tables={}",
        epoch, info.physical_free, info.heap_committed, info.heap_used, info.stack_tables);
}

pub fn run(boot: &Bootstrap) -> i32 {
    let duration_ms = boot.value_u64("duration-ms").unwrap_or(0);
    assert!(duration_ms <= 86_400_000);
    let system = boot.handle("system").unwrap();
    let image = boot.handle("image").unwrap();
    let account = sys::account_create(system, 64 << 20).unwrap();
    let timer = sys::notify_create().unwrap();
    // Warm the exact workload before defining its retained-resource baseline.
    for i in 0..8 { batch(image, account, 2 * i); }
    let baseline = sample_for(system, timer, BASELINE_SETTLED);
    report(0, baseline);
    let started = sys::clock();
    let mut epoch = 0;
    while if duration_ms == 0 { epoch < 12 } else { sys::clock() - started < duration_ms * 1_000_000 } {
        epoch += 1;
        println!("stability: epoch={} seed={} begin", epoch, 2 * epoch * 16);
        for i in 0..16 { batch(image, account, 2 * (epoch * 16 + i)); }
        // The same exact values must come back. Another program's transient use can make one settled reading
        // differ, so keep sampling for up to 3 s; a leak stays and still fails.
        let exact = |now: &SystemMemoryInfo| now.physical_free + now.heap_committed == baseline.physical_free + baseline.heap_committed
            && now.stack_tables == baseline.stack_tables && now.heap_used == baseline.heap_used;
        let until = sys::after_ms(3000);
        let mut now = sample(system, timer);
        while !exact(&now) && sys::clock() < until { now = sample(system, timer); }
        report(epoch, now);
        // All physical backing, including stack table frames, must return. The heap may give back an emptied
        // segment, or take one, as long-lived allocations settle into different segments; its footprint
        // (heap_committed) then moves exactly to or from free memory, so their sum and its occupancy stay exact.
        assert_eq!(now.physical_free + now.heap_committed, baseline.physical_free + baseline.heap_committed);
        assert_eq!(now.stack_tables, baseline.stack_tables);
        assert_eq!(now.heap_used, baseline.heap_used);
        if duration_ms != 0 {
            assert_eq!(sys::notify_wait(timer, sys::after_ms(1000)), Err(Error::TimedOut));
        }
    }
    sys::close(timer).unwrap(); sys::close(account).unwrap();
    if duration_ms == 0 {
        println!("stability: bounded churn passed epochs=12 measured_workers=384 warmup_workers=16");
    } else {
        println!("stability: timed churn passed epochs={} measured_workers={} elapsed_ms={} requested_ms={}",
            epoch, epoch * 32, (sys::clock() - started) / 1_000_000, duration_ms);
    }
    0
}
