//! Signals: handlers, masks, alternate stacks, thread-directed signals and the real-time alarm. A thread has its own
//! mask, pending set and alternate stack. A signal to the process goes to the first thread if that thread doesn't
//! block it, else to any that doesn't, so that a program's handlers run on its main thread as they do on Linux.
//!
//! Register frames stay private to the supervisor, so a program cannot forge them. `SA_SIGINFO` handlers get a siginfo and a ucontext on
//! their stack that describe the interruption; changing the ucontext doesn't change what is resumed.
use super::*;
use crate::timer::Timer;
#[derive(Clone)]
pub struct Saved {
    regs: [u64; 22],
    mask: u64,
    fpu: Arc<crate::control::Execution>,
    tls: u64,
}

const SA_SIGINFO: u64 = 4;
const SA_ONSTACK: u64 = 0x0800_0000;
const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
const SS_ONSTACK: u32 = 1;
const SS_DISABLE: u32 = 2;
const MINSIGSTKSZ: u64 = 2048;
const SI_USER: i32 = 0;
const SI_TKILL: i32 = -6;
const SIGKILL: u32 = 9;
const SIGALRM: u32 = 14;
const SIGCONT: u32 = 18;
const UNMASKABLE: u64 = (1 << 8) | (1 << 18);
const SIGINFO_BYTES: usize = 128;
const UCONTEXT_BYTES: usize = 936;
const MAX_NESTED: usize = 8;

/// One thread's part of signal handling.
pub struct ThreadSignals {
    pub mask: u64,
    pending: u64,
    alt_sp: u64,
    alt_size: u64,
    alt_flags: u32,
    /// The mask to go back to once a wait with its own mask is over, after any handler it let through.
    restore_mask: Option<u64>,
    saved: Vec<Saved>,
}
impl ThreadSignals {
    pub const fn new(mask: u64) -> Self {
        Self {
            mask,
            pending: 0,
            alt_sp: 0,
            alt_size: 0,
            alt_flags: SS_DISABLE,
            restore_mask: None,
            saved: Vec::new(),
        }
    }
    /// A forked child's copy: what a thread keeps across fork but a new thread doesn't get.
    pub fn fork_from(&mut self, parent: &ThreadSignals) {
        self.alt_sp = parent.alt_sp;
        self.alt_size = parent.alt_size;
        self.alt_flags = parent.alt_flags;
        self.saved = parent.saved.clone();
    }
    /// A new program starts with none of this, keeping its mask and pending signals.
    pub fn exec(&mut self) {
        self.alt_sp = 0;
        self.alt_size = 0;
        self.alt_flags = SS_DISABLE;
        self.saved.clear();
    }
}

/// `ITIMER_REAL`: when it fires and how often after that.
pub struct Alarm {
    timer: Option<Arc<Timer>>,
    deadline_ns: u64,
    interval_ns: u64,
}
impl Alarm {
    pub const fn new() -> Self {
        Self {
            timer: None,
            deadline_ns: 0,
            interval_ns: 0,
        }
    }
}

/// Sets the alarm, giving back how long the old one had left and its interval.
fn set_alarm(p: &Arc<Process>, value_ns: u64, interval_ns: u64) -> Result<(u64, u64), Errno> {
    let mut alarm = state(p).alarm.lock();
    let now = time::now_ns();
    let old = (
        if alarm.deadline_ns == 0 {
            0
        } else {
            alarm.deadline_ns.saturating_sub(now).max(1)
        },
        alarm.interval_ns,
    );
    if value_ns == 0 {
        alarm.deadline_ns = 0;
        alarm.interval_ns = 0;
        if let Some(timer) = &alarm.timer {
            let _ = timer.cancel();
        }
        return Ok(old);
    }
    if alarm.timer.is_none() {
        let timer = Timer::new().map_err(|_| ENOMEM)?;
        let owner = Arc::downgrade(p);
        timer.on_expire(Arc::new(move || {
            if let Some(p) = owner.upgrade() {
                alarm_fired(&p);
            }
        }));
        alarm.timer = Some(timer);
    }
    alarm.deadline_ns = now.saturating_add(value_ns);
    alarm.interval_ns = interval_ns;
    alarm
        .timer
        .as_ref()
        .unwrap()
        .arm(alarm.deadline_ns)
        .map_err(|_| ENOMEM)?;
    Ok(old)
}

