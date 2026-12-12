//! Lockup reports and periodic vitals: what the log says while a machine stops making progress, before anything
//! resets it.
//!
//! The kernel takes interrupts only at its safe points: returning to user mode, the end of an interrupt, a preemption
//! window and the idle loop. Each of those records a beat for its CPU (`beat`). A CPU that runs on without one, and
//! isn't halted, is either busy in user mode with no timer due (an interrupt would end that) or stuck in the kernel
//! with interrupts off. Once a second some CPU's timer interrupt looks at the others (`check`): one without a beat for
//! `PROBE_NS` gets a reschedule interrupt; still none `REPORT_NS` later, it is stuck, and the log says which thread it
//! runs and where every blocked thread waits (`sched::dump_blocked`). After `SCREEN_NS` the report also goes on the
//! screen, which a frozen desktop no longer updates. When the CPU comes back it says so.
//!
//! The vitals line, once a minute, is the trend before a freeze: free memory, kernel heap, threads and each CPU's busy
//! share since the last line. Everything here reads counters or tries a lock once: a check never waits on the CPU it
//! is reporting.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::cpu::MAX_CPUS;
use crate::time;

const PROBE_NS: u64 = 2_000_000_000;
const REPORT_NS: u64 = 3_000_000_000;
const SCREEN_NS: u64 = 30_000_000_000;
const CHECK_NS: u64 = 1_000_000_000;
const IDLE_CHECK_NS: u64 = 4_000_000_000;
const VITALS_NS: u64 = 60_000_000_000;

/// Platform ticks at each CPU's last safe point (0: none yet).
static BEAT: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// When the reschedule probe went to a CPU without a beat (0: none outstanding).
static PROBED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// The beat a CPU reported stuck was last seen at (0: not stuck).
static STUCK: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static SHOWN: [AtomicBool; MAX_CPUS] = [const { AtomicBool::new(false) }; MAX_CPUS];
static NEXT_CHECK: AtomicU64 = AtomicU64::new(0);
static NEXT_VITALS: AtomicU64 = AtomicU64::new(0);
/// Vitals period, shortened by the lockup test.
static VITALS_EVERY: AtomicU64 = AtomicU64::new(VITALS_NS);
/// Busy ticks per CPU at the last vitals line.
static BUSY: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static BUSY_AT: AtomicU64 = AtomicU64::new(0);

/// This CPU reached a safe point.
#[inline]
pub fn beat() {
    let i = crate::cpu::index() as usize;
    BEAT[i].store(crate::platform::ticks(), Ordering::Relaxed);
    if STUCK[i].load(Ordering::Relaxed) != 0 {
        recovered(i);
    }
}

#[cold]
fn recovered(i: usize) {
    let since = STUCK[i].swap(0, Ordering::AcqRel);
    if since != 0 {
        SHOWN[i].store(false, Ordering::Relaxed);
        crate::report!("lockup: cpu{i} reached a safe point again after {:.0} ms without one", time::ms_since(since));
    }
}

fn age_ns(now: u64, then: u64) -> u64 {
    time::ticks_to_ns(now.saturating_sub(then))
}

/// For a CPU about to halt (`sched::idle`), given the halted CPUs: when to wake for the next check, if it should. The
/// lowest-numbered halted CPU does: at the next check while another CPU runs, and `IDLE_CHECK_NS` after the last one
/// while all are halted, since a CPU that wakes and gets stuck wakes no other (as Linux's soft-lockup timer, which
/// wakes idle CPUs every 4 s).
pub fn idle_due(halted: u64, me: u32) -> Option<u64> {
    let online = crate::smp::online().min(64);
    let all = if online == 64 { u64::MAX } else { (1u64 << online) - 1 };
    let halted = (halted | 1 << me) & all;
    let later = if halted == all { time::ns_to_ticks(IDLE_CHECK_NS - CHECK_NS) } else { 0 };
    let check = (halted.trailing_zeros() == me)
        .then(|| (NEXT_CHECK.load(Ordering::Relaxed) + later).max(crate::platform::ticks() + 1));
    #[cfg(feature = "audit-test")]
    if LOCKUP_TEST.load(Ordering::Acquire) && me + 1 == online {
        let at = time::ticks_at_ns(LOCKUP_TEST_AT_NS);
        return Some(check.map_or(at, |check| check.min(at)));
    }
    check
}

