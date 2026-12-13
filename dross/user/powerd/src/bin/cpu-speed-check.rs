// SPDX-License-Identifier: GPL-2.0-or-later
//! How fast the CPU's speed follows work and input, where the kernel governs it through a window (the VAIO's LongRun,
//! `dross_abi::cpu_performance`): vaio/longrun.conf. It reads the speed with CPU_PERFORMANCE's READ (any program may).
//!
//! 1. LongRun alone, under the whole range leaning to performance and then to economy (with `cpu-performance`; else
//!    the window as found): from idle at the slowest speed, full load (this program reading the speed in a loop) until
//!    the fastest, `%trials` times; then keystroke-sized work (what takes 5 ms at the fastest speed) every 100 ms for
//!    3 s, each burst timed and its speed read after it.
//! 2. powerd's hold (with `activity`, standing in for the window server: "used" as it sends it, at most once a
//!    second): from idle, "used" and then the speed read every 100 us until the fastest, and how long until the window
//!    is let go; full load right after "used"; the keystroke work with "used" as typing would send it.
//! 3. The machine idle for `%idle-s` seconds under each leaning: the kernel's vitals lines inside each span say where
//!    the time went (`at MHz: ...`, kernel/src/platform/pc/cpufreq.rs). With `system` this reads them back from the
//!    log for the summary.
//!
//! Then a summary short enough for the screen and its camera. Exits 0 when every step ran; 1 if the hold never brought
//! the fastest speed within a second, wasn't let go, or a window was refused. Where the kernel doesn't govern the
//! speed (QEMU's CPUs) it says so and exits 0. Bootstrap: `activity` (a channel to powerd), `cpu-performance`,
//! `system` (`@boot-log=system`), all optional; `%trials` (5), `%idle-s` (125).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use dross_abi::{
    Error,
    cpu_performance::{ECONOMY, PERFORMANCE, State},
};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
dross_rt::main!(main);

const MS: u64 = 1_000_000;
const S: u64 = 1_000_000_000;
const LIMIT_NS: u64 = 2 * S;
const KEYSTROKE_NS: u64 = 5 * MS;
const KEYSTROKE_EVERY_NS: u64 = 100 * MS;
const KEYSTROKES: usize = 30;

fn read() -> Option<State> {
    sys::cpu_performance().ok()
}

fn mhz() -> u32 {
    read().map_or(0, |s| s.mhz)
}

