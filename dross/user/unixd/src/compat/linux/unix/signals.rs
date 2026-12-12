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
    regs: [u64; dross_abi::task::REGISTER_WORDS],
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
#[cfg(target_arch = "x86_64")]
const UCONTEXT_BYTES: usize = 936;
#[cfg(target_arch = "riscv64")]
const UCONTEXT_BYTES: usize = 960;
#[cfg(target_arch = "aarch64")]
const UCONTEXT_BYTES: usize = 4560;
#[cfg(any(target_arch = "aarch64", target_arch = "x86"))]
const SA_RESTORER: u64 = 0x0400_0000;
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
    /// The last fault sent to this thread as a signal: the signal, the address and the architecture's cause, for a
    /// crash report if the signal ends the program (`crash::report`).
    pub fault: Option<(u32, u64, u64)>,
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
            fault: None,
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
        if alarm.deadline_ns == 0 || time::now_ns() < alarm.deadline_ns {
            return;
        }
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

/// A process's alarm doesn't outlive it, nor do its CPU-time timers.
pub fn stop_alarm(p: &Process) {
    let mut alarm = state(p).alarm.lock();
    alarm.deadline_ns = 0;
    alarm.interval_ns = 0;
    alarm.timer = None;
    drop(alarm);
    for timer in state(p).cpu_timers.lock().iter_mut() {
        *timer = CpuTimer::new();
    }
}

/// `ITIMER_VIRTUAL` and `ITIMER_PROF`: they run while the process does, and send SIGVTALRM and SIGPROF. The kernel counts
/// a process's CPU time without telling user and system time apart, so both count all of it. It has no timer on that
/// time, so a timer on the clock looks at it when the process could first have used up what is left.
pub struct CpuTimer {
    timer: Option<Arc<Timer>>,
    /// The process CPU time (ns) at which it fires; 0 when disarmed.
    deadline_cpu: u64,
    interval_ns: u64,
}
impl CpuTimer {
    pub const fn new() -> Self {
        Self {
            timer: None,
            deadline_cpu: 0,
            interval_ns: 0,
        }
    }
}
const ITIMER_SIGNALS: [u32; 2] = [26, 27];
/// The soonest to look again: its threads together could use up `left` no sooner than this, and not more often than
/// a millisecond.
fn cpu_timer_wait(p: &Process, left: u64) -> u64 {
    time::now_ns().saturating_add((left / u64::from(p.live_threads().max(1))).max(1_000_000))
}
fn cpu_ns(p: &Process) -> u64 {
    time::tsc_to_ns(p.cpu_tsc())
}

/// Sets `ITIMER_VIRTUAL` (0) or `ITIMER_PROF` (1), giving back what the old one had left and its interval.
fn set_cpu_timer(p: &Arc<Process>, which: usize, value_ns: u64, interval_ns: u64) -> Result<(u64, u64), Errno> {
    let cpu = cpu_ns(p);
    let mut timers = state(p).cpu_timers.lock();
    let timer = &mut timers[which];
    let old = (
        if timer.deadline_cpu == 0 {
            0
        } else {
            timer.deadline_cpu.saturating_sub(cpu).max(1)
        },
        timer.interval_ns,
    );
    if value_ns == 0 {
        timer.deadline_cpu = 0;
        timer.interval_ns = 0;
        if let Some(timer) = &timer.timer {
            let _ = timer.cancel();
        }
        return Ok(old);
    }
    if timer.timer.is_none() {
        let made = Timer::new().map_err(|_| ENOMEM)?;
        let owner = Arc::downgrade(p);
        made.on_expire(Arc::new(move || {
            if let Some(p) = owner.upgrade() {
                cpu_timer_check(&p, which);
            }
        }));
        timer.timer = Some(made);
    }
    timer.deadline_cpu = cpu.saturating_add(value_ns).max(1);
    timer.interval_ns = interval_ns;
    timer
        .timer
        .as_ref()
        .unwrap()
        .arm(cpu_timer_wait(p, value_ns))
        .map_err(|_| ENOMEM)?;
    Ok(old)
}