/// From a timer interrupt, on any CPU: at most once a second, looks at the others.
pub fn check() {
    let now = crate::platform::ticks();
    let next = NEXT_CHECK.load(Ordering::Relaxed);
    if now < next
        || NEXT_CHECK
            .compare_exchange(next, now + time::ns_to_ticks(CHECK_NS), Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let me = crate::cpu::index() as usize;
    BEAT[me].store(now, Ordering::Relaxed);
    if crate::pm::cpus_parked() {
        // Parked for a sleep state, interrupts off on purpose. After the wake each CPU gets a fresh probe.
        for probed in &PROBED {
            probed.store(0, Ordering::Relaxed);
        }
        return;
    }
    for i in 0..(crate::smp::online() as usize).min(MAX_CPUS) {
        let beat = BEAT[i].load(Ordering::Relaxed);
        if i == me || beat == 0 {
            continue;
        }
        if crate::sched::halted(i) {
            PROBED[i].store(0, Ordering::Relaxed);
            continue;
        }
        let age = age_ns(now, beat);
        if age < PROBE_NS {
            continue;
        }
        let probed = PROBED[i].load(Ordering::Relaxed);
        if probed == 0 || probed < beat {
            // An interrupt ends a stretch in user mode at once; only a CPU with interrupts off leaves it waiting.
            PROBED[i].store(now, Ordering::Relaxed);
            crate::platform::ipi::reschedule(i as u32);
            continue;
        }
        if age_ns(now, probed) < REPORT_NS {
            continue;
        }
        if STUCK[i].compare_exchange(0, beat, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            crate::report!(
                "lockup: cpu{i} has had no safe point for {} ms and took no interrupt in the {} ms since one was sent",
                age / 1_000_000,
                age_ns(now, probed) / 1_000_000
            );
            crate::sched::describe_cpu(i, &mut |line| crate::report!("lockup: cpu{i} {line}"));
            crate::sched::dump_blocked();
        } else if age >= SCREEN_NS && !SHOWN[i].swap(true, Ordering::Relaxed) {
            // A frozen desktop draws nothing more: put it where it can be read.
            crate::log::emergency(format_args!("lockup: cpu{i} has had no safe point for {} s", age / 1_000_000_000));
            crate::sched::describe_cpu(i, &mut |line| crate::log::emergency(format_args!("lockup: cpu{i} {line}")));
        }
    }
    vitals(now);
}

fn vitals(now: u64) {
    let next = NEXT_VITALS.load(Ordering::Relaxed);
    let every = time::ns_to_ticks(VITALS_EVERY.load(Ordering::Relaxed));
    if next == 0 {
        NEXT_VITALS.store(now + every, Ordering::Relaxed);
        BUSY_AT.store(now, Ordering::Relaxed);
        return;
    }
    if now < next {
        return;
    }
    NEXT_VITALS.store(now + every, Ordering::Relaxed);
    let elapsed = now.saturating_sub(BUSY_AT.swap(now, Ordering::Relaxed)).max(1);
    let mut busy = alloc::string::String::new();
    for i in 0..(crate::smp::online() as usize).min(MAX_CPUS) {
        let total = crate::sched::busy_ticks(i);
        let ran = total.saturating_sub(BUSY[i].swap(total, Ordering::Relaxed));
        let _ = core::fmt::write(&mut busy, format_args!(" {}%", (ran * 100 / elapsed).min(100)));
    }
    let mib = |bytes: u64| bytes >> 20;
    let free = crate::mem::try_free_bytes().map_or(alloc::string::String::from("?"), |b| alloc::format!("{}", mib(b)));
    let heap = crate::heap::try_stats()
        .map_or(alloc::string::String::from("?"), |(committed, used)| alloc::format!("{}/{}", mib(used), mib(committed)));
    let mut platform = alloc::string::String::new();
    crate::platform::vitals(&mut platform, now);
    crate::report!(
        "vitals: up {} s; free memory {free} MiB; kernel heap {heap} MiB used/committed; {} threads; cpus busy{busy}{platform}",
        time::now_ns() / 1_000_000_000,
        crate::sched::thread_count()
    );
    crate::memory::reclaim::vitals(&mut |line| crate::report!("{line}"));
}

/// Audit only (`dross.lockup-test`): the last CPU stops taking interrupts for `LOCKUP_TEST_NS`, once, after
/// `LOCKUP_TEST_AT_NS` of uptime; vitals come every 5 s.
#[cfg(feature = "audit-test")]
static LOCKUP_TEST: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "audit-test")]
const LOCKUP_TEST_AT_NS: u64 = 10_000_000_000;
#[cfg(feature = "audit-test")]
const LOCKUP_TEST_NS: u64 = 8_000_000_000;

#[cfg(feature = "audit-test")]
pub fn arm_lockup_test() {
    crate::report!("lockup test: armed");
    VITALS_EVERY.store(5_000_000_000, Ordering::Relaxed);
    LOCKUP_TEST.store(true, Ordering::Release);
}

/// From the idle loop, where interrupts are off.
#[cfg(feature = "audit-test")]
pub fn lockup_test_point() {
    let last = crate::smp::online().saturating_sub(1);
    if !LOCKUP_TEST.load(Ordering::Acquire) || last == 0 || crate::cpu::index() != last
        || time::now_ns() < LOCKUP_TEST_AT_NS || !LOCKUP_TEST.swap(false, Ordering::AcqRel)
    {
        return;
    }
    crate::report!("lockup test: cpu{last} spinning with interrupts off");
    let end = time::now_ns() + LOCKUP_TEST_NS;
    while time::now_ns() < end {
        core::hint::spin_loop();
    }
    crate::report!("lockup test: cpu{last} done spinning");
}
