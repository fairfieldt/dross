//! Linux syscall decoding and Unix policy hosted by a native process.
//! Native memory, execution, IPC and timer capabilities provide the mechanisms.

pub mod abi;
pub mod call;
pub mod exec;
pub mod fs;
pub mod sock;
pub mod syscall;

pub mod unix;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use dross_abi::vm;
use crate::compat::lock::Mutex;

use crate::interrupts::Frame;
use crate::park::ParkError;
use crate::process::Process;
use crate::sched::{self, Thread, WaitCell, WaitError};
use crate::{cpu, time};

pub use fs::{Files, init_rootfs, memory_fd, notification_fd, publish_table};

pub fn reclaim_socket_cycles() -> usize {
    sock::collect_cycles()
}
pub fn socket_cycles_deferred() -> bool {
    sock::has_deferred()
}
pub fn reap_socket_cycles() -> usize {
    sock::reap_deferred()
}
#[cfg(feature = "audit-test")]
pub fn audit_socket_cycles() {
    sock::audit_cycles();
}

pub type Errno = i64;
pub const EPERM: Errno = 1;
pub const ENOENT: Errno = 2;
pub const EINTR: Errno = 4;
pub const EBADF: Errno = 9;
pub const EAGAIN: Errno = 11;
pub const ENOMEM: Errno = 12;
pub const EACCES: Errno = 13;
pub const EFAULT: Errno = 14;
pub const EIO: Errno = 5;
pub const ENXIO: Errno = 6;
pub const EBUSY: Errno = 16;
pub const EEXIST: Errno = 17;
pub const ENOTDIR: Errno = 20;
pub const EISDIR: Errno = 21;
pub const EINVAL: Errno = 22;
pub const EMFILE: Errno = 24;
pub const ENOTTY: Errno = 25;
pub const ESPIPE: Errno = 29;
pub const EPIPE: Errno = 32;
pub const ENOSYS: Errno = 38;
pub const ENOTSOCK: Errno = 88;
pub const EAFNOSUPPORT: Errno = 97;
pub const EADDRINUSE: Errno = 98;
pub const ENOTCONN: Errno = 107;
pub const ETIMEDOUT: Errno = 110;
pub const ECONNREFUSED: Errno = 111;

pub type R = Result<u64, Errno>;
const TRACE: bool = false;
static HOSTNAME: Mutex<Vec<u8>> = Mutex::new(Vec::new());
pub fn set_hostname(value: &[u8]) {
    *HOSTNAME.lock() = value.to_vec();
}

/// What a Linux process has beyond a dross one.
pub struct Linux {
    pub files: Files,

    pub unix: unix::State,
    sigactions: Mutex<[[u64; 4]; 64]>,
}

impl Linux {
    pub fn new(name: &str) -> Linux {
        Linux {
            unix: unix::State::new(),
            files: Files::new(name),
            sigactions: Mutex::new([[0; 4]; 64]),
        }
    }
}

fn linux(p: &Process) -> &Linux {
    p.linux.as_ref().expect("not a Linux process")
}

fn call_errno(value: i64) -> Errno {
    value.checked_abs().unwrap_or(EIO)
}

pub fn read_user(p: &Process, ptr: u64, len: u64) -> Result<Vec<u8>, Errno> {
    if p.pid() != sched::current_process().pid() {
        return Err(EFAULT);
    }
    sched::current_call().read(ptr, len).map_err(call_errno)
}
pub fn write_user(p: &Process, ptr: u64, data: &[u8]) -> Result<(), Errno> {
    if p.pid() != sched::current_process().pid() {
        return Err(EFAULT);
    }
    sched::current_call().write(ptr, data).map_err(call_errno)
}

pub fn read_u64(p: &Process, ptr: u64) -> Result<u64, Errno> {
    Ok(u64::from_le_bytes(
        read_user(p, ptr, 8)?.try_into().unwrap(),
    ))
}

pub fn read_u32(p: &Process, ptr: u64) -> Result<u32, Errno> {
    Ok(u32::from_le_bytes(
        read_user(p, ptr, 4)?.try_into().unwrap(),
    ))
}

pub fn write_u64(p: &Process, ptr: u64, v: u64) -> Result<(), Errno> {
    write_user(p, ptr, &v.to_le_bytes())
}

pub fn write_u32(p: &Process, ptr: u64, v: u32) -> Result<(), Errno> {
    write_user(p, ptr, &v.to_le_bytes())
}

/// A NUL-terminated string from user memory (read page by page, so it may end near the end of a mapping).
pub fn read_cstr(p: &Process, ptr: u64, max: usize) -> Result<String, Errno> {
    String::from_utf8(read_cbytes(p, ptr, max)?).map_err(|_| EINVAL)
}

