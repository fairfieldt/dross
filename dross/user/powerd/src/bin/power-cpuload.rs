// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed CPU work for frequency measurements: one thread per CPU (%cpus,
//! default 8) takes %chunks chunks (default 1600) of integer work from a shared
//! counter, then logs the time and each CPU's share and exits 0. Every 10 s it
//! logs the chunks done so far, so throughput over a long run shows throttling.
#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

const ITERATIONS: u64 = 50_000_000;
static NEXT: AtomicU64 = AtomicU64::new(0);
static DONE: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static SINK: AtomicU64 = AtomicU64::new(0);

fn work(seed: u64) -> u64 {
    let mut x = seed | 1;
    for _ in 0..ITERATIONS {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    x
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("cpuload bootstrap");
    let cpus = b.value_u64("cpus").unwrap_or(8).clamp(1, 16);
    let chunks = b.value_u64("chunks").unwrap_or(1600);
    let started = sys::clock();
    let threads: alloc::vec::Vec<_> = (0..cpus)
        .map(|cpu| {
            dross_rt::thread::spawn_joinable(cpu, move || {
                while NEXT.fetch_add(1, Ordering::Relaxed) < chunks {
                    SINK.fetch_xor(work(cpu * 7919 + 1), Ordering::Relaxed);
                    DONE[cpu as usize].fetch_add(1, Ordering::Relaxed);
                }
            })
            .expect("cpuload thread")
        })
        .collect();
    let mut reported = (started, 0);
    while NEXT.load(Ordering::Relaxed) < chunks {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(500));
        let now = sys::clock();
        if now - reported.0 >= 10_000_000_000 {
            let done: u64 = DONE.iter().map(|d| d.load(Ordering::Relaxed)).sum();
            println!("cpuload: {} s, {done} chunks, {} per 10 s", (now - started) / 1_000_000_000, done - reported.1);
            reported = (now, done);
        }
    }
    for thread in threads {
        thread.join().expect("cpuload join");
    }
    let ms = (sys::clock() - started) / 1_000_000;
    let shares: alloc::vec::Vec<u64> = DONE[..cpus as usize].iter().map(|d| d.load(Ordering::Relaxed)).collect();
    println!("cpuload: {chunks} chunks in {ms} ms, per CPU {shares:?} ({:x})", SINK.load(Ordering::Relaxed));
    0
}