fn cpu_timer_check(p: &Arc<Process>, which: usize) {
    let cpu = cpu_ns(p);
    let fired = {
        let mut timers = state(p).cpu_timers.lock();
        let timer = &mut timers[which];
        if timer.deadline_cpu == 0 {
            return;
        }
        let fired = cpu >= timer.deadline_cpu;
        if fired && timer.interval_ns == 0 {
            timer.deadline_cpu = 0;
        } else {
            if fired {
                // From when it was due, and not again for a time already used.
                timer.deadline_cpu = timer.deadline_cpu.saturating_add(timer.interval_ns).max(cpu + 1);
            }
            if let Some(native) = &timer.timer {
                let _ = native.arm(cpu_timer_wait(p, timer.deadline_cpu - cpu));
            }
        }
        fired
    };
    if fired {
        send(p, ITIMER_SIGNALS[which]);
    }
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

/// The fault that raised `sig` on this thread, if one did (and the record of it is taken).
fn fault_of(me: &Thread, sig: u32) -> Option<(u64, u64)> {
    let mut signals = me.linux_signals.lock();
    match signals.fault.take() {
        Some((raised, address, cause)) if raised == sig => Some((address, cause)),
        _ => None,
    }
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
            *f = Frame::from_words(saved.regs);
            me.linux_signals.lock().mask = saved.mask;
            sched::set_fs_base(saved.tls).map_err(|_| EFAULT)?;
            sched::current_call()
                .resume(f, saved.tls, Some(&saved.fpu))
                .map_err(call_errno)?;
            Ok(f.return_value())
        }
        13 => {
            if a[0] == 0 || a[0] > 64 || a[0] == 9 || a[0] == 19 || a[3] != 8 {
                Err(EINVAL)
            } else {
                let index = a[0] as usize - 1;
                if a[2] != 0 {
                    write_user(p, a[2], &encode_action(linux(p).sigactions.lock()[index]))?;
                }
                if a[1] != 0 {
                    #[cfg(not(target_arch = "riscv64"))]
                    let length = 32;
                    #[cfg(target_arch = "riscv64")]
                    let length = 24;
                    let raw = read_user(p, a[1], length)?;
                    linux(p).sigactions.lock()[index] = decode_action(&raw);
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
        // getitimer and setitimer.
        36 | 38 => {
            if a[0] > 2 {
                return Err(EINVAL);
            }
            let write_old = |remaining: u64, interval: u64, at: u64| -> Result<(), Errno> {
                write_timeval(p, at, interval)?;
                write_timeval(p, at + 16, remaining)
            };
            if n == 36 && a[0] != 0 {
                let cpu = cpu_ns(p);
                let (remaining, interval) = {
                    let timers = state(p).cpu_timers.lock();
                    let timer = &timers[a[0] as usize - 1];
                    let remaining = if timer.deadline_cpu == 0 {
                        0
                    } else {
                        timer.deadline_cpu.saturating_sub(cpu).max(1)
                    };
                    (remaining, timer.interval_ns)
                };
                write_old(remaining, interval, a[1])?;
                return Ok(0);
            }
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
            let (remaining, old_interval) = if a[0] == 0 {
                set_alarm(p, value, interval)?
            } else {
                set_cpu_timer(p, a[0] as usize - 1, value, interval)?
            };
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
            let sp = f.sp();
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

// RV sigaction is 24 bytes without a restorer; policy keeps one shared form.
fn decode_action(raw: &[u8]) -> [u64; 4] {
    let word = |index: usize| u64::from_le_bytes(raw[index * 8..index * 8 + 8].try_into().unwrap());
    #[cfg(not(target_arch = "riscv64"))]
    {
        [word(0), word(1), word(2), word(3)]
    }
    #[cfg(target_arch = "riscv64")]
    {
        [word(0), word(1), 0, word(2)]
    }
}
fn encode_action(action: [u64; 4]) -> Vec<u8> {
    #[cfg(not(target_arch = "riscv64"))]
    let words = action.as_slice();
    #[cfg(target_arch = "riscv64")]
    let packed = [action[0], action[1], action[3]];
    #[cfg(target_arch = "riscv64")]
    let words = packed.as_slice();
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Linux 6.12 arch/riscv/{include/uapi/asm/{ptrace,ucontext,sigcontext}.h,kernel/signal.c}:
/// siginfo is 128 bytes; ucontext is 960 bytes with mcontext at 176.
/// https://github.com/torvalds/linux/blob/v6.12/arch/riscv/include/uapi/asm/ucontext.h
#[cfg(not(target_arch = "x86"))]
fn ucontext(
    regs: &[u64; dross_abi::task::REGISTER_WORDS],
    mask: u64,
    alt: (u64, u32, u64),
    at: u64,
    fp: &[u8],
) -> Vec<u8> {
    let f = Frame::from_words(*regs);
    let mut bytes = alloc::vec![0; UCONTEXT_BYTES];
    bytes[16..24].copy_from_slice(&alt.0.to_le_bytes());
    bytes[24..28].copy_from_slice(&alt.1.to_le_bytes());
    bytes[32..40].copy_from_slice(&alt.2.to_le_bytes());
    #[cfg(target_arch = "x86_64")]
    {
        let greg = [
            f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15, f.rdi, f.rsi, f.rbp, f.rbx,
            f.rdx, f.rax, f.rcx, f.rsp, f.rip, f.rflags,
        ];
        for (i, value) in greg.iter().enumerate() {
            bytes[40 + i * 8..48 + i * 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes[224..232].copy_from_slice(&(at + 424).to_le_bytes());
        bytes[296..304].copy_from_slice(&mask.to_le_bytes());
        bytes[424..936].copy_from_slice(&fp[..512]);
    }
    #[cfg(target_arch = "riscv64")]
    {
        let _ = at;
        write_riscv_context(&mut bytes, f.pc, &f.x, mask, fp);
    }
    #[cfg(target_arch = "aarch64")]
    {
        let _ = at;
        write_aarch64_context(&mut bytes, &f.x, [f.sp, f.pc, f.pstate], mask, fp);
    }
    bytes
}

/// Linux 6.12 arch/arm64/include/uapi/asm/{ucontext,sigcontext}.h: mcontext at 176, then the FP
/// record (a tag, a size, FPSR, FPCR and the vector registers) and a zero terminator in its reserved area.
/// The FP image here is the vector registers, then FPCR and FPSR as 64-bit words.
#[cfg(any(target_arch = "aarch64", test))]
fn write_aarch64_context(bytes: &mut [u8], x: &[u64; 31], special: [u64; 3], mask: u64, fp: &[u8]) {
    bytes[40..48].copy_from_slice(&mask.to_le_bytes());
    for (index, value) in x.iter().chain(&special).enumerate() {
        bytes[184 + index * 8..192 + index * 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[464..468].copy_from_slice(&0x4650_8001u32.to_le_bytes());
    bytes[468..472].copy_from_slice(&528u32.to_le_bytes());
    bytes[472..476].copy_from_slice(&fp[520..524]);
    bytes[476..480].copy_from_slice(&fp[512..516]);
    bytes[480..992].copy_from_slice(&fp[..512]);
}

#[cfg(any(target_arch = "riscv64", test))]
fn write_riscv_context(bytes: &mut [u8], pc: u64, x: &[u64; 32], mask: u64, fp: &[u8]) {
    bytes[40..48].copy_from_slice(&mask.to_le_bytes());
    bytes[176..184].copy_from_slice(&pc.to_le_bytes());
    for (index, value) in x[1..].iter().enumerate() {
        bytes[184 + index * 8..192 + index * 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[432..688].copy_from_slice(&fp[..256]);
    bytes[688..692].copy_from_slice(&fp[256..260]);
    // The Q-sized union's reserved word and END extension header remain zero.
}

/// Where a handler's frame starts below `top`, with a siginfo and ucontext if `info`; `None` if it doesn't fit above
/// the first page.
fn frame_stack(top: u64, info: bool) -> Option<u64> {
    #[cfg(target_arch = "x86")]
    {
        super::super::i386::signal::place(top, info).map(|(sp, _)| sp)
    }
    #[cfg(not(target_arch = "x86"))]
    {
        let room = if info { SIGINFO_BYTES + UCONTEXT_BYTES } else { 0 } as u64;
        #[cfg(target_arch = "x86_64")]
        let room = room + 24;
        let value = top.checked_sub(room).filter(|&value| value >= 4096)?;
        #[cfg(target_arch = "x86_64")]
        {
            Some((value & !15) - 8)
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            Some(value & !15)
        }
    }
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
            if super::crash::dumps_core(sig) {
                super::crash::report(&p, &me, f, sig, fault_of(&me, sig), "ended the program");
            }
            state(&p).term_signal.store(sig, Ordering::Relaxed);
            p.kill(128 + sig as i64);
            return;
        }
        #[cfg(target_arch = "x86_64")]
        let bad_restorer = action[2] == 0 || action[2] >= dross_abi::USER_TOP;
        #[cfg(target_arch = "riscv64")]
        let bad_restorer = action[0] & 1 != 0;
        #[cfg(target_arch = "aarch64")]
        let bad_restorer = action[0] & 3 != 0;
        #[cfg(target_arch = "x86")]
        let bad_restorer = action[1] & SA_RESTORER != 0 && (action[2] == 0 || action[2] >= dross_abi::USER_TOP);
        if action[0] < 4096 || action[0] >= dross_abi::USER_TOP || bad_restorer {
            super::crash::report(&p, &me, f, sig, fault_of(&me, sig), "had a handler it can't run, which ended the program");
            p.kill(139);
            return;
        }
        let call = sched::current_call();
        let request = call.request;
        let mut resume = *f;
        if action[1] & SA_RESTART != 0
            && f.return_value() as i64 == -EINTR
            && super::super::syscall::restarts(request.number, request.args)
        {
            resume.restart(request.number, request.args);
        }
        let regs = resume.words();
        // The mask a handler returns to, and where it runs.
        let (mask, alt_top, alt) = {
            let mut signals = me.linux_signals.lock();
            let mask = signals.restore_mask.take().unwrap_or(signals.mask);
            let usable = signals.alt_flags & SS_DISABLE == 0;
            let on_it = usable && f.sp().wrapping_sub(signals.alt_sp) < signals.alt_size;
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
        #[cfg(target_arch = "x86_64")]
        let top = alt_top.unwrap_or_else(|| f.sp().saturating_sub(128));
        #[cfg(not(target_arch = "x86_64"))]
        let top = alt_top.unwrap_or_else(|| f.sp());
        let info = !cfg!(any(target_arch = "x86_64", target_arch = "x86")) || action[1] & SA_SIGINFO != 0;
        let sp = match frame_stack(top, info) {
            Some(sp) => sp,
            None => {
                super::crash::report(&p, &me, f, sig, fault_of(&me, sig), "had no room for its handler's frame, which ended the program");
                p.kill(139);
                return;
            }
        };
        #[cfg(target_arch = "x86_64")]
        // Leave one padding word so the embedded FXSAVE image is 16-byte aligned.
        let (frame_info, restorer) = (sp + 16, action[2]);
        #[cfg(target_arch = "riscv64")]
        let (frame_info, restorer) = (sp, crate::cpu::SIGRETURN_ADDRESS);
        #[cfg(target_arch = "aarch64")]
        let (frame_info, restorer) = (
            sp,
            if action[1] & SA_RESTORER != 0 { action[2] } else { crate::cpu::SIGRETURN_ADDRESS },
        );
        #[cfg(target_arch = "x86")]
        let (frame_info, restorer) = (
            sp + super::super::i386::signal::RT_INFO,
            if action[1] & SA_RESTORER != 0 {
                action[2]
            } else {
                crate::cpu::SIGRETURN_ADDRESS + if info { crate::cpu::SIGRETURN_RT } else { 0 }
            },
        );
        let frame_context = frame_info + SIGINFO_BYTES as u64;
        let fpu = match call.execution() {
            Ok(image) => image,
            Err(_) => {
                p.kill(139);
                return;
            }
        };
        #[cfg(target_arch = "x86_64")]
        let mut fp = [0; 512];
        #[cfg(target_arch = "riscv64")]
        let mut fp = [0; 264];
        #[cfg(target_arch = "aarch64")]
        let mut fp = [0; 528];
        #[cfg(target_arch = "x86")]
        let mut fp = [0; super::super::i386::signal::FNSAVE_BYTES];
        let wrote = (|| -> Result<(), Errno> {
            #[cfg(target_arch = "x86_64")]
            write_u64(&p, sp, restorer)?;
            #[cfg(target_arch = "x86")]
            {
                use super::super::i386::signal;
                fpu.read_state(&mut fp).map_err(|_| EFAULT)?;
                let interrupted = signal::Interrupted { registers: &regs, mask, stack: alt, fpu: &fp };
                let place = signal::place(top, info).ok_or(EFAULT)?;
                write_user(&p, sp, &signal::frame(place, info, sig, code, restorer, &interrupted))?;
            }
            #[cfg(not(target_arch = "x86"))]
            if info {
                fpu.read_state(&mut fp).map_err(|_| EFAULT)?;
                write_siginfo(&p, frame_info, sig, code)?;
                write_user(
                    &p,
                    frame_context,
                    &ucontext(&regs, mask, alt, frame_context, &fp),
                )?;
            }
            Ok(())
        })();
        if wrote.is_err() {
            super::crash::report(&p, &me, f, sig, fault_of(&me, sig), "could not have its handler's frame written, which ended the program");
            p.kill(139);
            return;
        }
        {
            let mut signals = me.linux_signals.lock();
            if signals.saved.len() == MAX_NESTED {
                drop(signals);
                super::crash::report(&p, &me, f, sig, fault_of(&me, sig), "nested too deep in handlers, which ended the program");
                p.kill(139);
                return;
            }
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
        f.signal_entry(
            action[0],
            sp,
            restorer,
            sig,
            if info { frame_info } else { 0 },
            if info { frame_context } else { 0 },
        );
        return;
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn rv_context_exposes_pc_registers_and_d_state_without_reserved_bytes() {
        let mut bytes = [0; 960];
        let x = core::array::from_fn(|i| 0x1000 + i as u64);
        let mut fp = [0; 264];
        for (i, slot) in fp[..256].chunks_exact_mut(8).enumerate() {
            slot.copy_from_slice(&(0x2000 + i as u64).to_le_bytes());
        }
        fp[256..260].copy_from_slice(&0x61u32.to_le_bytes());
        write_riscv_context(&mut bytes, 0x1234, &x, 0x5678, &fp);
        let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        assert_eq!(word(40), 0x5678);
        assert_eq!(word(176), 0x1234);
        for i in 1..32 {
            assert_eq!(word(176 + i * 8), x[i]);
        }
        for i in 0..32 {
            assert_eq!(word(432 + i * 8), 0x2000 + i as u64);
        }
        assert_eq!(&bytes[688..692], &0x61u32.to_le_bytes());
        assert!(bytes[692..].iter().all(|byte| *byte == 0));
    }
    #[test]
    fn aarch64_context_exposes_registers_and_a_tagged_fp_record() {
        let mut bytes = [0; 4560];
        let x = core::array::from_fn(|i| 0x1000 + i as u64);
        let mut fp = [0; 528];
        for (i, slot) in fp[..512].chunks_exact_mut(16).enumerate() {
            slot[..8].copy_from_slice(&(0x2000 + i as u64).to_le_bytes());
        }
        fp[512..520].copy_from_slice(&0x400000u64.to_le_bytes());
        fp[520..528].copy_from_slice(&0x10u64.to_le_bytes());
        write_aarch64_context(&mut bytes, &x, [0x3000, 0x4000, 0x5000], 0x5678, &fp);
        let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        assert_eq!(word(40), 0x5678);
        assert_eq!(word(176), 0);
        for i in 0..31 {
            assert_eq!(word(184 + i * 8), x[i]);
        }
        assert_eq!((word(432), word(440), word(448)), (0x3000, 0x4000, 0x5000));
        assert_eq!(word(464), 528 << 32 | 0x4650_8001);
        // FPSR, then FPCR.
        assert_eq!(word(472), 0x400000 << 32 | 0x10);
        assert_eq!(word(480), 0x2000);
        assert_eq!(word(480 + 31 * 16), 0x2000 + 31);
        assert!(bytes[992..].iter().all(|byte| *byte == 0));
    }
    #[test]
    fn action_copy_preserves_mask_and_restorer_in_the_selected_abi() {
        let action = [
            0x1234,
            0x5678,
            if cfg!(target_arch = "riscv64") {
                0
            } else {
                0x9abc
            },
            0xdef0,
        ];
        assert_eq!(decode_action(&encode_action(action)), action);
    }
}