/// A NUL-terminated string as the bytes it is, for what Linux doesn't require to be text, such as `argv` and `envp`.
pub fn read_cbytes(p: &Process, ptr: u64, max: usize) -> Result<Vec<u8>, Errno> {
    let mut out = Vec::new();
    let mut at = ptr;
    while out.len() < max {
        let n = (4096 - at % 4096).min((max - out.len()) as u64);
        let chunk = read_user(p, at, n)?;
        if let Some(z) = chunk.iter().position(|&b| b == 0) {
            out.extend_from_slice(&chunk[..z]);
            return Ok(out);
        }
        out.extend_from_slice(&chunk);
        at += n;
    }
    Err(EINVAL)
}

/// (base, len) pairs of an iovec array.
pub fn read_iov(p: &Process, iov: u64, n: u64) -> Result<Vec<(u64, u64)>, Errno> {
    if n > 1024 {
        return Err(EINVAL);
    }
    let raw = read_user(p, iov, n * 16)?;
    Ok(raw
        .chunks_exact(16)
        .map(|c| {
            (
                u64::from_le_bytes(c[..8].try_into().unwrap()),
                u64::from_le_bytes(c[8..].try_into().unwrap()),
            )
        })
        .collect())
}

/// Scatters `data` over iovecs; returns the bytes written.
pub fn scatter(p: &Process, iov: &[(u64, u64)], data: &[u8]) -> Result<usize, Errno> {
    let mut done = 0;
    for &(base, len) in iov {
        if done == data.len() {
            break;
        }
        let n = (len as usize).min(data.len() - done);
        write_user(p, base, &data[done..done + n])?;
        done += n;
    }
    Ok(done)
}

pub fn gather(p: &Process, iov: &[(u64, u64)]) -> Result<Vec<u8>, Errno> {
    gather_at_most(p, iov, u64::MAX)
}

