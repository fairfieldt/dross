//! Native copy-space invariants and a real same-CPU copy responsiveness workload.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::abi::{Error, rights, task, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys, thread};
dross_rt::main!(main);
const PAGE: u64 = 4096;
fn map(p: Handle, m: Handle, off: u64, len: u64, at: u64, flags: u64) {
    sys::process_map(
        p,
        m,
        task::Map {
            offset: off,
            length: len,
            address: at,
            flags,
        },
    )
    .unwrap();
}
fn byte(p: Handle, at: u64, value: Option<u8>) -> u8 {
    let mut b = [value.unwrap_or(0)];
    sys::raw(
        if value.is_some() {
            dross_rt::abi::sys::PROCESS_WRITE
        } else {
            dross_rt::abi::sys::PROCESS_READ
        },
        [p.0 as u64, at, b.as_mut_ptr() as u64, 1, 0, 0],
    )
    .unwrap();
    b[0]
}
fn process(account: Option<Handle>, name: &str) -> Handle {
    sys::process_create(account, None, name, None).unwrap()
}
fn invariants() {
    let p = process(None, "copy-source");
    let child = process(None, "copy-child");
    let shared = process(None, "vfork-child");
    let m = sys::mem_create(3 * PAGE, 0).unwrap();
    let local = sys::vm_map(m, 0, 3 * PAGE, 0, vm::READ | vm::WRITE).unwrap();
    unsafe {
        (local as *mut u8).write_volatile(11);
        ((local + PAGE) as *mut u8).write_volatile(37);
    }
    map(p, m, PAGE, PAGE, 0x100000, vm::READ | vm::WRITE);
    let sliced = Handle(
        sys::raw(
            dross_rt::abi::sys::MEM_SLICE,
            [m.0 as u64, PAGE, PAGE, 0, 0, 0],
        )
        .unwrap() as u32,
    );
    let read_only = sys::dup(sliced, rights::READ | rights::MAP).unwrap();
    map(p, read_only, 0, PAGE, 0x200000, vm::READ);
    let args = [
        PAGE,
        PAGE,
        0x300000,
        vm::READ | vm::WRITE | vm::INHERIT_SHARED,
        vm::READ | vm::WRITE,
        0,
    ];
    sys::raw(
        dross_rt::abi::sys::PROCESS_MAP_EXT,
        [p.0 as u64, m.0 as u64, args.as_ptr() as u64, 0, 0, 0],
    )
    .unwrap();
    sys::process_vm(p, task::RESERVE, 0x400000, PAGE, 0).unwrap();
    sys::process_copy_space(p, child, false).unwrap();
    assert_eq!(byte(child, 0x100000, None), 37);
    byte(child, 0x100000, Some(99));
    assert_eq!(byte(child, 0x200000, None), 99);
    assert_eq!(byte(p, 0x100000, None), 37);
    assert_eq!(
        sys::process_vm(child, task::PROTECT, 0x200000, PAGE, vm::READ | vm::WRITE),
        Err(Error::AccessDenied)
    );
    byte(child, 0x300000, Some(55));
    assert_eq!(byte(p, 0x100000, None), 55);
    assert_eq!(byte(child, 0x100000, None), 99);
    let mut absent = [0u8];
    assert!(
        sys::raw(
            dross_rt::abi::sys::PROCESS_READ,
            [
                child.0 as u64,
                0x400000,
                absent.as_mut_ptr() as u64,
                1,
                0,
                0
            ]
        )
        .is_err()
    );
    assert_eq!(sys::process_info(child).unwrap().virtual_bytes, 4 * PAGE);
    sys::process_copy_space(p, shared, true).unwrap();
    byte(shared, 0x100000, Some(63));
    assert_eq!(byte(p, 0x200000, None), 63);
    assert_eq!(sys::process_copy_space(p, child, false), Err(Error::Busy));
    assert_eq!(byte(child, 0x100000, None), 99);
    sys::vm_unmap(local, 3 * PAGE).unwrap();
    for h in [p, child, shared, m, sliced, read_only] {
        sys::close(h).unwrap();
    }
    println!(
        "copy-space: isolation, sliced aliases, offsets, shared inheritance, reservations and permission ceilings passed"
    );
}
fn oom(system: Handle, bounded: bool) {
    // Room for the retry: the target's and the image's roots, a copy, its tables, and its mapping's 256 bytes.
    let account = sys::account_create(system, 6 * PAGE + 256).unwrap();
    let p = process(None, "oom-source");
    let target = process(Some(account), "oom-target");
    let small = process(None, "retry-source");
    let m = sys::mem_create(PAGE, 0).unwrap();
    map(p, m, 0, PAGE, 0x400000, vm::READ | vm::WRITE);
    map(small, m, 0, PAGE, 0x400000, vm::READ | vm::WRITE);
    // A separate object requires another private copy and another table branch.
    let n = sys::mem_create(PAGE, 0).unwrap();
    map(p, n, 0, PAGE, 0x40000000, vm::READ | vm::WRITE);
    let status = sys::process_copy_space(p, target, false);
    let bytes = sys::process_info(target).unwrap().virtual_bytes;
    let used = sys::account_info(account).unwrap()[0];
    println!(
        "copy-space: oom status={:?} target_bytes={} account_used={}",
        status, bytes, used
    );
    assert_eq!(status, Err(Error::NoMemory));
    if bounded {
        assert_eq!(bytes, 0);
        assert_eq!(used, PAGE);
        sys::process_copy_space(small, target, false).unwrap();
    }
    for h in [p, target, small, m, n] {
        sys::close(h).unwrap();
    }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
}
/// A private mapping of paged memory whose pages the pager hasn't filled: the copy must bring them in and copy
/// each page's own contents, not physical page 0 for all of them.
fn paged_copy(bounded: bool) {
    const SIZE: u64 = 3 * dross_rt::abi::PAGER_CLUSTER;
    let (pager, requests) = sys::channel_create().unwrap();
    let paged = sys::mem_create_paged(SIZE, pager, 9).unwrap();
    sys::close(pager).unwrap();
    let source = process(None, "paged-source");
    let child = process(None, "paged-child");
    // A window that starts and ends inside clusters.
    let (offset, len, at) = (PAGE, SIZE - 2 * PAGE, 0x1000000);
    map(source, paged, offset, len, at, vm::READ | vm::WRITE);
    let done = Arc::new(AtomicBool::new(false));
    let supplied = Arc::new(AtomicU64::new(0));
    let (stop, count) = (done.clone(), supplied.clone());
    let mut answering = thread::spawn_joinable(0, move || {
        let cluster_bytes = dross_rt::abi::PAGER_CLUSTER as usize;
        let mut contents = alloc::vec![0u8; cluster_bytes];
        while !stop.load(Ordering::Acquire) {
            let mut request = [0u8; 16];
            match sys::channel_read_bytes(requests, &mut request, sys::after_ms(20)) {
                Ok(16) => {}
                Ok(_) => panic!("short pager request"),
                Err(Error::TimedOut) => continue,
                Err(e) => panic!("pager read {:?}", e),
            }
            assert_eq!(u64::from_le_bytes(request[..8].try_into().unwrap()), 9);
            let cluster = u64::from_le_bytes(request[8..].try_into().unwrap());
            let base = cluster * cluster_bytes as u64;
            for (i, page) in contents.chunks_exact_mut(PAGE as usize).enumerate() {
                page.fill(0xa5);
                page[..8].copy_from_slice(&((base / PAGE) + i as u64 + 1).to_le_bytes());
            }
            sys::mem_supply(paged, base, &contents).unwrap();
            count.fetch_add(1, Ordering::Relaxed);
        }
        sys::close(requests).unwrap();
    })
    .unwrap();
    assert_eq!(supplied.load(Ordering::Relaxed), 0);
    let status = sys::process_copy_space(source, child, false);
    let mut wrong = 0;
    if status.is_ok() {
        for page in 0..len / PAGE {
            let mut word = [0u8; 8];
            sys::raw(
                dross_rt::abi::sys::PROCESS_READ,
                [child.0 as u64, at + page * PAGE, word.as_mut_ptr() as u64, 8, 0, 0],
            )
            .unwrap();
            if u64::from_le_bytes(word) != (offset / PAGE) + page + 1 {
                wrong += 1;
            }
        }
        byte(child, at, Some(0x11));
        // The first word of the source's first page: page 1 of the object, so 2; the child's write isn't there.
        assert_eq!(byte(source, at, None), 2);
    }
    println!(
        "copy-space: paged status={:?} pages={} wrong={} clusters_supplied={}",
        status,
        len / PAGE,
        wrong,
        supplied.load(Ordering::Relaxed)
    );
    if bounded {
        assert_eq!(status, Ok(()));
        assert_eq!(wrong, 0);
        assert_eq!(supplied.load(Ordering::Relaxed), 3);
        assert_eq!(sys::process_info(child).unwrap().virtual_bytes, len);
    }
    done.store(true, Ordering::Release);
    answering.wait_until(sys::after_ms(10_000)).unwrap();
    for h in [source, child, paged] {
        sys::close(h).unwrap();
    }
}
/// Only the mapped window of an object is the child's to pay for, and a copy its account can't pay for fails
/// before it takes the machine's memory.
fn windowed(system: Handle, bounded: bool) {
    const BIG: u64 = 256 << 20;
    let big = sys::mem_create(BIG, 0).unwrap();
    let account = sys::account_create(system, 6 * PAGE + 256).unwrap();
    let source = process(None, "window-source");
    let target = process(Some(account), "window-target");
    map(source, big, BIG / 2, PAGE, 0x400000, vm::READ | vm::WRITE);
    byte(source, 0x400000, Some(0x3c));
    let status = sys::process_copy_space(source, target, false);
    let used = sys::account_info(account).unwrap()[0];
    println!("copy-space: window status={:?} account_used={}", status, used);
    if bounded {
        assert_eq!(status, Ok(()));
        assert_eq!(byte(target, 0x400000, None), 0x3c);
        // The root table, the copied page, the tables below the root and the mapping's 256 bytes.
        assert!(used <= 5 * PAGE + 256, "window charged {} bytes", used);
    }
    let whole = process(Some(account), "whole-target");
    let source_whole = process(None, "whole-source");
    map(source_whole, big, 0, BIG, 0x40000000, vm::READ | vm::WRITE);
    let started = sys::clock();
    let status = sys::process_copy_space(source_whole, whole, false);
    let elapsed = sys::clock() - started;
    println!(
        "copy-space: over quota status={:?} target_bytes={} elapsed_ns={}",
        status,
        sys::process_info(whole).unwrap().virtual_bytes,
        elapsed
    );
    assert_eq!(status, Err(Error::NoMemory));
    if bounded {
        assert_eq!(sys::process_info(whole).unwrap().virtual_bytes, 0);
    }
    for h in [source, target, whole, source_whole, big] {
        sys::close(h).unwrap();
    }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
}
/// Linux's anonymous mmap (paged anonymous memory) and mprotect of a reservation of a gigabyte: demand-zero, so
/// neither zeroes anything, and the CPU doing it keeps running its other threads.
fn large_anonymous(system: Handle, bounded: bool) {
    const BYTES: u64 = 1 << 30;
    let account = sys::account_create(system, 2 * BYTES).unwrap();
    let space = process(Some(account), "large-anonymous");
    for kind in ["create", "protect"] {
        let state = Arc::new(Trial::new());
        let observer = state.clone();
        let mut heartbeat = thread::spawn_joinable(0, move || {
            let mut last = sys::clock();
            observer.ready.store(true, Ordering::Release);
            loop {
                sys::yield_now();
                let now = sys::clock();
                if observer.started.load(Ordering::Acquire) {
                    observer.gap.fetch_max(now - last, Ordering::Relaxed);
                    observer.beats.fetch_add(1, Ordering::Relaxed);
                }
                last = now;
                if observer.done.load(Ordering::Acquire) {
                    break;
                }
            }
        })
        .unwrap();
        let working = state.clone();
        let mut worker = thread::spawn_joinable(0, move || {
            while !working.ready.load(Ordering::Acquire) {
                sys::yield_now();
            }
            working.start.store(sys::clock(), Ordering::Relaxed);
            working.started.store(true, Ordering::Release);
            if kind == "create" {
                let m = sys::mem_create_in(account, BYTES, vm::PAGED).unwrap();
                working.end.store(sys::clock(), Ordering::Relaxed);
                sys::close(m).unwrap();
            } else {
                // Placed by the kernel: RV64's user half is 2 GiB.
                let at = sys::process_vm(space, task::RESERVE, 0, BYTES, 0).unwrap();
                sys::process_vm(space, task::PROTECT, at, BYTES, vm::READ | vm::WRITE).unwrap();
                working.end.store(sys::clock(), Ordering::Relaxed);
                sys::process_vm(space, task::UNMAP, at, BYTES, 0).unwrap();
            }
            working.done.store(true, Ordering::Release);
        })
        .unwrap();
        let deadline = sys::after_ms(120_000);
        worker.wait_until(deadline).unwrap();
        heartbeat.wait_until(deadline).unwrap();
        let elapsed = state.end.load(Ordering::Relaxed) - state.start.load(Ordering::Relaxed);
        let gap = state.gap.load(Ordering::Relaxed);
        let beats = state.beats.load(Ordering::Relaxed);
        println!(
            "copy-space: anonymous {} bytes={} elapsed_ns={} max_same_cpu_gap_ns={} beats={}",
            kind, BYTES, elapsed, gap, beats
        );
        if bounded {
            // Demand-zero: creating or opening up a gigabyte zeroes nothing, so it is over within a time slice;
            // the peer needs a beat per 10 ms slice (up to three) and no wait of three slices.
            assert!(
                elapsed < 100_000_000
                    && beats > (elapsed / 10_000_000).min(2)
                    && gap < (elapsed / 2).max(30_000_000),
                "a gigabyte of anonymous memory must cost no zeroing and keep its CPU responsive"
            );
        }
    }
    sys::close(space).unwrap();
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
}
/// mprotect of one page in the middle of a large anonymous mapping: it splits the mapping in three. Off unless the
/// bootstrap asks (`%split_gib=N`), since the guest needs that much memory.
fn large_split(system: Handle, gib: u64) {
    let bytes = gib << 30;
    let account = sys::account_create(system, bytes + (64 << 20)).unwrap();
    let space = process(Some(account), "large-split");
    let memory = sys::mem_create_in(account, bytes, vm::PAGED).unwrap();
    let at = sys::process_map(
        space,
        memory,
        task::Map {
            offset: 0,
            length: bytes,
            address: 0,
            flags: vm::READ | vm::WRITE,
        },
    )
    .unwrap();
    // As Linux does: only the mapping holds the memory.
    sys::close(memory).unwrap();
    let middle = at + bytes / 2;
    let started = sys::clock();
    sys::process_vm(space, task::PROTECT, middle, PAGE, vm::READ).unwrap();
    let protect = sys::clock() - started;
    let started = sys::clock();
    sys::process_vm(space, task::UNMAP, middle, PAGE, 0).unwrap();
    let unmap = sys::clock() - started;
    println!(
        "copy-space: split of {} GiB: protect one page {} ns, unmap it {} ns",
        gib, protect, unmap
    );
    sys::process_vm(space, task::UNMAP, at, bytes, 0).unwrap();
    sys::close(space).unwrap();
    sys::close(account).unwrap();
}
/// Touching four pages of a gigabyte of anonymous memory takes four frames, through the page fault path.
fn demand_zero_touch(system: Handle) {
    const BYTES: u64 = 1 << 30;
    let account = sys::account_create(system, 64 << 20).unwrap();
    let m = sys::mem_create_in(account, BYTES, vm::PAGED).unwrap();
    let empty = sys::account_info(account).unwrap()[0];
    let at = sys::vm_map(m, 0, BYTES, 0, vm::READ | vm::WRITE).unwrap();
    let offsets = [0, BYTES / 2 + 3 * PAGE + 17, BYTES - 1];
    for (i, &offset) in offsets.iter().enumerate() {
        unsafe { ((at + offset) as *mut u8).write_volatile(0x70 + i as u8) };
    }
    let untouched = unsafe { ((at + BYTES / 4) as *const u8).read_volatile() };
    let touched = sys::account_info(account).unwrap()[0] - empty;
    for (i, &offset) in offsets.iter().enumerate() {
        assert_eq!(unsafe { ((at + offset) as *const u8).read_volatile() }, 0x70 + i as u8);
    }
    println!(
        "copy-space: demand-zero touched 4 pages of {} bytes, charged {} bytes more",
        BYTES, touched
    );
    assert_eq!(untouched, 0);
    // Four pages (a read fills a page too: there is no shared zero page) and the metadata of the four 2 MiB
    // chunks they are in (16 KiB each).
    assert_eq!(touched, 4 * PAGE + 4 * (16 << 10));
    sys::vm_unmap(at, BYTES).unwrap();
    sys::close(m).unwrap();
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
}
struct Trial {
    ready: AtomicBool,
    started: AtomicBool,
    done: AtomicBool,
    beats: AtomicU64,
    gap: AtomicU64,
    start: AtomicU64,
    end: AtomicU64,
}
impl Trial {
    fn new() -> Self {
        Self {
            ready: AtomicBool::new(false),
            started: AtomicBool::new(false),
            done: AtomicBool::new(false),
            beats: AtomicU64::new(0),
            gap: AtomicU64::new(0),
            start: AtomicU64::new(0),
            end: AtomicU64::new(0),
        }
    }
}
fn workload(system: Handle, bounded: bool) {
    // Real eager work: 128 MiB, 2,048 distinct objects/mappings. No synthetic delay.
    const OBJECTS: u64 = 2048;
    const BYTES: u64 = 16 * PAGE;
    const TOTAL: u64 = OBJECTS * BYTES;
    let source = process(None, "large-copy-source");
    for i in 0..OBJECTS {
        let m = sys::mem_create(BYTES, 0).unwrap();
        map(
            source,
            m,
            0,
            BYTES,
            0x1000000 + i * (BYTES + PAGE),
            vm::READ | vm::WRITE,
        );
        sys::close(m).unwrap();
    }
    let target = process(None, "large-copy-target");
    let state = Arc::new(Trial::new());
    let observer = state.clone();
    let mut heartbeat = thread::spawn_joinable(0, move || {
        let mut last = sys::clock();
        observer.ready.store(true, Ordering::Release);
        loop {
            sys::yield_now();
            let now = sys::clock();
            observer.gap.fetch_max(now - last, Ordering::Relaxed);
            last = now;
            if observer.started.load(Ordering::Acquire) {
                observer.beats.fetch_add(1, Ordering::Relaxed);
            }
            if observer.done.load(Ordering::Acquire) {
                break;
            }
        }
    })
    .unwrap();
    let copying = state.clone();
    let mut copier = thread::spawn_joinable(0, move || {
        while !copying.ready.load(Ordering::Acquire) {
            sys::yield_now();
        }
        copying.start.store(sys::clock(), Ordering::Relaxed);
        copying.started.store(true, Ordering::Release);
        sys::process_copy_space(source, target, false).unwrap();
        copying.end.store(sys::clock(), Ordering::Relaxed);
        copying.done.store(true, Ordering::Release);
    })
    .unwrap();
    let deadline = sys::after_ms(120_000);
    let mut samples = 0;
    let mut partial = 0;
    while !state.done.load(Ordering::Acquire) {
        let bytes = sys::process_info(target).unwrap().virtual_bytes;
        samples += 1;
        if bytes != 0 && bytes != TOTAL {
            partial += 1;
        }
        assert!(sys::clock() < deadline, "real copy stalled");
        sys::yield_now();
    }
    copier.wait_until(deadline).unwrap();
    heartbeat.wait_until(deadline).unwrap();
    let elapsed = state.end.load(Ordering::Relaxed) - state.start.load(Ordering::Relaxed);
    let gap = state.gap.load(Ordering::Relaxed);
    let beats = state.beats.load(Ordering::Relaxed);
    println!(
        "copy-space: responsiveness bytes={} mappings={} elapsed_ns={} max_same_cpu_gap_ns={} beats={} visibility_samples={} partial_samples={}",
        TOTAL, OBJECTS, elapsed, gap, beats, samples, partial
    );
    if bounded {
        assert_eq!(partial, 0);
        // A beat for each 10 ms time slice, up to three, and no wait of three slices: under HVF the whole copy
        // takes about 20 ms, and with ten guests on the host one wait took 20.003 ms.
        assert!(
            beats > (elapsed / 10_000_000).min(2) && gap < (elapsed / 2).max(30_000_000),
            "copy must service its same-CPU runnable peer"
        );
    }
    sys::close(target).unwrap();
    // Terminate a copier while its real copy is running; the target remains empty.
    let account = sys::account_create(system, 512 << 20).unwrap();
    let cancelled = process(Some(account), "cancelled-copy");
    let started = Arc::new(AtomicBool::new(false));
    let worker = started.clone();
    let mut copier = thread::spawn_joinable(0, move || {
        worker.store(true, Ordering::Release);
        let _ = sys::process_copy_space(source, cancelled, false);
    })
    .unwrap();
    while !started.load(Ordering::Acquire) {
        sys::yield_now();
    }
    // Halfway through a copy as long as the one just measured: 20 ms was after the end under HVF.
    let midway = elapsed / 2;
    let kill_at = sys::clock() + midway;
    thread::sleep_until(dross_rt::deadline::Deadline::at_monotonic_ns(kill_at));
    sys::thread_terminate(copier.as_handle()).unwrap();
    copier.wait_until(sys::after_ms(120_000)).unwrap();
    let bytes = sys::process_info(cancelled).unwrap().virtual_bytes;
    let used = sys::account_info(account).unwrap()[0];
    println!(
        "copy-space: cancelled target_bytes={} account_used={}",
        bytes, used
    );
    if bounded {
        assert_eq!(bytes, 0);
        assert_eq!(used, PAGE);
        sys::process_copy_space(source, cancelled, true).unwrap();
        assert_eq!(sys::process_info(cancelled).unwrap().virtual_bytes, TOTAL);
    }
    sys::close(cancelled).unwrap();
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
    // A target terminated during preparation must reject final publication.
    let account = sys::account_create(system, 512 << 20).unwrap();
    let target = process(Some(account), "terminated-copy-target");
    let started = Arc::new(AtomicBool::new(false));
    let worker = started.clone();
    let status = Arc::new(AtomicU64::new(0));
    let returned = status.clone();
    let mut copier = thread::spawn_joinable(0, move || {
        worker.store(true, Ordering::Release);
        let result = sys::process_copy_space(source, target, false);
        returned.store(
            if result == Ok(()) {
                1
            } else if result == Err(Error::Busy) {
                2
            } else {
                3
            },
            Ordering::Release,
        );
    })
    .unwrap();
    while !started.load(Ordering::Acquire) {
        sys::yield_now();
    }
    thread::sleep_until(dross_rt::deadline::Deadline::at_monotonic_ns(
        sys::clock() + midway,
    ));
    sys::process_terminate(target, 0).unwrap();
    copier.wait_until(sys::after_ms(120_000)).unwrap();
    let bytes = sys::process_info(target).unwrap().virtual_bytes;
    let used = sys::account_info(account).unwrap()[0];
    println!(
        "copy-space: terminated target_bytes={} account_used={} status={}",
        bytes,
        used,
        status.load(Ordering::Acquire)
    );
    if bounded {
        assert_eq!(bytes, 0);
        assert_eq!(used, PAGE);
        assert_eq!(status.load(Ordering::Acquire), 2);
    }
    sys::close(target).unwrap();
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
    sys::close(source).unwrap();
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let bounded = b.value("expect") == Some("bounded");
    if let Some(gib) = b.value("split_gib").and_then(|v| v.parse().ok()) {
        large_split(b.handle("system").unwrap(), gib);
    }
    assert!(sys::cpu_count() >= 2);
    invariants();
    paged_copy(bounded);
    oom(b.handle("system").unwrap(), bounded);
    windowed(b.handle("system").unwrap(), bounded);
    large_anonymous(b.handle("system").unwrap(), bounded);
    demand_zero_touch(b.handle("system").unwrap());
    workload(b.handle("system").unwrap(), bounded);
    println!(
        "copy-space: all checks passed expect={}",
        if bounded { "bounded" } else { "legacy" }
    );
    0
}
