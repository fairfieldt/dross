//! Wakes and kills on one CPU while another thread there spins in user mode: the woken or killed thread must not
//! wait for that CPU's next interrupt, which may be a distant deadline. Shared with rv-smoke (RV64 and AArch64).
//! Each function returns the worst delay seen in ns, or u64::MAX if it never happened.
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::{sys, thread};

/// Far above a switch, and half the 10 ms slice: a timer armed while the threads shared the CPU usually ends a lost
/// wake at the end of that slice, before `DEADLINE_MS`.
pub const BOUND_NS: u64 = 5_000_000;
const DEADLINE_MS: u64 = 1000;

/// Spins in user mode, with no system call to enter the kernel, until `stop`. The thread that sets it runs by its
/// deadline even when a wake is lost; the count only bounds a broken test.
/// Lets the caller block first, so on one CPU it isn't waiting to run beside the test.
fn settle() {
    let n = sys::notify_create().unwrap();
    let _ = sys::notify_wait(n, sys::after_ms(5));
    sys::close(n).unwrap();
}

fn spin(stop: &AtomicBool) {
    for _ in 0..1u64 << 34 {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        core::hint::spin_loop();
    }
}

/// A joins B on `cpu` while C spins there. B's exit is published on the switch to C, which wakes A on its own CPU.
pub fn join_wake(cpu: u64) -> u64 {
    let mut worst = 0;
    for _ in 0..4 {
        let delay = Arc::new(AtomicU64::new(u64::MAX));
        let d = delay.clone();
        let a = thread::spawn(cpu, move || {
            settle();
            let stop = Arc::new(AtomicBool::new(false));
            let exited = Arc::new(AtomicU64::new(0));
            let s = stop.clone();
            let c = thread::spawn(cpu, move || spin(&s)).unwrap();
            let e = exited.clone();
            let b = thread::spawn(cpu, move || {
                let end = sys::after_ms(20);
                while sys::clock() < end {
                    core::hint::spin_loop();
                }
                e.store(sys::clock(), Ordering::Release);
            })
            .unwrap();
            let joined = sys::thread_wait(b, sys::after_ms(DEADLINE_MS));
            let now = sys::clock();
            stop.store(true, Ordering::Relaxed);
            if joined.is_ok() {
                d.store(now.saturating_sub(exited.load(Ordering::Acquire)), Ordering::Relaxed);
            }
            sys::thread_wait(b, sys::after_ms(5000)).unwrap();
            sys::thread_wait(c, sys::after_ms(5000)).unwrap();
            sys::close(b).unwrap();
            sys::close(c).unwrap();
        })
        .unwrap();
        sys::thread_wait(a, sys::after_ms(10_000)).unwrap();
        sys::close(a).unwrap();
        worst = worst.max(delay.load(Ordering::Relaxed));
    }
    worst
}

/// K waits on `cpu` for T's message. Sending it wakes K, which takes the CPU before T's system call returns; K kills T
/// there and waits for it to end while T would spin.
pub fn kill_preempted(cpu: u64) -> u64 {
    let mut worst = 0;
    for _ in 0..4 {
        let delay = Arc::new(AtomicU64::new(u64::MAX));
        let d = delay.clone();
        let k = thread::spawn(cpu, move || {
            settle();
            let (mine, theirs) = sys::channel_create().unwrap();
            let sleep = sys::notify_create().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let t = thread::spawn(cpu, move || {
                // K is waiting by the time this sleep ends.
                let _ = sys::notify_wait(sleep, sys::after_ms(20));
                sys::channel_write(theirs, b"x", &[]).unwrap();
                spin(&s);
            })
            .unwrap();
            sys::channel_read(mine, &mut [0], &mut [], sys::after_ms(DEADLINE_MS)).unwrap();
            let killed = sys::clock();
            sys::thread_terminate(t).unwrap();
            let ended = sys::thread_wait(t, sys::after_ms(DEADLINE_MS));
            if ended.is_ok() {
                d.store(sys::clock().saturating_sub(killed), Ordering::Relaxed);
            }
            stop.store(true, Ordering::Relaxed);
            sys::thread_wait(t, sys::after_ms(5000)).unwrap();
            for h in [t, mine, theirs, sleep] {
                sys::close(h).unwrap();
            }
        })
        .unwrap();
        sys::thread_wait(k, sys::after_ms(10_000)).unwrap();
        sys::close(k).unwrap();
        worst = worst.max(delay.load(Ordering::Relaxed));
    }
    worst
}

/// From CPU `from`, start T on an idle `cpu` and kill it at once, often before it first runs there.
pub fn kill_new(cpu: u64, from: u64) -> u64 {
    let delay = Arc::new(AtomicU64::new(0));
    let d = delay.clone();
    let k = thread::spawn(from, move || {
        for _ in 0..16 {
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let t = thread::spawn(cpu, move || spin(&s)).unwrap();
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
/// word. Returns the delay until it sees the new word.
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