fn alarm_fired(p: &Arc<Process>) {
    {
        let mut alarm = state(p).alarm.lock();
        // A queued event may have been superseded by cancellation or a new arm.
        if alarm.deadline_ns == 0 || time::now_ns() < alarm.deadline_ns { return; }
        if alarm.interval_ns == 0 {
            alarm.deadline_ns = 0;
        } else {
            // From when it was due, and not again for a time already past.
            alarm.deadline_ns = alarm
                .deadline_ns
                .saturating_add(alarm.interval_ns)
                .max(time::now_ns());
            if let Some(timer) = &alarm.timer {
                let _ = timer.arm(alarm.deadline_ns);
            }
        }
    }
    send(p, SIGALRM);
}

/// A process's alarm doesn't outlive it.
pub fn stop_alarm(p: &Process) {
    let mut alarm = state(p).alarm.lock();
    alarm.deadline_ns = 0;
    alarm.interval_ns = 0;
    alarm.timer = None;
}

fn ignored(action: &[u64; 4], sig: u32) -> bool {
    action[0] == 1 || action[0] == 0 && matches!(sig, 17 | 23 | 28)
}

/// Sends a signal to the process. What it does on arrival depends on who takes it.
pub fn send(p: &Arc<Process>, sig: u32) {
    let action = linux(p).sigactions.lock()[sig as usize - 1];
    // SIGCONT resumes a stopped process even when blocked or ignored.
    if sig == SIGCONT {
        state(p).stopped.update(|v| *v = false);
        state(p).wait_event.store(0xffff, Ordering::Release);
    }
    if ignored(&action, sig) {
        return;
    }
    if sig == SIGKILL {
        state(p).term_signal.store(sig, Ordering::Relaxed);
        p.kill(128 + sig as i64);
        return;
    }
    state(p)
        .pending
        .fetch_or(1u64 << (sig - 1), Ordering::AcqRel);
    p.wake_threads();
}

/// Sends a signal to one thread, as `tkill` does.
pub fn send_thread(p: &Arc<Process>, thread: &Arc<Thread>, sig: u32) {
    let action = linux(p).sigactions.lock()[sig as usize - 1];
    if sig == SIGCONT {
        state(p).stopped.update(|v| *v = false);
        state(p).wait_event.store(0xffff, Ordering::Release);
    }
    if ignored(&action, sig) {
        return;
    }
    if sig == SIGKILL {
        state(p).term_signal.store(sig, Ordering::Relaxed);
        p.kill(128 + sig as i64);
        return;
    }
    thread.linux_signals.lock().pending |= 1u64 << (sig - 1);
    sched::wake(thread);
    sched::kick(thread);
}

/// Which signals this thread would take now. A process-wide one waits for the first thread unless that blocks it.
pub fn deliverable(p: &Process, me: &Arc<Thread>) -> u64 {
    let shared = state(p).pending.load(Ordering::Acquire);
    let (own, mask) = {
        let signals = me.linux_signals.lock();
        (signals.pending, signals.mask)
    };
    if (own | shared) & !mask == 0 {
        return 0;
    }
    let shared_here = match p.first_thread() {
        Some(first) if !Arc::ptr_eq(&first, me) => shared & first.linux_signals.lock().mask,
        _ => shared,
    };
    (own | shared_here) & !mask
}

/// Takes one signal from those in `wanted`: its number and how it was sent.
fn claim(p: &Process, me: &Arc<Thread>, wanted: u64) -> Option<(u32, i32)> {
    let index = wanted.trailing_zeros() as usize;
    if index >= 64 {
        return None;
    }
    let bit = 1u64 << index;
    {
        let mut signals = me.linux_signals.lock();
        if signals.pending & bit != 0 {
            signals.pending &= !bit;
            return Some((index as u32 + 1, SI_TKILL));
        }
    }
    let previous = state(p).pending.fetch_and(!bit, Ordering::AcqRel);
    (previous & bit != 0).then_some((index as u32 + 1, SI_USER))
}

fn write_siginfo(p: &Process, at: u64, sig: u32, code: i32) -> Result<(), Errno> {
    let mut info = [0u8; SIGINFO_BYTES];
    info[0..4].copy_from_slice(&(sig as i32).to_le_bytes());
    info[8..12].copy_from_slice(&code.to_le_bytes());
    write_user(p, at, &info)
}

pub fn dispatch(p: &Arc<Process>, f: &mut Frame, n: u64, a: [u64; 6]) -> Option<R> {
    if !matches!(n, 13..=15 | 34 | 36..=38 | 127 | 128 | 130 | 131) {
        return None;
    }
    Some(inner(p, f, n, a))
}