/// The first `most` bytes. What a call can't send shouldn't have to fit in the server's heap: an 8 MiB `sendmsg` to a
/// socket that takes 60 KiB failed with ENOMEM, now and then, and a program takes that for the end of its connection.
pub fn gather_at_most(p: &Process, iov: &[(u64, u64)], most: u64) -> Result<Vec<u8>, Errno> {
    let total = iov
        .iter()
        .try_fold(0u64, |total, &(_, len)| total.checked_add(len))
        .ok_or(EINVAL)?
        .min(most);
    if total > 64 << 20 {
        return Err(EINVAL);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(total as usize).map_err(|_| ENOMEM)?;
    for &(base, len) in iov {
        if v.len() as u64 == total {
            break;
        }
        v.extend_from_slice(&read_user(p, base, len.min(total - v.len() as u64))?);
    }
    Ok(v)
}

fn wait_errno(e: WaitError) -> Errno {
    match e {
        WaitError::TimedOut => ETIMEDOUT,
        WaitError::Killed => EINTR,
    }
}

/// A wall clock for programs that want one: when the machine booted, from its RTC.
static BOOT_EPOCH_S: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(1_767_225_600);

/// The supervisor receives wall-clock policy as a boot value; it has no I/O-port authority.
pub fn set_clock(epoch: u64) {
    BOOT_EPOCH_S.store(epoch, core::sync::atomic::Ordering::Relaxed);
}

fn timespec(ns: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    b[8..].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    b
}

fn read_timespec(p: &Process, ptr: u64) -> Result<u64, Errno> {
    let b = read_user(p, ptr, 16)?;
    let (s, ns) = (
        i64::from_le_bytes(b[..8].try_into().unwrap()),
        i64::from_le_bytes(b[8..].try_into().unwrap()),
    );
    if s < 0 || !(0..1_000_000_000).contains(&ns) {
        return Err(EINVAL);
    }
    Ok((s as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ns as u64))
}

/// The monotonic clock (boot-relative) in ns; `realtime` adds the epoch.
fn clock_ns(clock: u64) -> u64 {
    let now = time::now_ns();
    match clock {
        0 | 5 => now + BOOT_EPOCH_S.load(core::sync::atomic::Ordering::Relaxed) * 1_000_000_000,
        _ => now,
    }
}

fn park_errno(e: ParkError) -> Errno {
    match e {
        ParkError::Changed => EAGAIN,
        ParkError::TimedOut => ETIMEDOUT,
        ParkError::Killed | ParkError::Interrupted => EINTR,
        ParkError::Fault => EFAULT,
        ParkError::NoMemory => ENOMEM,
    }
}

fn futex_wake(p: &Process, addr: u64, n: u64) -> Result<u64, Errno> {
    crate::park::wake(p, addr, n).map_err(park_errno)
}

fn futex_wait(p: &Process, addr: u64, val: u32, deadline_tsc: u64) -> R {
    let interrupted = || unix::interrupted(p);

    crate::park::wait(p, addr, val, deadline_tsc, interrupted)
        .map(|_| 0)
        .map_err(park_errno)
}

/// Defers exit until syscall locals have released their references. The kernel clears the thread's exit word as it goes.
/// Doing that here as well cleared it twice: musl's thread list lock is that word, so the second store could release
/// the lock from under whichever thread took it after the first, and threads then stopped for good
/// (results/selfhost-perf/stress).
fn exit_thread() -> R {
    sched::current_call().exit(0, false).map_err(call_errno)?;
    Ok(0)
}

pub fn random_bytes(buf: &mut [u8]) {
    {
        unix::entropy::fill(buf).expect("secure entropy unavailable");
    }
}

fn prot_flags(prot: u64) -> u64 {
    (prot & 1 != 0) as u64 * vm::READ
        | (prot & 2 != 0) as u64 * vm::WRITE
        | (prot & 4 != 0) as u64 * vm::EXECUTE
}

fn mmap(p: &Process, addr: u64, len: u64, prot: u64, flags: u64, fd: u64, off: u64) -> R {
    const MAP_SHARED: u64 = 1;
    const MAP_FIXED: u64 = 0x10;
    const MAP_ANONYMOUS: u64 = 0x20;
    const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
    if len == 0 || off % 4096 != 0 {
        return Err(EINVAL);
    }
    let len = len.checked_add(4095).ok_or(ENOMEM)? & !4095;
    let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
    if fixed && (addr < 4096 || addr % 4096 != 0) {
        return Err(EINVAL);
    }
    let f = prot_flags(prot)
        | if flags & MAP_SHARED != 0 {
            crate::paging::FORK_SHARED
        } else {
            0
        };
    // MAP_FIXED replaces what is there, MAP_FIXED_NOREPLACE fails if anything is; otherwise `addr` is a hint, taken
    // if the range is free (musl's dynamic linker places non-PIE objects so).
    let place = |map: &dyn Fn(u64, bool) -> Result<u64, dross_abi::Error>| {
        if fixed {
            map(addr, flags & MAP_FIXED != 0)
        } else if addr != 0 {
            map(addr & !0xfff, false).or_else(|_| map(0, false))
        } else {
            map(0, false)
        }
    };
    let map_memory = |mem: Arc<crate::memory::Memory>, off: u64, max_flags: u64| {
        let flags = f | if mem.file().is_some() && f & vm::WRITE == 0 {
            crate::paging::FORK_SHARED
        } else {
            0
        };
        place(&|at, replace| {
            if replace {
                p.aspace
                    .map_replace_restricted(mem.clone(), off, len, at, flags, max_flags)
            } else {
                p.aspace
                    .map_restricted(mem.clone(), off, len, at, flags, max_flags)
            }
        })
    };
    let all_permissions = vm::READ | vm::WRITE | vm::EXECUTE;
    let r = if flags & MAP_ANONYMOUS != 0 {
        if f == 0 {
            place(&|at, replace| p.aspace.reserve(len, at, replace))
        } else {
            map_memory(
                Arc::new(
                    crate::memory::Memory::anonymous_paged_preemptible(len).map_err(|_| ENOMEM)?,
                ),
                0,
                all_permissions,
            )
        }
    } else {
        let file = linux(p).files.get(fd as i32)?;
        let mut max_flags = file.memory_permissions().unwrap_or(all_permissions);
        // Reading a private copy is still an access to its source backing.
        if max_flags & vm::READ == 0 {
            return Err(EACCES);
        }
        if flags & MAP_SHARED != 0
            && file.flags.load(core::sync::atomic::Ordering::Relaxed) & 3 == 0
        {
            max_flags &= !vm::WRITE;
        }
        match file.backing(
            off,
            len,
            flags & MAP_SHARED != 0 && max_flags & vm::WRITE != 0,
        )? {
            // Read-only memory (a mounted file's contents) can't be written through any mapping, so a private
            // read-only mapping shares it too (a 7 GB model file isn't copied).
            Some(mem) if !mem.writable() && prot & 2 != 0 && flags & MAP_SHARED != 0 => {
                return Err(EACCES);
            }
            Some(mem) if flags & MAP_SHARED != 0 || (!mem.writable() && prot & 2 == 0) => {
                map_memory(mem, off, max_flags)
            }
            // So does a private one of a file on a writable mount, which can't be made writable: it sees later changes
            // to the file, as on Linux until the first write to a page.
            Some(mem) if mem.file().is_some() && prot & 2 == 0 => {
                map_memory(mem, off, max_flags & !vm::WRITE)
            }
            // Nothing writes a copy back: a shared mapping of a regular file is only a copy if read-only.
            None if flags & MAP_SHARED != 0 && prot & 2 != 0 => return Err(EACCES),
            _ => {
                let mapped = map_memory(Arc::new(file.copy(off, len)?), 0, all_permissions);
                if let Ok(at) = mapped {
                    unix::state(p).file_copies.lock().insert(at, len);
                }
                mapped
            }
        }
    };
    r.map_err(|e| match e {
        dross_abi::Error::Busy => EEXIST,
        dross_abi::Error::OutOfRange | dross_abi::Error::InvalidArgs => EINVAL,
        dross_abi::Error::AccessDenied => EACCES,
        _ => ENOMEM,
    })
}

/// Only MADV_DONTNEED does anything, and only to anonymous private memory, which reads as zeroes after it: jemalloc tries that
/// when a program starts, and complains on stderr if it doesn't. Other memory stays as it is. A private copy of a file should go
/// back to the file's contents and doesn't; no program has needed that.
fn madvise(p: &Process, addr: u64, len: u64, advice: u64) -> R {
    const MADV_DONTNEED: u64 = 4;
    if addr % 4096 != 0 {
        return Err(EINVAL);
    }
    if advice != MADV_DONTNEED {
        return Ok(0);
    }
    let len = len.checked_add(4095).ok_or(EINVAL)? & !4095;
    let end = addr.checked_add(len).ok_or(EINVAL)?;
    let mut at = addr;
    while at < end {
        let Some((_, _, flags, following)) = p.aspace.lookup_mapping(at) else {
            break;
        };
        let n = following.min(end - at);
        if n == 0 {
            break;
        }
        let copy = unix::state(p).file_copies.lock().iter().any(|(&start, &length)| start < at + n && at < start + length);
        if !copy && flags & crate::paging::FORK_SHARED == 0 {
            let fresh = Arc::new(crate::memory::Memory::anonymous_paged_preemptible(n).map_err(|_| ENOMEM)?);
            p.aspace
                .map_replace_restricted(fresh, 0, n, at, flags, vm::READ | vm::WRITE | vm::EXECUTE)
                .map_err(|_| ENOMEM)?;
        }
        at += n;
    }
    Ok(0)
}

fn clone(p: &Arc<Process>, f: &Frame, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> R {
    const CLONE_VM: u64 = 0x100;
    const CLONE_THREAD: u64 = 0x10000;
    const CLONE_SETTLS: u64 = 0x80000;
    const CLONE_PARENT_SETTID: u64 = 0x10_0000;
    const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
    const CLONE_CHILD_SETTID: u64 = 0x100_0000;
    if flags & (CLONE_VM | CLONE_THREAD) != CLONE_VM | CLONE_THREAD {
        // Process clone shapes are handled by unix::processes before this path.
        return Err(ENOSYS);
    }
    let fs = if flags & CLONE_SETTLS != 0 {
        tls
    } else {
        sched::current()
            .fs_base
            .load(core::sync::atomic::Ordering::Relaxed)
    };
    if cfg!(target_arch = "x86_64") && fs >= dross_abi::USER_TOP {
        return Err(EINVAL);
    }
    let regs = f.child(stack, fs).words();
    let exit_word = if flags & CLONE_CHILD_CLEARTID != 0 {
        ctid
    } else {
        0
    };
    let parent_word = if flags & CLONE_PARENT_SETTID != 0 {
        ptid
    } else {
        0
    };
    let child_word = if flags & CLONE_CHILD_SETTID != 0 {
        ctid
    } else {
        0
    };
    let store_flags = u64::from(flags & CLONE_PARENT_SETTID != 0)
        | (u64::from(flags & CLONE_CHILD_SETTID != 0) << 1);
    let t = sched::spawn_with_actions(
        p.clone(),
        sched::pick_cpu(),
        regs,
        fs,
        exit_word,
        parent_word,
        child_word,
        store_flags,
    )
    .map_err(|error| match error {
        dross_abi::Error::AccessDenied
        | dross_abi::Error::InvalidArgs
        | dross_abi::Error::OutOfRange => EFAULT,
        _ => ENOMEM,
    })?;
    sched::publish(&t);
    Ok(t.tid as u64)
}

/// DIAGNOSTIC ONLY (scratch): tailscaled's calls per thread over 300 ms of a busy receive, and the time between them.
mod diag_trace {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    static TS_PID: AtomicU64 = AtomicU64::new(0);
    /// For a receive (TUN writev of joined segments) and a send (TUN read of joined segments): how many seen, the
    /// state (0 waiting, 1 recording, 2 done), and when recording began.
    static COUNT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static STATE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static START: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static EVENTS: Mutex<Vec<(u32, u16, u64, u64)>> = Mutex::new(Vec::new());
    pub fn tracing(p: &Process) -> bool {
        let pid = p.pid() as u64;
        let ts = TS_PID.load(Ordering::Relaxed);
        if ts == 0 && p.linux.is_some() {
            if unix::state(p).cmdline.lock().starts_with(b"/oscar/bin/tailscaled\0") {
                TS_PID.store(pid, Ordering::Relaxed);
                return true;
            }
            return false;
        }
        pid == ts && (STATE[0].load(Ordering::Relaxed) < 2 || STATE[1].load(Ordering::Relaxed) < 2)
    }
    pub fn record(tid: u32, n: u64, start: u64, end: u64, a: [u64; 6], r: &R) {
        let joined = matches!(r, Ok(v) if *v > 8192);
        let kind = match n {
            20 if a[2] >= 2 => Some(0),
            0 if joined => Some(1),
            _ => None,
        };
        // One recording at a time: the second waits for the first to finish.
        let busy = |k: usize| STATE[1 - k].load(Ordering::Relaxed) == 1;
        if let Some(k) = kind {
            let threshold = if k == 0 { 20000 } else { 3000 };
            if STATE[k].load(Ordering::Relaxed) == 0 && !busy(k) && COUNT[k].fetch_add(1, Ordering::Relaxed) >= threshold
                && STATE[k].compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed).is_ok()
            {
                START[k].store(end, Ordering::Relaxed);
                return;
            }
        }
        for k in 0..2 {
            if STATE[k].load(Ordering::Relaxed) != 1 {
                continue;
            }
            let mut events = EVENTS.lock();
            events.push((tid, n as u16, start, end));
            if end.saturating_sub(START[k].load(Ordering::Relaxed)) > 300_000_000 || events.len() > 200_000 {
                if STATE[k].compare_exchange(1, 2, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                    let all = core::mem::take(&mut *events);
                    drop(events);
                    report(if k == 0 { "receive" } else { "send" }, all);
                }
            }
        }
    }
    fn report(what: &str, mut all: Vec<(u32, u16, u64, u64)>) {
        all.sort_by_key(|e| (e.0, e.2));
        let mut i = 0;
        crate::println!("unixd: TRACE {what}: {} calls over 300 ms", all.len());
        while i < all.len() {
            let tid = all[i].0;
            let mut j = i;
            while j < all.len() && all[j].0 == tid { j += 1; }
            let calls = &all[i..j];
            let inside: u64 = calls.iter().map(|e| e.3 - e.2).sum();
            let between: u64 = calls.windows(2).map(|w| w[1].2.saturating_sub(w[0].3)).sum();
            let mut by: Vec<(u16, u64, u64, u64)> = Vec::new(); // n, count, inside, gap after
            for (k, e) in calls.iter().enumerate() {
                let gap = calls.get(k + 1).map_or(0, |next| next.2.saturating_sub(e.3));
                match by.iter_mut().find(|b| b.0 == e.1) {
                    Some(b) => { b.1 += 1; b.2 += e.3 - e.2; b.3 += gap; }
                    None => by.push((e.1, 1, e.3 - e.2, gap)),
                }
            }
            by.sort_by_key(|b| core::cmp::Reverse(b.2 + b.3));
            let mut line = alloc::format!("unixd: TRACE {what} tid {tid}: {} calls, {} us in, {} us between |", calls.len(), inside / 1000, between / 1000);
            for b in by.iter().take(10) {
                line.push_str(&alloc::format!(" {}x{} in {} after {}", b.0, b.1, b.2 / 1000, b.3 / 1000));
            }
            if calls.len() >= 20 {
                crate::println!("{line}");
            }
            i = j;
        }
    }
}

/// Decode the guest ABI and execute one shared Unix operation.
pub fn syscall(f: &mut Frame) -> u64 {
    let p = sched::current_process();
    let original = f.syscall_number();
    let Some((n, a)) = syscall::decode(original, f.syscall_args()) else {
        return (-ENOSYS) as u64;
    };

    let traced = diag_trace::tracing(&p);
    let started = if traced { time::now_ns() } else { 0 };
    let r = match unix::dispatch(&p, f, n, a) {
        Some(r) => r,
        None => dispatch(&p, f, n, a),
    };
    if traced {
        diag_trace::record(sched::current().tid, n, started, time::now_ns(), a, &r);
    }

    if TRACE {
        crate::println!(
            "TRACE {} tid {} cpu {}: {} {:x?} -> {:x?}",
            p.name,
            sched::current().tid,
            crate::cpu::index(),
            original,
            &a[..4],
            r
        );
    }
    match r {
        Ok(v) => v,
        Err(e) => (-e) as u64,
    }
}

fn dispatch(p: &Arc<Process>, f: &Frame, n: u64, a: [u64; 6]) -> R {
    match n {
        #[cfg(target_arch = "riscv64")]
        n if n == syscall::Operation::RiscvFlushIcache as u64 => {
            if a[2] & !1 != 0 {
                return Err(EINVAL);
            }
            sys_icache(p, 0, 0)
        }
        // Files and I/O.
        0 | 1 | 2 | 3 | 4 | 5 | 6 | 8 | 16 | 17 | 18 | 19 | 20 | 21 | 22 | 32 | 33 | 72 | 77
        | 78 | 79 | 80 | 83 | 89 | 90 | 91 | 92 | 93 | 95 | 217 | 257 | 258 | 260 | 262 | 263
        | 267 | 268 | 269 | 284 | 285 | 290 | 292 | 293 | 295 | 296 | 319 | 327 | 328 | 332
        | 439 | 7 | 271 | 87 | 40 | 275 | 326 => fs::syscall(p, n, a),
        // Sockets.
        41..=55 | 288 => sock::syscall(p, n, a),
        9 => mmap(p, a[0], a[1], a[2], a[3], a[4], a[5]),
        10 => {
            if a[0] % 4096 != 0 {
                return Err(EINVAL);
            }
            if a[1] == 0 {
                return Ok(0);
            }
            let len = a[1].checked_add(4095).ok_or(ENOMEM)? & !4095;
            p.aspace
                .protect(a[0], len, prot_flags(a[2]))
                .map(|_| 0)
                .map_err(|e| match e {
                    dross_abi::Error::AccessDenied => EACCES,
                    dross_abi::Error::InvalidArgs => EINVAL,
                    _ => ENOMEM,
                })
        }
        11 => {
            let len = a[1].checked_add(4095).ok_or(EINVAL)? & !4095;
            unix::state(p)
                .file_copies
                .lock()
                .retain(|&start, length| start + *length <= a[0] || a[0].saturating_add(len) <= start);
            // Unmapping the middle of a mapping splits it, which can pass the kernel's mapping limit or quota.
            p.aspace
                .unmap_range(a[0], len)
                .map(|_| 0)
                .map_err(|e| match e {
                    dross_abi::Error::NoMemory => ENOMEM,
                    _ => EINVAL,
                })
        }
        // brk: no heap that way (musl falls back to mmap).
        12 => Ok(0),
        // mremap: shrinking in place, and growing by moving to new memory. A shared mapping can't move this way, since
        // what shares it holds the old memory; musl's realloc copes with being told so.
        25 => {
            const MREMAP_MAYMOVE: u64 = 1;
            let old = a[1].checked_add(4095).ok_or(EINVAL)? & !4095;
            let new = a[2].checked_add(4095).ok_or(EINVAL)? & !4095;
            if a[0] & 4095 != 0 || new == 0 || a[3] & !MREMAP_MAYMOVE != 0 {
                return Err(EINVAL);
            }
            if new <= old {
                if new < old {
                    p.aspace
                        .unmap_range(a[0] + new, old - new)
                        .map_err(|_| EINVAL)?;
                }
                return Ok(a[0]);
            }
            // musl probes the initial stack with nonmoving growth requests.
            // An unmapped source is EFAULT even when growth cannot move.
            let (memory, offset, flags, following) = p.aspace.lookup_mapping(a[0]).ok_or(EFAULT)?;
            if following < old {
                return Err(EFAULT);
            }
            if a[3] & MREMAP_MAYMOVE == 0 {
                return Err(ENOMEM);
            }
            if flags & crate::paging::FORK_SHARED != 0 {
                return Err(ENOMEM);
            }
            let moved = Arc::new(
                crate::memory::Memory::anonymous_paged_preemptible(new).map_err(|_| ENOMEM)?,
            );
            moved
                .copy_from(0, &memory, offset, old)
                .map_err(|_| ENOMEM)?;
            let at = p
                .aspace
                .map_restricted(moved, 0, new, 0, flags, vm::READ | vm::WRITE | vm::EXECUTE)
                .map_err(|_| ENOMEM)?;
            p.aspace.unmap_range(a[0], old).map_err(|_| EINVAL)?;
            Ok(at)
        }
        28 => madvise(p, a[0], a[1], a[2]),
        26 | 149 | 150 | 151 | 152 => Ok(0),
        // Threads and processes.
        56 => clone(p, f, a[0], a[1], a[2], a[3], a[4]),
        57 | 58 | 59 | 61 | 435 => Err(ENOSYS),
        // perf_event_open: there are no counters to read, as on a Linux built without them.
        298 => Err(ENOSYS),
        60 => exit_thread(),
        231 => {
            unix::state(p).exit_called.store(true, core::sync::atomic::Ordering::Release);
            sched::current_call()
                .exit(a[0] as i32 as i64, true)
                .map_err(call_errno)?;
            Ok(0)
        }
        39 => Ok(p.pid() as u64),
        110 => Ok(1),
        186 => Ok(sched::current().tid as u64),
        218 => {
            let me = sched::current();
            me.set_clear_tid(a[0]).map_err(|_| EFAULT)?;
            Ok(me.tid as u64)
        }
        158 => match a[0] {
            0x1002 => {
                sched::set_fs_base(a[1]).map_err(|_| EINVAL)?;
                Ok(0)
            }
            0x1003 => write_u64(
                p,
                a[1],
                sched::current()
                    .fs_base
                    .load(core::sync::atomic::Ordering::Relaxed),
            )
            .map(|_| 0),
            _ => Err(EINVAL),
        },
        202 => {
            let (addr, op, val) = (a[0], a[1] & 0x7f, a[2] as u32);
            match op {
                0 | 9 => {
                    let deadline = if a[3] == 0 {
                        u64::MAX
                    } else {
                        let ts = read_timespec(p, a[3])?;
                        if op == 9 {
                            // Absolute, on the monotonic clock (or realtime with FUTEX_CLOCK_REALTIME).
                            let now = if a[1] & 256 != 0 {
                                clock_ns(0)
                            } else {
                                time::now_ns()
                            };
                            time::tsc_at_ns(time::now_ns().saturating_add(ts.saturating_sub(now)))
                        } else {
                            time::tsc_at_ns(time::now_ns().saturating_add(ts))
                        }
                    };
                    futex_wait(p, addr, val, deadline)
                }
                1 | 10 => futex_wake(p, addr, a[2]),
                // Requeue: wake the waiters instead of moving them (a spurious wakeup is allowed).
                3 | 4 => futex_wake(p, addr, u64::MAX),
                // Wake-op: the operation on the second word isn't done; wake both sets.
                5 => Ok(futex_wake(p, addr, a[2])? + futex_wake(p, a[4], a[3])?),
                _ => Err(ENOSYS),
            }
        }
        273 => Ok(0),
        // reboot: restart resets the machine; the Ctrl-Alt-Del settings are accepted. RESTART2's argument names
        // the reboot mode, as Linux's reboot-mode drivers take it: `bootloader` stops in the bootloader.
        169 => {
            if unix::state(p).credentials.lock().uid[1] != 0 {
                return Err(1);
            }
            if a[0] != 0xfee1_dead {
                return Err(EINVAL);
            }
            match a[2] as u32 {
                0x0123_4567 => {
                    crate::qemu::reset(&alloc::format!("reboot by {}", p.name), dross_rt::abi::restart::NORMAL)
                }
                0xa1b2_c3d4 => {
                    let restart = match read_cstr(p, a[3], 64)?.as_str() {
                        "bootloader" => dross_rt::abi::restart::BOOTLOADER,
                        _ => return Err(EINVAL),
                    };
                    crate::qemu::reset(&alloc::format!("reboot bootloader by {}", p.name), restart)
                }
                // LINUX_REBOOT_CMD_POWER_OFF
                0x4321_fedc => crate::qemu::power_off(&alloc::format!("poweroff by {}", p.name)),
                0x89ab_cdef | 0 => Ok(0),
                _ => Err(EINVAL),
            }
        }
        // fsync, fdatasync, sync, syncfs: files live in memory.
        74 | 75 | 162 | 306 => Ok(0),
        274 | 334 => Err(ENOSYS),
        // musl registers PRIVATE_EXPEDITED before publishing dynamic TLS.
        // A native acknowledged barrier orders every CPU running this process.
        324 => match a[0] {
            0 => Ok(8 | 16),
            8 => dross_rt::sys::process_barrier(p.handle())
                .map(|_| 0)
                .map_err(|_| EFAULT),
            16 => Ok(0),
            _ => Err(EINVAL),
        },
        24 => {
            sched::request_resched();
            Ok(0)
        }
        203 | 204 => {
            let id = a[0] as u32;
            let thread = if id == 0 { Some(sched::current()) }
                else if id == p.pid() { p.first_thread() }
                else { sched::known(id).or_else(|| crate::process::find(id).and_then(|p| p.first_thread())) }
                .filter(|t| !t.killed()).ok_or(3i64)?;
            if n == 203 {
                let target = thread.process.as_ref().ok_or(3i64)?;
                let uid = unix::state(p).credentials.lock().uid[1];
                let owner = unix::state(target).credentials.lock().uid;
                if uid != 0 && uid != owner[0] && uid != owner[1] { return Err(1); }
                if a[1] == 0 { return Err(EINVAL); }
                let bytes = read_user(p, a[2], a[1].min(8))?;
                let mut mask = [0u8; 8];
                mask[..bytes.len()].copy_from_slice(&bytes);
                thread.set_affinity(u64::from_le_bytes(mask)).map_err(|e| match e {
                    dross_abi::Error::NoMemory => ENOMEM,
                    dross_abi::Error::NotFound => 3,
                    _ => EINVAL,
                })?;
                Ok(0)
            } else {
                if a[1] < 8 { return Err(EINVAL); }
                let mask = thread.affinity().map_err(|_| 3i64)?;
                write_user(p, a[2], &mask.to_le_bytes())?;
                Ok(8)
            }
        }
        309 => {
            let c = cpu::this().index as u32;
            if a[0] != 0 {
                write_u32(p, a[0], c)?;
            }
            if a[1] != 0 {
                write_u32(p, a[1], 0)?;
            }
            Ok(0)
        }
        // Time.
        228 => {
            // CPU time. Other threads' current slices aren't counted until they next switch.
            let ns = match a[0] {
                2 => time::tsc_to_ns(p.cpu_tsc() + sched::uncounted_tsc()),
                3 => time::tsc_to_ns(sched::current().cpu_time_ns() + sched::uncounted_tsc()),
                clock => clock_ns(clock),
            };
            write_user(p, a[1], &timespec(ns)).map(|_| 0)
        }
        // clock_settime: the clock comes from the hardware.
        227 => Err(1),
        229 => {
            if a[1] != 0 {
                write_user(p, a[1], &timespec(1))?;
            }
            Ok(0)
        }
        96 => {
            let ns = clock_ns(0);
            let mut tv = [0u8; 16];
            tv[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
            tv[8..].copy_from_slice(&(ns / 1000 % 1_000_000).to_le_bytes());
            write_user(p, a[0], &tv).map(|_| 0)
        }
        201 => {
            let s = clock_ns(0) / 1_000_000_000;
            if a[0] != 0 {
                write_u64(p, a[0], s)?;
            }
            Ok(s)
        }
        35 | 230 => {
            let (ts, abs, clock) = if n == 35 {
                (a[0], false, 1)
            } else {
                (a[2], a[1] & 1 != 0, a[0])
            };
            let t = read_timespec(p, ts)?;
            let now = clock_ns(clock);
            let wait = if abs { t.saturating_sub(now) } else { t };
            match sched::sleep_ns(wait) {
                Ok(()) => Ok(0),
                Err(_) => Err(EINTR),
            }
        }
        // Identity and limits.
        102 | 104 | 107 | 108 | 111 | 112 | 109 | 105 | 106 | 115 => Ok(0),
        63 => write_user(p, a[0], &utsname(&HOSTNAME.lock())).map(|_| 0),
        97 | 302 => {
            let (res, new, old) = if n == 97 {
                (a[0], 0, a[1])
            } else {
                (a[1], a[2], a[3])
            };
            let _ = new;
            if old != 0 {
                let (cur, max) = match res {
                    3 => (8u64 << 20, u64::MAX),
                    7 => (1024, 4096),
                    _ => (u64::MAX, u64::MAX),
                };
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&cur.to_le_bytes());
                b[8..].copy_from_slice(&max.to_le_bytes());
                write_user(p, old, &b)?;
            }
            Ok(0)
        }
        160 => Ok(0),
        // getrusage: of the process, or of the children it waited for.
        98 => {
            let cpu = match a[0] as i32 {
                0 => p.cpu_tsc(),
                -1 => unix::state(p).children_cpu.load(core::sync::atomic::Ordering::Relaxed),
                _ => 0,
            };
            write_user(p, a[1], &rusage(cpu)).map(|_| 0)
        }
        // sysinfo.
        99 => {
            let mut info = [0u8; 112];
            let total = crate::mem::total_bytes();
            info[..8].copy_from_slice(&(time::now_ns() / 1_000_000_000).to_le_bytes());
            info[32..40].copy_from_slice(&total.to_le_bytes());
            info[40..48].copy_from_slice(&crate::mem::free_bytes().to_le_bytes());
            info[104..108].copy_from_slice(&1u32.to_le_bytes());
            write_user(p, a[0], &info).map(|_| 0)
        }
        // times, in the 100 Hz clock ticks Linux always reports.
        100 => {
            let mut ticks = [0u8; 32];
            ticks[..8].copy_from_slice(&(time::tsc_to_ns(p.cpu_tsc()) / 10_000_000).to_le_bytes());
            let children = unix::state(p).children_cpu.load(core::sync::atomic::Ordering::Relaxed);
            ticks[16..24].copy_from_slice(&(time::tsc_to_ns(children) / 10_000_000).to_le_bytes());
            if a[0] != 0 {
                write_user(p, a[0], &ticks)?;
            }
            Ok(time::now_ns() / 10_000_000)
        }
        157 => Ok(0),
        // Extended attributes: no filesystem here keeps any, which programs handle as ENOTSUP and not as ENOSYS.
        188..=199 => Err(95),
        318 => {
            let len = a[1].min(1 << 20) as usize;
            let mut b = alloc::vec![0u8; len];
            random_bytes(&mut b);
            write_user(p, a[0], &b)?;
            Ok(len as u64)
        }
        _ => {
            crate::println!("{}: Linux system call {} not supported", p.name, n);
            Err(ENOSYS)
        }
    }
}

/// A `struct rusage` holding time on a CPU, which isn't divided between user and kernel, so it all counts as user time.
fn rusage(cpu_tsc: u64) -> [u8; 144] {
    let ns = time::tsc_to_ns(cpu_tsc);
    let mut usage = [0u8; 144];
    usage[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    usage[8..16].copy_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
    usage
}

#[cfg(target_arch = "riscv64")]
fn sys_icache(p: &Process, start: u64, end: u64) -> R {
    dross_rt::sys::process_icache(p.handle(), start, end)
        .map(|_| 0)
        .map_err(|error| match error {
            dross_abi::Error::InvalidArgs => EINVAL,
            _ => EFAULT,
        })
}

pub(crate) fn utsname(hostname: &[u8]) -> [u8; 390] {
    let mut output = [0; 390];
    for (index, value) in [
        b"Linux".as_slice(),
        hostname,
        b"6.12.0-dross",
        b"#1 SMP dross",
        crate::cpu::PLATFORM,
        b"(none)",
    ]
    .iter()
    .enumerate()
    {
        let length = value.len().min(64);
        output[index * 65..index * 65 + length].copy_from_slice(&value[..length]);
    }
    output
}

#[cfg(test)]
mod error_tests {
    use super::*;
    #[test]
    fn negative_transport_errno_is_normalized_before_linux_return() {
        for error in [EFAULT, EIO, ENOMEM, EINVAL, EINTR] {
            assert_eq!(call_errno(-error), error);
            assert_eq!(-call_errno(-error), -error);
            assert_eq!(call_errno(error), error);
        }
        assert_eq!(call_errno(i64::MIN), EIO);
    }
}
