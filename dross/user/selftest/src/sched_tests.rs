//! Wakes and kills on one CPU while another thread there spins in user mode: the woken or killed thread must run, or
//! end, before that spinner is back in user mode, not at the CPU's next interrupt. Each test counts the spinner's
//! loops in that window, which doesn't depend on how fast the host runs the guest. Shared with rv-smoke (RV64 and
//! AArch64).
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::{sys, thread};

/// What a lost wake or kill waits for at most: some timer on that CPU (a slice's end or the waiter's deadline).
const DEADLINE_MS: u64 = 1000;

/// Lets the caller block first, so on one CPU it isn't waiting to run beside the test.
fn settle() {
    settle_for(5);
}

fn settle_for(ms: u64) {
    let n = sys::notify_create().unwrap();
    let _ = sys::notify_wait(n, sys::after_ms(ms));
    sys::close(n).unwrap();
}

/// Spins in user mode, with no system call to enter the kernel, until `stop`, counting loops once `after` is set.
/// The thread that sets `stop` runs by its deadline even when a wake is lost; the bound only ends a broken test.
fn spin(stop: &AtomicBool, after: &AtomicBool, count: &AtomicU64) {
    for _ in 0..1u64 << 34 {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if after.load(Ordering::Relaxed) {
            count.fetch_add(1, Ordering::Relaxed);
        }
        core::hint::spin_loop();
    }
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    after: AtomicBool,
    count: AtomicU64,
}