/// Replaces this thread's mask until the wait is over.
pub fn wait_with_mask(mask: u64) {
    let me = sched::current();
    let mut signals = me.linux_signals.lock();
    let old = signals.mask;
    signals.restore_mask.get_or_insert(old);
    signals.mask = mask & !UNMASKABLE;
}

fn read_timeval(p: &Process, at: u64) -> Result<u64, Errno> {
    let bytes = read_user(p, at, 16)?;
    let seconds = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let micros = i64::from_le_bytes(bytes[8..].try_into().unwrap());
    if seconds < 0 || !(0..1_000_000).contains(&micros) {
        return Err(EINVAL);
    }
    Ok((seconds as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(micros as u64 * 1000))
}

fn write_timeval(p: &Process, at: u64, ns: u64) -> Result<(), Errno> {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    bytes[8..].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    write_user(p, at, &bytes)
}

fn inner(p: &Arc<Process>, f: &mut Frame, n: u64, a: [u64; 6]) -> R {
    let me = sched::current();
    match n {
        15 => {
            let Some(saved) = me.linux_signals.lock().saved.pop() else {
                return Err(EFAULT);
            };
            // SAFETY: this is a supervisor-owned saved frame, never an untrusted sigcontext.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    saved.regs.as_ptr(),
                    f as *mut Frame as *mut u64,
                    22,
                );
            }
            me.linux_signals.lock().mask = saved.mask;
            sched::set_fs_base(saved.tls).map_err(|_| EFAULT)?;
            sched::current_call().resume(f, saved.tls, Some(&saved.fpu)).map_err(call_errno)?;
            Ok(f.rax)
        }
        13 => {
            if a[0] == 0 || a[0] > 64 || a[0] == 9 || a[0] == 19 || a[3] != 8 {
                Err(EINVAL)
            } else {
                let index = a[0] as usize - 1;
                if a[2] != 0 {
                    write_user(
                        p,
                        a[2],
                        &linux(p).sigactions.lock()[index]
                            .iter()
                            .flat_map(|v| v.to_le_bytes())
                            .collect::<Vec<_>>(),
                    )?;
                }
                if a[1] != 0 {
                    let raw = read_user(p, a[1], 32)?;
                    let mut action = [0; 4];
                    for (i, bytes) in raw.as_chunks::<8>().0.iter().enumerate() {
                        action[i] = u64::from_le_bytes(*bytes);
                    }
                    linux(p).sigactions.lock()[index] = action;
                }
                Ok(0)
            }
        }
        14 => {
            if a[3] != 8 {
                Err(EINVAL)
            } else {
                let old = me.linux_signals.lock().mask;
                if a[2] != 0 {
                    write_u64(p, a[2], old)?;
                }
                if a[1] != 0 {
                    let bits = read_u64(p, a[1])?;
                    me.linux_signals.lock().mask = match a[0] {
                        0 => old | bits,
                        1 => old & !bits,
                        2 => bits,
                        _ => return Err(EINVAL),
                    } & !UNMASKABLE;
                }
                Ok(0)
            }
        }
        127 => {
            let own = me.linux_signals.lock().pending;
            let shared = state(p).pending.load(Ordering::Acquire);
            write_u64(p, a[0], own | shared).map(|_| 0)
        }
        // rt_sigtimedwait: a pending signal in the set, taken without running a handler.
        128 => {
            if a[3] != 8 {
                return Err(EINVAL);
            }
            let set = read_u64(p, a[0])? & !UNMASKABLE;
            let deadline = if a[2] == 0 {
                u64::MAX
            } else {
                time::now_ns().saturating_add(read_timespec(p, a[2])?)
            };
            loop {
                let own = me.linux_signals.lock().pending;
                let shared = state(p).pending.load(Ordering::Acquire);
                if let Some((sig, code)) = claim(p, &me, (own | shared) & set) {
                    if a[1] != 0 {
                        write_siginfo(p, a[1], sig, code)?;
                    }
                    return Ok(sig as u64);
                }
                if super::interrupted(p) || me.killed() {
                    return Err(EINTR);
                }
                if time::now_ns() >= deadline {
                    return Err(EAGAIN);
                }
                // Short, so that a signal sent meanwhile isn't missed by a sleep it can't wake.
                let _ = sched::sleep_ns(1_000_000);
            }
        }
        34 | 130 => {
            if n == 130 {
                wait_with_mask(read_u64(p, a[0])?);
            }
            while !super::interrupted(p) && !me.killed() {
                let _ = sched::sleep_ns(1_000_000);
            }
            Err(EINTR)
        }
        // getitimer and setitimer: the real-time one. Time spent running is not measured that way here.
        36 | 38 => {
            if a[0] != 0 {
                return Err(EINVAL);
            }
            let write_old = |remaining: u64, interval: u64, at: u64| -> Result<(), Errno> {
                write_timeval(p, at, interval)?;
                write_timeval(p, at + 16, remaining)
            };
            if n == 36 {
                let alarm = state(p).alarm.lock();
                let remaining = if alarm.deadline_ns == 0 {
                    0
                } else {
                    alarm.deadline_ns.saturating_sub(time::now_ns()).max(1)
                };
                let interval = alarm.interval_ns;
                drop(alarm);
                write_old(remaining, interval, a[1])?;
                return Ok(0);
            }
            let (interval, value) = if a[1] == 0 {
                (0, 0)
            } else {
                (read_timeval(p, a[1])?, read_timeval(p, a[1] + 16)?)
            };
            let (remaining, old_interval) = set_alarm(p, value, interval)?;
            if a[2] != 0 {
                write_old(remaining, old_interval, a[2])?;
            }
            Ok(0)
        }
        37 => {
            let (remaining, _) = set_alarm(p, a[0].saturating_mul(1_000_000_000), 0)?;
            Ok(remaining.div_ceil(1_000_000_000))
        }
        131 => {
            let sp = f.rsp;
            let (old_sp, old_size, old_flags) = {
                let signals = me.linux_signals.lock();
                let on = signals.alt_flags & SS_DISABLE == 0
                    && sp.wrapping_sub(signals.alt_sp) < signals.alt_size;
                (
                    signals.alt_sp,
                    signals.alt_size,
                    if on { SS_ONSTACK } else { signals.alt_flags },
                )
            };
            if a[1] != 0 {
                let mut bytes = [0u8; 24];
                bytes[..8].copy_from_slice(&old_sp.to_le_bytes());
                bytes[8..12].copy_from_slice(&old_flags.to_le_bytes());
                bytes[16..].copy_from_slice(&old_size.to_le_bytes());
                write_user(p, a[1], &bytes)?;
            }
            if a[0] != 0 {
                let new = read_user(p, a[0], 24)?;
                let new_sp = u64::from_le_bytes(new[..8].try_into().unwrap());
                let flags = u32::from_le_bytes(new[8..12].try_into().unwrap());
                let size = u64::from_le_bytes(new[16..].try_into().unwrap());
                if old_flags == SS_ONSTACK {
                    return Err(1);
                }
                if flags != 0 && flags != SS_DISABLE {
                    return Err(EINVAL);
                }
                if flags == 0 && size < MINSIGSTKSZ {
                    return Err(ENOMEM);
                }
                let mut signals = me.linux_signals.lock();
                signals.alt_flags = flags;
                signals.alt_sp = if flags == 0 { new_sp } else { 0 };
                signals.alt_size = if flags == 0 { size } else { 0 };
            }
            Ok(0)
        }
        _ => Err(ENOSYS),
    }
}