/// Milliseconds to two places.
fn ms(ns: u64) -> String {
    let hundredths = ns / 10_000;
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

/// Median, smallest and largest, in ms: `med 1.20 (0.90-3.10)`.
fn spread(mut ns: Vec<u64>) -> String {
    if ns.is_empty() {
        return String::from("none");
    }
    ns.sort_unstable();
    format!("med {} ({}-{})", ms(ns[ns.len() / 2]), ms(ns[0]), ms(ns[ns.len() - 1]))
}

/// Waits (reading every 20 ms) until the speed has been the slowest for 200 ms, at most 10 s. False if it never was.
fn settle(lowest: u32) -> bool {
    let end = sys::clock() + 10 * S;
    let mut run = 0;
    while sys::clock() < end {
        run = if mhz() == lowest { run + 1 } else { 0 };
        if run >= 10 {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Reads the speed from `start` until it is `top`, at most `LIMIT_NS`: in a loop (`busy`: full load) or every 100 us.
/// The time it took, and each change: `367 533@1.20 ... 867@41.00` (ms).
fn climb(start: u64, top: u32, busy: bool) -> (Option<u64>, String) {
    let mut steps = String::new();
    let (mut last, mut changes) = (0, 0);
    loop {
        let now = sys::clock();
        let speed = mhz();
        if speed != last {
            // The first dozen changes: a speed that wavers would fill the screen.
            changes += 1;
            match changes {
                1 => steps.push_str(&format!("{speed}")),
                2..=12 => steps.push_str(&format!(" {speed}@{}", ms(now - start))),
                13 => steps.push_str(" ..."),
                _ => {}
            }
            last = speed;
        }
        if speed == top {
            return (Some(now - start), steps);
        }
        if now - start > LIMIT_NS {
            return (None, steps);
        }
        if !busy {
            thread::sleep(Duration::from_nanos(100_000));
        }
    }
}

static SINK: AtomicU32 = AtomicU32::new(0);

fn work(iterations: u32) {
    let mut x = SINK.load(Ordering::Relaxed) | 1;
    for _ in 0..iterations {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
    }
    SINK.store(x, Ordering::Relaxed);
}

/// Iterations of `work` that take about `KEYSTROKE_NS` at the speed it runs at now (the fastest, under load).
fn calibrate() -> u32 {
    let mut n = 10_000u32;
    loop {
        let t = sys::clock();
        work(n);
        let took = sys::clock() - t;
        if took >= 2 * MS || n >= 1 << 30 {
            return ((n as u64 * KEYSTROKE_NS / took.max(1)) as u32).max(1);
        }
        n *= 2;
    }
}

/// Keystroke-sized work every 100 ms, `KEYSTROKES` times, with "used" before it at most once a second when
/// `activity` is given: each burst's time, and the speeds read after them (`367:28 533:2`).
fn keystrokes(iterations: u32, activity: Option<Handle>) -> (Vec<u64>, String) {
    let mut took = Vec::new();
    let mut speeds: Vec<(u32, u32)> = Vec::new();
    let mut sent = 0;
    let start = sys::clock();
    for n in 0..KEYSTROKES as u64 {
        let due = start + n * KEYSTROKE_EVERY_NS;
        while sys::clock() < due {
            thread::sleep(Duration::from_nanos(due - sys::clock()));
        }
        let t = sys::clock();
        if let Some(channel) = activity.filter(|_| sent == 0 || t - sent >= S) {
            sent = t;
            let _ = sys::channel_write(channel, b"used", &[]);
        }
        work(iterations);
        took.push(sys::clock() - t);
        let speed = mhz();
        match speeds.iter_mut().find(|(m, _)| *m == speed) {
            Some((_, count)) => *count += 1,
            None => speeds.push((speed, 1)),
        }
    }
    speeds.sort_unstable();
    let speeds = speeds.iter().map(|(m, c)| format!("{m}:{c}")).collect::<Vec<_>>().join(" ");
    (took, speeds)
}

fn set(resource: Handle, low: u8, high: u8, performance: bool) -> bool {
    let preference = if performance { PERFORMANCE } else { ECONOMY };
    match sys::set_cpu_performance(resource, low, high, preference) {
        Ok(()) => true,
        Err(error) => {
            println!("cpu-speed-check: window {low}-{high}% refused: {error:?}");
            false
        }
    }
}

/// From the kernel's log, the vitals lines that cover only time inside `from..=to` (seconds of uptime): what each
/// says of the CPU (`cpus busy`, `cpu`, `at MHz`, the changes and the floor, `idle`).
fn vitals_within(system: Handle, from: u64, to: u64) -> Vec<String> {
    let mut found = Vec::new();
    let mut buffer = alloc::vec![0; 4 << 10];
    let mut cursor = 0;
    let mut before = 0u64;
    loop {
        let fault = match sys::log_read_record(system, &mut cursor, &mut buffer) {
            Ok(record) => Ok(String::from(String::from_utf8_lossy(record.text).trim_end())),
            Err(fault) => Err(fault),
        };
        let record = match fault {
            Ok(record) => record,
            // A record longer than the buffer: the cursor stays on it.
            Err(Error::OutOfRange) if buffer.len() < dross_abi::log_record::MAX_RECORD_BYTES => {
                buffer.resize(buffer.len() * 2, 0);
                continue;
            }
            Err(_) => return found,
        };
        let Some(rest) = record.split("vitals: up ").nth(1) else { continue };
        let Some(up) = rest.split(' ').next().and_then(|n| n.parse::<u64>().ok()) else { continue };
        if before >= from && up <= to {
            let kept: Vec<&str> = rest
                .split("; ")
                .filter(|part| ["cpus busy", "cpu ", "at MHz", "floor held", "idle:"].iter().any(|p| part.starts_with(p)) || part.ends_with("changes"))
                .collect();
            found.push(format!("up {before}-{up} s: {}", kept.join("; ")));
        }
        before = up;
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("cpu-speed-check bootstrap");
    let activity = b.handle("activity");
    let resource = b.handle("cpu-performance");
    let system = b.handle("system");
    let trials = b.value_u64("trials").unwrap_or(5).clamp(1, 20);
    let idle_s = b.value_u64("idle-s").unwrap_or(125).clamp(10, 600);
    let found = match sys::cpu_performance() {
        Ok(state) => state,
        Err(Error::NotSupported) => {
            println!("cpu-speed-check: the kernel doesn't govern this CPU's speed (NotSupported): nothing to measure");
            return 0;
        }
        Err(error) => {
            println!("cpu-speed-check: the CPU's speed can't be read: {error:?}");
            return 1;
        }
    };
    let (lowest, top) = (found.lowest_mhz, found.highest_mhz);
    let leaning = |p: bool| if p { "performance" } else { "economy" };
    let mut summary = alloc::vec![format!(
        "{} speeds {lowest}-{top} MHz; window {}-{}% {}; at {} MHz",
        found.levels, found.low, found.high, leaning(found.performance), found.mhz
    )];
    let mut failed: Vec<&str> = Vec::new();
    if lowest == 0 || top == 0 {
        println!("cpu-speed-check: the CPU gives no table of speeds; nothing to compare against");
        return 1;
    }
    let say = |summary: &mut Vec<String>, line: String| {
        println!("cpu-speed-check: {line}");
        summary.push(line);
    };
    // 1. LongRun alone.
    let leanings: Vec<Option<bool>> = if resource.is_some() { alloc::vec![Some(true), Some(false)] } else { alloc::vec![None] };
    let mut iterations = None;
    for &lean in &leanings {
        if let (Some(resource), Some(p)) = (resource, lean) {
            if !set(resource, 0, 100, p) {
                failed.push("a window was refused");
            }
        }
        let name = lean.map_or("as found", leaning);
        let mut times = Vec::new();
        for trial in 0..trials {
            if !settle(lowest) {
                println!("cpu-speed-check: alone, {name}: not at {lowest} MHz within 10 s (at {})", mhz());
            }
            let (took, steps) = climb(sys::clock(), top, true);
            if trial == 0 {
                println!("cpu-speed-check: alone, {name}: full load, ms: {steps}");
            }
            if let Some(took) = took {
                times.push(took);
                if iterations.is_none() {
                    iterations = Some(calibrate());
                }
            }
        }
        say(&mut summary, format!("alone, {name}: full load to {top} in {} ms, {} of {trials}", spread(times.clone()), times.len()));
        // The hold's trials read the speed every 0.1 ms: that load alone, with no input, for comparison.
        settle(lowest);
        let (took, steps) = climb(sys::clock(), top, false);
        let reached = took.map_or(format!("not {top} in {} ms", LIMIT_NS / MS), |t| format!("{top} in {} ms", ms(t)));
        say(&mut summary, format!("alone, {name}: read /0.1 ms, no input: {reached}; {steps}"));
        let Some(n) = iterations else { continue };
        settle(lowest);
        let (took, speeds) = keystrokes(n, None);
        say(&mut summary, format!("alone, {name}: 5 ms work /100 ms took {} ms; at {speeds}", spread(took)));
    }
    // Back to the window powerd found at its start (its record of what is set), before any input.
    if let Some(resource) = resource {
        set(resource, found.low, found.high, found.performance);
    }
    // 2. powerd's hold.
    match activity {
        None => say(&mut summary, String::from("no activity channel: powerd's hold not measured")),
        Some(channel) => {
            let (mut reached, mut held) = (Vec::new(), Vec::new());
            for trial in 0..trials {
                settle(lowest);
                let start = sys::clock();
                let _ = sys::channel_write(channel, b"used", &[]);
                let (took, steps) = climb(start, top, false);
                if trial == 0 {
                    println!("cpu-speed-check: hold, input at idle, ms: {steps}");
                }
                match took {
                    Some(took) if took <= S => reached.push(took),
                    _ => failed.push("the hold didn't bring the fastest speed within 1 s"),
                }
                // Until powerd lets the window go: its low bound back to 0.
                let end = start + powerd::cpu_performance::HOLD_NS + 3 * S;
                loop {
                    let now = sys::clock();
                    if read().is_some_and(|s| s.low == 0) {
                        held.push(now - start);
                        break;
                    }
                    if now > end {
                        failed.push("the hold wasn't let go");
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            say(&mut summary, format!("hold: input at idle to {top} in {} ms, {} of {trials}", spread(reached.clone()), reached.len()));
            say(&mut summary, format!("hold: let go after {} ms", spread(held)));
            let mut loaded = Vec::new();
            for _ in 0..trials {
                settle(lowest);
                let start = sys::clock();
                let _ = sys::channel_write(channel, b"used", &[]);
                if let (Some(took), _) = climb(start, top, true) {
                    loaded.push(took);
                }
            }
            say(&mut summary, format!("hold: input, full load to {top} in {} ms", spread(loaded)));
            if let Some(n) = iterations {
                settle(lowest);
                let (took, speeds) = keystrokes(n, Some(channel));
                say(&mut summary, format!("hold: 5 ms work /100 ms took {} ms; at {speeds}", spread(took)));
            }
        }
    }
    // 3. Idle, under each leaning; the vitals lines inside each span have the residency.
    let mut spans = Vec::new();
    for &lean in &leanings {
        if let (Some(resource), Some(p)) = (resource, lean) {
            set(resource, 0, 100, p);
        }
        let from = sys::clock() / S;
        thread::sleep(Duration::from_secs(idle_s));
        let to = sys::clock() / S;
        println!("cpu-speed-check: idle, {}: up {from}-{to} s", lean.map_or("as found", leaning));
        spans.push((lean, from, to));
    }
    if let Some(resource) = resource {
        set(resource, found.low, found.high, found.performance);
    }
    if let Some(system) = system {
        for &(lean, from, to) in &spans {
            for line in vitals_within(system, from, to) {
                say(&mut summary, format!("idle, {}, {line}", lean.map_or("as found", leaning)));
            }
        }
    }
    println!("---- cpu-speed-check summary ----");
    for line in &summary {
        println!("{line}");
    }
    failed.dedup();
    if failed.is_empty() {
        println!("cpu-speed-check: passed");
        0
    } else {
        println!("cpu-speed-check: failed: {}", failed.join("; "));
        1
    }
}