/// A waits on `cpu` for B to exit while C spins there. B's exit is published on the switch to C, which wakes A on its
/// own CPU. Returns C's loops between B's exit and A running again, over 4 rounds (0 when the wake is taken).
///
/// The window is marked by the kernel, not by A or B in user mode, where a slice ending could stop either at the
/// wrong moment: it opens when the kernel clears B's exit word, past which B never returns to user mode, and closes
/// when A, back on the CPU, has the kernel copy out B's exit event.
pub fn join_wake(cpu: u64) -> u64 {
    use core::sync::atomic::AtomicU32;
    use dross_rt::abi::sys as n;
    #[derive(Default)]
    struct Join {
        exit_word: AtomicU32,
        event: [AtomicU64; 3],
        stop: AtomicBool,
        count: AtomicU64,
    }
    let mut total = 0u64;
    for _ in 0..4 {
        let loops = Arc::new(AtomicU64::new(u64::MAX));
        let l = loops.clone();
        let a = thread::spawn(cpu, move || {
            settle();
            let join = Arc::new(Join::default());
            join.exit_word.store(1, Ordering::Relaxed);
            let j = join.clone();
            let c = thread::spawn(cpu, move || {
                while !j.stop.load(Ordering::Relaxed) {
                    if j.exit_word.load(Ordering::Relaxed) == 0 && j.event[1].load(Ordering::Relaxed) == 0 {
                        j.count.fetch_add(1, Ordering::Relaxed);
                    }
                    core::hint::spin_loop();
                }
            })
            .unwrap();
            // B sleeps rather than spinning, so it can't run out its time and exit before A waits for it. 50 ms is
            // well past the slice C started when A blocked.
            let b = thread::spawn(cpu, || settle_for(50)).unwrap();
            sys::raw(n::THREAD_SETTINGS, [b.0 as u64, 1, &join.exit_word as *const _ as u64, 0, 0, 0]).unwrap();
            let queue = sys::event_queue_create(1).unwrap();
            sys::object_subscribe(queue, b, dross_abi::event::EXITED, 1).unwrap();
            let waited = sys::raw(n::EVENT_QUEUE_WAIT, [queue.0 as u64, join.event.as_ptr() as u64, sys::after_ms(DEADLINE_MS), 0, 0, 0]);
            join.stop.store(true, Ordering::Relaxed);
            if waited.is_ok() {
                l.store(join.count.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            sys::thread_wait(b, sys::after_ms(5000)).unwrap();
            sys::thread_wait(c, sys::after_ms(5000)).unwrap();
            for h in [b, c, queue] {
                sys::close(h).unwrap();
            }
        })
        .unwrap();
        sys::thread_wait(a, sys::after_ms(10_000)).unwrap();
        sys::close(a).unwrap();
        total = total.saturating_add(loops.load(Ordering::Relaxed));
    }
    total
}

/// K waits on `cpu` for T's message. Sending it wakes K, which takes the CPU before T's system call returns; K kills T
/// there. Returns T's loops in user mode after the kill, over 4 rounds (0 when the kill is seen).
pub fn kill_preempted(cpu: u64) -> u64 {
    let mut total = 0u64;
    for _ in 0..4 {
        let loops = Arc::new(AtomicU64::new(u64::MAX));
        let l = loops.clone();
        let k = thread::spawn(cpu, move || {
            settle();
            let (mine, theirs) = sys::channel_create().unwrap();
            let sleep = sys::notify_create().unwrap();
            let shared = Arc::new(Shared::default());
            let st = shared.clone();
            let t = thread::spawn(cpu, move || {
                // K is waiting by the time this sleep ends.
                let _ = sys::notify_wait(sleep, sys::after_ms(20));
                sys::channel_write(theirs, b"x", &[]).unwrap();
                spin(&st.stop, &st.after, &st.count);
            })
            .unwrap();
            sys::channel_read(mine, &mut [0], &mut [], sys::after_ms(DEADLINE_MS)).unwrap();
            // After the kill: were K stopped between the two, T must not have spun meanwhile either.
            sys::thread_terminate(t).unwrap();
            shared.after.store(true, Ordering::Release);
            let ended = sys::thread_wait(t, sys::after_ms(DEADLINE_MS));
            if ended.is_ok() {
                l.store(shared.count.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            shared.stop.store(true, Ordering::Relaxed);
            sys::thread_wait(t, sys::after_ms(5000)).unwrap();
            for h in [t, mine, theirs, sleep] {
                sys::close(h).unwrap();
            }
        })
        .unwrap();
        sys::thread_wait(k, sys::after_ms(10_000)).unwrap();
        sys::close(k).unwrap();
        total = total.saturating_add(loops.load(Ordering::Relaxed));
    }
    total
}

/// From CPU `from`, start T on an idle `cpu` and kill it at once, often before it first runs there. Returns the worst
/// delay until T ended, in ns: u64::MAX if one did not end within `DEADLINE_MS`.
pub fn kill_new(cpu: u64, from: u64) -> u64 {
    let delay = Arc::new(AtomicU64::new(0));
    let d = delay.clone();
    let k = thread::spawn(from, move || {
        for _ in 0..16 {
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let t = thread::spawn(cpu, move || spin(&s, &AtomicBool::new(false), &AtomicU64::new(0))).unwrap();
            let killed = sys::clock();
            sys::thread_terminate(t).unwrap();
            let ended = sys::thread_wait(t, sys::after_ms(DEADLINE_MS));
            let took = if ended.is_ok() { sys::clock().saturating_sub(killed) } else { u64::MAX };
            d.fetch_max(took, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
            sys::thread_wait(t, sys::after_ms(5000)).unwrap();
            sys::close(t).unwrap();
        }
    })
    .unwrap();
    sys::thread_wait(k, sys::after_ms(60_000)).unwrap();
    sys::close(k).unwrap();
    delay.load(Ordering::Relaxed)
}

/// A thread spinning alone in user mode on `cpu` reads through FS while a thread on `from` points FS at another
/// word. Returns the delay until it sees the new word, u64::MAX if not within `DEADLINE_MS`: nothing else enters the
/// kernel there.
#[cfg(target_arch = "x86_64")]
pub fn tls_running(cpu: u64, from: u64) -> u64 {
    use core::sync::atomic::AtomicU32;
    static WORDS: [u64; 2] = [1, 2];
    let handle = Arc::new(AtomicU32::new(0));
    let ready = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let delay = Arc::new(AtomicU64::new(u64::MAX));
    let (h, r, s, st, d) = (handle.clone(), ready.clone(), seen.clone(), stop.clone(), delay.clone());
    let k = thread::spawn(from, move || {
        let (h2, r2, s2, st2) = (h.clone(), r.clone(), s.clone(), st.clone());
        let t = thread::spawn(cpu, move || {
            while h2.load(Ordering::Acquire) == 0 {
                core::hint::spin_loop();
            }
            let me = h2.load(Ordering::Acquire) as u64;
            sys::raw(dross_rt::abi::sys::THREAD_SETTINGS, [me, 0, &WORDS[0] as *const u64 as u64, 0, 0, 0]).unwrap();
            r2.store(true, Ordering::Release);
            loop {
                let word: u64;
                // SAFETY: FS points at one of WORDS.
                unsafe { core::arch::asm!("mov {}, qword ptr fs:[0]", out(reg) word) };
                if word == 2 {
                    s2.store(sys::clock(), Ordering::Release);
                    return;
                }
                if st2.load(Ordering::Relaxed) {
                    return;
                }
                core::hint::spin_loop();
            }
        })
        .unwrap();
        h.store(t.0, Ordering::Release);
        while !r.load(Ordering::Acquire) {
            sys::yield_now();
        }
        let set = sys::clock();
        sys::raw(dross_rt::abi::sys::THREAD_SETTINGS, [t.0 as u64, 0, &WORDS[1] as *const u64 as u64, 0, 0, 0]).unwrap();
        let end = sys::after_ms(DEADLINE_MS);
        while s.load(Ordering::Acquire) == 0 && sys::clock() < end {
            sys::yield_now();
        }
        let at = s.load(Ordering::Acquire);
        if at != 0 {
            d.store(at.saturating_sub(set), Ordering::Relaxed);
        }
        st.store(true, Ordering::Relaxed);
        sys::thread_wait(t, sys::after_ms(5000)).unwrap();
        sys::close(t).unwrap();
    })
    .unwrap();
    sys::thread_wait(k, sys::after_ms(10_000)).unwrap();
    sys::close(k).unwrap();
    delay.load(Ordering::Relaxed)
}

/// Audit builds only: an NMI taken while a thread spins in user mode on `cpu` must leave it running. None when the
/// kernel has no audit NMI, or no NMI found the thread in user mode in 50 tries.
#[cfg(target_arch = "x86_64")]
pub fn nmi_in_user_mode(cpu: u64, from: u64) -> Option<bool> {
    let result = Arc::new(AtomicU64::new(u64::MAX));
    let r = result.clone();
    let k = thread::spawn(from, move || {
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicU64::new(0));
        let (s, c) = (stop.clone(), count.clone());
        let t = thread::spawn(cpu, move || {
            while !s.load(Ordering::Relaxed) {
                c.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap();
        while count.load(Ordering::Relaxed) == 0 {
            sys::yield_now();
        }
        let mut outcome = None;
        for _ in 0..50 {
            match sys::raw(dross_rt::abi::sys::THREAD_SETTINGS, [t.0 as u64, 2, 0, 0, 0, 0]) {
                Ok(2) => {
                    outcome = Some(());
                    break;
                }
                Ok(_) => sys::yield_now(),
                Err(_) => break,
            }
        }
        if outcome.is_some() {
            let before = count.load(Ordering::Relaxed);
            let end = sys::after_ms(20);
            while sys::clock() < end {
                sys::yield_now();
            }
            let running = count.load(Ordering::Relaxed) > before
                && sys::thread_wait(t, 0) == Err(dross_rt::Error::TimedOut);
            r.store(running as u64, Ordering::Relaxed);
        }
        stop.store(true, Ordering::Relaxed);
        let _ = sys::thread_wait(t, sys::after_ms(5000));
        sys::close(t).unwrap();
    })
    .unwrap();
    sys::thread_wait(k, sys::after_ms(10_000)).unwrap();
    sys::close(k).unwrap();
    match result.load(Ordering::Relaxed) {
        u64::MAX => None,
        v => Some(v == 1),
    }
}

/// Moving a parked native thread carries its finite wait to the new CPU. Also checks that a read-only capability
/// can inspect but cannot change affinity. The waiter must finish by its deadline without an explicit wake.
pub fn affinity_timer() -> bool {
    use dross_rt::{abi::{rights, Error}, Handle};
    let started = Arc::new(AtomicBool::new(false));
    let ready = started.clone();
    let mut waiter = thread::spawn_joinable(0, move || {
        ready.store(true, Ordering::Release);
        settle_for(300);
    }).unwrap();
    let until = sys::after_ms(1000);
    while !started.load(Ordering::Acquire) && sys::clock() < until { sys::yield_now(); }
    settle_for(10);
    let handle = waiter.as_handle();
    let cpu = sys::cpu_count() - 1;
    let mask = 1u64 << cpu;
    let readonly: Handle = sys::dup(handle, rights::READ).unwrap();
    let ok = sys::thread_affinity(readonly) == Ok(1)
        && sys::thread_set_affinity(readonly, mask) == Err(Error::AccessDenied)
        && sys::thread_set_affinity(handle, 0) == Err(Error::InvalidArgs)
        && sys::thread_set_affinity(handle, mask).is_ok()
        && sys::thread_affinity(readonly) == Ok(mask);
    let mut info = [0u64; 6];
    let moved = sys::raw(dross_rt::abi::sys::THREAD_INFO, [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0]).is_ok() && info[1] == cpu as u64;
    sys::close(readonly).unwrap();
    let ended = waiter.wait_until(until).is_ok();
    if !ended { let _ = sys::thread_terminate(handle); let _ = waiter.join(); }
    ok && moved && ended
}
