//! The self-test's timings alone, for real hardware, where the rest of it needs QEMU's devices: `%mode=bench` (init.conf
//! `native-check selftest-bench 0 %mode=bench %cpu=0`, under another module name, as init runs a `module/selftest`
//! whole). It also measures the clock each CPU runs at, as the kernel asks for no P-state and runs at what the firmware
//! left; `%mode=clock` measures only that. Each result is one `BENCH` line, which stability/mac_bench.py reads.
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::{println, sys, thread, Handle, FOREVER};

/// Each run's time (ns) for 20000 null system calls, of 21 runs, sorted. THREAD_SELF does nothing but enter and leave
/// the kernel.
pub fn null_syscall_runs() -> Vec<u64> {
    let mut runs = Vec::with_capacity(21);
    for _ in 0..21 {
        let start = sys::clock();
        for _ in 0..20_000 {
            core::hint::black_box(sys::thread_self());
        }
        runs.push(sys::clock() - start);
    }
    runs.sort_unstable();
    runs
}

/// Round trips (ns, sorted) of 2000 eight-byte messages to a thread on cpu 1 that sends each back, and whether every
/// one came back as sent.
pub fn round_trips() -> (bool, Vec<u64>) {
    let (p, q) = sys::channel_create().unwrap();
    thread::spawn(1, move || {
        let mut b = [0u8; 8];
        let mut h = [Handle(0); 1];
        while let Ok((n, _)) = sys::channel_read(q, &mut b, &mut h, FOREVER) {
            if sys::channel_write(q, &b[..n], &[]).is_err() {
                break;
            }
        }
        sys::thread_exit();
    })
    .unwrap();
    const N: u64 = 2000;
    let (mut buf, mut hs) = ([0u8; 16], [Handle(0); 4]);
    let mut ok = true;
    let mut each = Vec::with_capacity(N as usize);
    for i in 0..N {
        let t0 = sys::clock();
        sys::channel_write(p, &i.to_le_bytes(), &[]).unwrap();
        let (n, _) = sys::channel_read(p, &mut buf, &mut hs, FOREVER).unwrap();
        each.push(sys::clock() - t0);
        ok &= n == 8 && buf[..8] == i.to_le_bytes();
    }
    sys::close(p).unwrap();
    each.sort_unstable();
    (ok, each)
}

/// The clock (MHz) of the CPU this runs on: chains of dependent adds, one cycle each on every x86 since the Pentium 4,
/// timed against the kernel's clock. The best of 5, as an interrupt only makes a run look slower.
fn mhz() -> u64 {
    const LOOPS: u64 = 100_000;
    let mut best = 0;
    for _ in 0..5 {
        let start = sys::clock();
        // SAFETY: only arithmetic on the two registers named.
        #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
        unsafe {
            core::arch::asm!("2:", ".rept 100", "add {x}, 1", ".endr", "dec {n}", "jnz 2b",
                x = inout(reg) 0usize => _, n = inout(reg) LOOPS as usize => _, options(nomem, nostack));
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
        unsafe {
            core::arch::asm!("2:", ".rept 100", "addi {x}, {x}, 1", ".endr", "addi {n}, {n}, -1", "bnez {n}, 2b",
                x = inout(reg) 0usize => _, n = inout(reg) LOOPS as usize => _, options(nomem, nostack));
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("2:", ".rept 100", "add {x}, {x}, #1", ".endr", "subs {n}, {n}, #1", "b.ne 2b",
                x = inout(reg) 0usize => _, n = inout(reg) LOOPS as usize => _, options(nomem, nostack));
        }
        let ns = (sys::clock() - start).max(1);
        best = best.max(LOOPS * 100 * 1000 / ns);
    }
    best
}

/// Each CPU's clock (MHz): one CPU at a time with the rest idle (`alone`), then all at once (`all`), which is what a
/// multi-core turbo limit shows.
fn clocks(pass: &str) {
    let cpus = sys::cpu_count() as usize;
    let mut alone = Vec::with_capacity(cpus);
    for cpu in 0..cpus {
        let got = Arc::new(AtomicU64::new(0));
        let g = got.clone();
        thread::spawn_joinable(cpu as u64, move || g.store(mhz(), Ordering::Relaxed)).unwrap().join().unwrap();
        alone.push(got.load(Ordering::Relaxed));
    }
    let go = Arc::new(AtomicBool::new(false));
    let all: Arc<Vec<AtomicU64>> = Arc::new((0..cpus).map(|_| AtomicU64::new(0)).collect());
    let threads: Vec<_> = (0..cpus)
        .map(|cpu| {
            let (go, all) = (go.clone(), all.clone());
            thread::spawn_joinable(cpu as u64, move || {
                while !go.load(Ordering::Acquire) {
                    core::hint::spin_loop();
                }
                all[cpu].store(mhz(), Ordering::Relaxed);
            })
            .unwrap()
        })
        .collect();
    go.store(true, Ordering::Release);
    for t in threads {
        t.join().unwrap();
    }
    let all: Vec<u64> = all.iter().map(|m| m.load(Ordering::Relaxed)).collect();
    for (name, list) in [("alone", &alone), ("all", &all)] {
        let mut sorted = list.clone();
        sorted.sort_unstable();
        println!("BENCH cpu-mhz pass={pass} load={name} min={} median={} max={} each={:?}",
            sorted[0], sorted[sorted.len() / 2], sorted[sorted.len() - 1], list);
    }
}

/// Tenths of a nanosecond as nanoseconds with one decimal.
fn tenths(t: u64) -> alloc::string::String {
    alloc::format!("{}.{}", t / 10, t % 10)
}

pub fn run(b: &Bootstrap, clock_only: bool) -> i32 {
    let pass = b.value("pass").unwrap_or("1");
    clocks(pass);
    if clock_only {
        return 0;
    }
    let mut ok = true;
    for rep in 1..=5 {
        let runs = null_syscall_runs();
        // A run is 20000 calls, so a run's ns / 2000 is tenths of a ns per call.
        println!("BENCH null-syscall pass={pass} rep={rep} median_ns={} min_ns={} max_ns={}",
            tenths(runs[10] / 2_000), tenths(runs[0] / 2_000), tenths(runs[20] / 2_000));
        if sys::cpu_count() > 1 {
            let (good, each) = round_trips();
            ok &= good;
            let at = |q: usize| each[(each.len() - 1) * q / 100];
            println!("BENCH round-trip pass={pass} rep={rep} median_ns={} p10_ns={} p90_ns={} min_ns={} max_ns={} ok={}",
                each[each.len() / 2], at(10), at(90), each[0], each[each.len() - 1], good as u8);
        }
    }
    if ok { 0 } else { 1 }
}