/// The register image a `SA_SIGINFO` handler can read, in `ucontext_t`'s order.
fn ucontext(f: &Frame, regs: &[u64; 22], mask: u64, alt: (u64, u32, u64)) -> [u8; 304] {
    let mut bytes = [0u8; 304];
    bytes[16..24].copy_from_slice(&alt.0.to_le_bytes());
    bytes[24..28].copy_from_slice(&alt.1.to_le_bytes());
    bytes[32..40].copy_from_slice(&alt.2.to_le_bytes());
    let greg = [
        f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15, f.rdi, f.rsi, f.rbp, f.rbx, f.rdx,
        regs[14], f.rcx, f.rsp, regs[17], f.rflags,
    ];
    for (i, value) in greg.iter().enumerate() {
        bytes[40 + i * 8..48 + i * 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[296..304].copy_from_slice(&mask.to_le_bytes());
    bytes
}

pub fn user_return(f: &mut Frame) {
    let p = sched::current_process();
    if p.linux.is_none() {
        return;
    }
    if state(&p).stopped.with(|v| *v) {
        let _ = state(&p)
            .stopped
            .wait_uninterruptible(u64::MAX, |v| if !*v { Some(()) } else { None });
    }
    let me = sched::current();
    loop {
        let wanted = deliverable(&p, &me);
        if wanted == 0 {
            let mut signals = me.linux_signals.lock();
            if let Some(mask) = signals.restore_mask.take() {
                signals.mask = mask;
            }
            return;
        }
        let Some((sig, code)) = claim(&p, &me, wanted) else {
            continue;
        };
        let index = sig as usize - 1;
        let action = linux(&p).sigactions.lock()[index];
        if action[0] == 1 || action[0] == 0 && matches!(sig, 17 | 18 | 23 | 28) {
            continue;
        }
        if action[0] == 0 && matches!(sig, 19..=22) {
            state(&p).stopped.update(|v| *v = true);
            state(&p)
                .wait_event
                .store((sig << 8) | 0x7f, Ordering::Release);
            if let Some(parent) = state(&p).parent.lock().upgrade() {
                send(&parent, 17);
            }
            let _ = state(&p)
                .stopped
                .wait_uninterruptible(u64::MAX, |v| if !*v { Some(()) } else { None });
            continue;
        }
        if action[0] == 0 {
            state(&p).term_signal.store(sig, Ordering::Relaxed);
            p.kill(128 + sig as i64);
            return;
        }
        if action[2] == 0 || action[0] >= dross_abi::USER_TOP || action[2] >= dross_abi::USER_TOP {
            p.kill(139);
            return;
        }
        let mut regs = [0; 22];
        // SAFETY: initialized repr(C) user frame, saved before changing user registers.
        unsafe {
            core::ptr::copy_nonoverlapping(f as *const Frame as *const u64, regs.as_mut_ptr(), 22);
        }
        if action[1] & SA_RESTART != 0
            && f.vector == 0x100
            && f.rax as i64 == -EINTR
            && matches!(f.error, 0 | 1 | 19 | 20 | 43 | 61 | 288)
        {
            regs[14] = f.error;
            regs[17] = f.rip.saturating_sub(2);
        }
        // The mask a handler returns to, and where it runs.
        let (mask, alt_top, alt) = {
            let mut signals = me.linux_signals.lock();
            let mask = signals.restore_mask.take().unwrap_or(signals.mask);
            let usable = signals.alt_flags & SS_DISABLE == 0;
            let on_it = usable && f.rsp.wrapping_sub(signals.alt_sp) < signals.alt_size;
            let top = (action[1] & SA_ONSTACK != 0 && usable && !on_it)
                .then(|| signals.alt_sp.wrapping_add(signals.alt_size));
            (
                mask,
                top,
                (
                    signals.alt_sp,
                    if on_it { SS_ONSTACK } else { signals.alt_flags },
                    signals.alt_size,
                ),
            )
        };
        let top = alt_top.unwrap_or_else(|| f.rsp.saturating_sub(128));
        let info = action[1] & SA_SIGINFO != 0;
        let room = if info {
            SIGINFO_BYTES + UCONTEXT_BYTES
        } else {
            0
        } as u64
            + 16;
        // Aligned as the System V ABI wants at a function's entry, with the return address on top.
        let sp = match top.checked_sub(room) {
            Some(v) if v >= 4096 => (v & !15) - 8,
            _ => {
                p.kill(139);
                return;
            }
        };
        let frame_info = sp + 8;
        let frame_context = frame_info + SIGINFO_BYTES as u64;
        let wrote = write_u64(&p, sp, action[2]).and_then(|()| {
            if info {
                write_siginfo(&p, frame_info, sig, code)?;
                write_user(&p, frame_context, &alloc::vec![0u8; UCONTEXT_BYTES])?;
                write_user(&p, frame_context, &ucontext(f, &regs, mask, alt))?;
            }
            Ok(())
        });
        if wrote.is_err() {
            p.kill(139);
            return;
        }
        {
            let mut signals = me.linux_signals.lock();
            if signals.saved.len() == MAX_NESTED {
                drop(signals);
                p.kill(139);
                return;
            }
            let fpu = match sched::current_call().execution() {
                Ok(image) => image,
                Err(_) => {
                    drop(signals);
                    p.kill(139);
                    return;
                }
            };
            let tls = me.fs_base.load(Ordering::Relaxed);
            signals.saved.push(Saved {
                regs,
                mask,
                fpu,
                tls,
            });
            signals.mask = (mask
                | action[3]
                | if action[1] & SA_NODEFER == 0 {
                    1u64 << index
                } else {
                    0
                })
                & !UNMASKABLE;
        }
        if action[1] & SA_RESETHAND != 0 {
            linux(&p).sigactions.lock()[index] = [0; 4];
        }
        f.rsp = sp;
        f.rip = action[0];
        f.rdi = sig as u64;
        if info {
            f.rsi = frame_info;
            f.rdx = frame_context;
        }
        return;
    }
}
