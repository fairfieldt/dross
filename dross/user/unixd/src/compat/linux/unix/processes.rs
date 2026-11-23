use super::*;
use crate::memory::Memory;
use alloc::collections::BTreeMap;

static PROCESSES: Mutex<BTreeMap<u32, Weak<Process>>> = Mutex::new(BTreeMap::new());
/// Whether a Unix process's pid means anything: until its parent has waited for it. Its reaper may hold it a little longer.
pub fn not_reaped(pid: u32) -> bool {
    PROCESSES.lock().contains_key(&pid)
}
pub(super) fn track(p: &Arc<Process>) {
    if state(p).registered.load(Ordering::Acquire) {
        return;
    }
    let mut processes = PROCESSES.lock();
    if !state(p).registered.load(Ordering::Relaxed) {
        processes.insert(p.pid(), Arc::downgrade(p));
        state(p).registered.store(true, Ordering::Release);
    }
}
pub fn signal_group(group: u32, sig: u32) {
    let procs: Vec<_> = PROCESSES
        .lock()
        .values()
        .filter_map(Weak::upgrade)
        .collect();
    for p in procs {
        if pgid(&p) == group {
            super::signals::send(&p, sig);
        }
    }
}
pub(super) fn group_in_session(group: u32, session: u32) -> bool {
    PROCESSES
        .lock()
        .values()
        .filter_map(Weak::upgrade)
        .any(|p| pgid(&p) == group && sid(&p) == session)
}
fn inherit(parent: &Arc<Process>, child: &Arc<Process>) {
    let src = state(parent);
    let dst = state(child);
    linux(child).files.inherit(&linux(parent).files);
    *linux(child).sigactions.lock() = *linux(parent).sigactions.lock();
    *dst.cwd.lock() = src.cwd.lock().clone();
    *dst.credentials.lock() = src.credentials.lock().clone();
    dst.mask
        .store(src.mask.load(Ordering::Relaxed), Ordering::Relaxed);
    *dst.parent.lock() = Arc::downgrade(parent);
    dst.pgid.store(pgid(parent), Ordering::Relaxed);
    dst.sid.store(sid(parent), Ordering::Relaxed);
    *dst.ctty.lock() = src.ctty.lock().clone();
    *dst.cmdline.lock() = src.cmdline.lock().clone();
    *dst.ssh_from.lock() = src.ssh_from.lock().clone();
    *dst.auxv.lock() = src.auxv.lock().clone();
    *dst.exe.lock() = src.exe.lock().clone();
    *dst.file_copies.lock() = src.file_copies.lock().clone();
    dst.nice.store(src.nice.load(Ordering::Relaxed), Ordering::Relaxed);
}
/// The processes that getpriority and setpriority name: PRIO_PROCESS, PRIO_PGRP or PRIO_USER, and who (0 for the caller's).
fn priority_targets(p: &Arc<Process>, which: u64, who: u64) -> Result<Vec<Arc<Process>>, Errno> {
    const ESRCH: Errno = 3;
    let who = u32::try_from(who).map_err(|_| ESRCH)?;
    let all = || -> Vec<Arc<Process>> { PROCESSES.lock().values().filter_map(Weak::upgrade).collect() };
    let targets: Vec<_> = match which {
        0 if who == 0 => alloc::vec![p.clone()],
        0 => all().into_iter().filter(|q| q.pid() == who).collect(),
        1 => {
            let group = if who == 0 { pgid(p) } else { who };
            all().into_iter().filter(|q| pgid(q) == group).collect()
        }
        2 => {
            let user = if who == 0 { state(p).credentials.lock().uid[0] } else { who };
            all().into_iter().filter(|q| state(q).credentials.lock().uid[0] == user).collect()
        }
        _ => return Err(EINVAL),
    };
    if targets.is_empty() { Err(ESRCH) } else { Ok(targets) }
}
fn fork(p: &Arc<Process>, f: &Frame, stack: u64, shared: bool) -> R {
    // Only the calling thread goes on in the child, as on Linux. Memory other threads are changing meanwhile is as
    // undefined as it is there: a program makes what its child needs consistent with pthread_atfork or by using exec.
    {
        let mut processes = PROCESSES.lock();
        processes.retain(|_, p| p.strong_count() != 0);
        if processes.len() >= 256 {
            return Err(EAGAIN);
        }
    }
    let child = Process::new_linux(&p.name).map_err(|_| ENOMEM)?;
    if shared {
        p.aspace.vfork_into(&child.aspace)
    } else {
        p.aspace.fork_into(&child.aspace, child.account.clone())
    }
    .map_err(|_| ENOMEM)?;
    let gate = if shared {
        Some(Arc::new(WaitCell::new(false)))
    } else {
        None
    };
    *state(&child).vfork.lock() = gate.clone();
    inherit(p, &child);
    let regs = f
        .child(stack, sched::current().fs_base.load(Ordering::Relaxed))
        .words();
    // Parent and child have independent address spaces, fd tables and TLS storage.
    // Schedule on this CPU so registry/parent linkage is installed before user code.
    let thread = sched::spawn_with(
        child.clone(),
        cpu::index(),
        regs,
        sched::current().fs_base.load(Ordering::Relaxed),
    )
    .map_err(|_| ENOMEM)?;
    sched::copy_fpu_to(&thread);
    thread
        .linux_signals
        .lock()
        .fork_from(&sched::current().linux_signals.lock());
    *thread.linux_name.lock() = *sched::current().linux_name.lock();
    state(p).children.update(|v| v.push(child.clone()));
    track(p);
    track(&child);
    sched::publish(&thread);
    if let Some(gate) = gate {
        while !gate.with(|ready| *ready) {
            if gate
                .wait(u64::MAX, |ready| if *ready { Some(()) } else { None })
                .is_err()
            {
                if sched::current().killed() {
                    return Err(EINTR);
                }
                // Defer parent signal delivery until the child detaches/exits.
                sched::schedule();
            }
        }
    }
    Ok(child.pid() as u64)
}
fn string_array(p: &Process, ptr: u64) -> Result<Vec<u8>, Errno> {
    let mut out = Vec::new();
    if ptr == 0 {
        return Ok(out);
    }
    for i in 0..4096 {
        let at = read_u64(p, ptr.checked_add(i * 8).ok_or(EFAULT)?)?;
        if at == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&read_cbytes(p, at, 128 * 1024 - out.len())?);
        out.push(0);
        if out.len() >= 128 * 1024 {
            return Err(7);
        }
    }
    Err(7)
}
/// Ends the process's other threads, for exec, which replaces what they run in.
fn stop_other_threads(p: &Arc<Process>) -> Result<(), Errno> {
    let me = sched::current();
    p.kill_other_threads(&me);
    while p.live_threads() != 1 {
        if me.killed() {
            return Err(EINTR);
        }
        let _ = sched::sleep_ns(100_000);
    }
    Ok(())
}
fn exec(p: &Arc<Process>, frame: &mut Frame, a: [u64; 6]) -> R {
    let path = read_cstr(p, a[0], 4096)?;
    let mut argv = string_array(p, a[1])?;
    let envp = string_array(p, a[2])?;
    let mut path = super::files::absolute(p, &path);
    // AT_EXECFN: the path as given, also for a script.
    let execfn = path.clone();
    let (mut image, mut len) = vfs::executable(p, &path)?;
    let start = |image: &Memory, len: u64| -> Result<Vec<u8>, Errno> {
        let mut head = alloc::vec![0; len.min(256) as usize];
        image.read(0, &mut head).map_err(|_| EFAULT)?;
        Ok(head)
    };
    let mut contents = start(&image, len)?;
    // Interpret at most four shebang layers. Preserve argv[1..], replacing argv[0].
    for _ in 0..4 {
        if !contents.starts_with(b"#!") {
            break;
        }
        let line = contents.split(|&b| b == b'\n').next().ok_or(8)?;
        let line = core::str::from_utf8(&line[2..]).map_err(|_| 8i64)?.trim();
        let mut words = line.splitn(2, |c: char| c.is_whitespace());
        let interpreter = words.next().filter(|s| s.starts_with('/')).ok_or(8)?;
        let mut replacement = Vec::new();
        replacement.extend_from_slice(interpreter.as_bytes());
        replacement.push(0);
        if let Some(arg) = words.next().map(str::trim).filter(|s| !s.is_empty()) {
            replacement.extend_from_slice(arg.as_bytes());
            replacement.push(0);
        }
        replacement.extend_from_slice(path.as_bytes());
        replacement.push(0);
        if let Some(at) = argv.iter().position(|&b| b == 0) {
            replacement.extend_from_slice(&argv[at + 1..]);
        }
        argv = replacement;
        path = String::from(interpreter);
        (image, len) = vfs::executable(p, &path)?;
        contents = start(&image, len)?;
    }
    if contents.starts_with(b"#!") {
        return Err(40);
    }
    let (loaded, entry, sp) = super::super::exec::load(
        &image,
        execfn.as_bytes(),
        &argv,
        &envp,
        {
            let c = state(p).credentials.lock();
            [
                c.uid[0] as u64,
                c.uid[1] as u64,
                c.gid[0] as u64,
                c.gid[1] as u64,
            ]
        },
        Some(p.account.clone()),
    )
    // A missing interpreter is ENOENT, as on Linux.
    .map_err(|e| {
        if e == dross_abi::Error::NotFound {
            ENOENT
        } else {
            8
        }
    })?;
    // Nothing changes until the full image has been validated and loaded.
    stop_other_threads(p)?;
    p.aspace.replace_from(&loaded.aspace).map_err(|_| EFAULT)?;
    // A vfork parent resumes only after the kernel acknowledges replacement.
    linux(p).files.exec_close();
    for action in linux(p).sigactions.lock().iter_mut() {
        if action[0] != 1 {
            *action = [0; 4];
        }
    }
    sched::current().linux_signals.lock().exec();
    *sched::current().linux_name.lock() = [0; 16];
    *state(p).cmdline.lock() = argv;
    // A program started with SSH_CLIENT is in an SSH login; one started without it keeps its parent's answer.
    if let Some(address) = super::ssh_client(&envp) {
        *state(p).ssh_from.lock() = Some(address);
    }
    *state(p).auxv.lock() = state(&loaded).auxv.lock().clone();
    state(p).file_copies.lock().clear();
    *state(p).exe.lock() = vfs::lookup(&path, true).map_or(path, |(resolved, _)| resolved);
    sched::set_fs_base(0).map_err(|_| EFAULT)?;
    sched::current().clear_tid.store(0, Ordering::Relaxed);
    *frame = Frame::for_exec(entry, sp, 0);
    Ok(0)
}
/// waitid: the same search as wait, with its answer as a siginfo.
fn waitid(p: &Arc<Process>, a: [u64; 6]) -> R {
    const P_ALL: u64 = 0;
    const P_PID: u64 = 1;
    const P_PGID: u64 = 2;
    const WEXITED: u64 = 4;
    const WNOWAIT: u64 = 0x0100_0000;
    let wanted = match a[0] {
        P_ALL => -1,
        P_PID => a[1] as i32,
        P_PGID => -(a[1] as i32),
        _ => return Err(EINVAL),
    };
    let options = a[3];
    if options & !(1 | 2 | WEXITED | 8 | WNOWAIT) != 0 || options & (2 | WEXITED | 8) == 0 {
        return Err(EINVAL);
    }
    // wait always takes those that have exited. Asking only for others isn't something this finds.
    if options & WEXITED == 0 {
        return Err(EINVAL);
    }
    let Some((pid, status, cpu)) = wait_for(p, wanted, options & (1 | 2 | 8), options & WNOWAIT != 0)?
    else {
        if a[2] != 0 {
            write_user(p, a[2], &[0; 128])?;
        }
        return Ok(0);
    };
    if a[2] != 0 {
        let (code, value) = if status & 0x7f == 0 {
            (1, (status >> 8) & 0xff)
        } else if status & 0xff == 0x7f {
            (5, (status >> 8) & 0xff)
        } else if status == 0xffff {
            (6, 18)
        } else {
            (2, status & 0x7f)
        };
        let mut info = [0u8; 128];
        info[..4].copy_from_slice(&17i32.to_le_bytes());
        info[8..12].copy_from_slice(&(code as i32).to_le_bytes());
        info[16..20].copy_from_slice(&pid.to_le_bytes());
        info[24..28].copy_from_slice(&value.to_le_bytes());
        write_user(p, a[2], &info)?;
    }
    if a[4] != 0 {
        write_user(p, a[4], &super::super::rusage(cpu))?;
    }
    Ok(0)
}
fn wait(p: &Arc<Process>, a: [u64; 6]) -> R {
    if a[2] & !0xb != 0 {
        return Err(EINVAL);
    }
    let Some((pid, status, cpu)) = wait_for(p, a[0] as i32, a[2], false)? else {
        return Ok(0);
    };
    if a[1] != 0 {
        write_u32(p, a[1], status)?;
    }
    if a[3] != 0 {
        write_user(p, a[3], &super::super::rusage(cpu))?;
    }
    Ok(pid as u64)
}
/// A child that matches and has something to report: its pid, wait status and, if it has ended, the CPU time of it and of the
/// children it waited for. `None` with WNOHANG if none yet. `peek` leaves it to be asked about again.
fn wait_for(
    p: &Arc<Process>,
    wanted: i32,
    options: u64,
    peek: bool,
) -> Result<Option<(u32, u32, u64)>, Errno> {
    loop {
        let result = state(p).children.with(|children| {
            let mut any = false;
            for child in children.iter() {
                let group = state(child).pgid.load(Ordering::Relaxed);
                if wanted > 0 && child.pid() != wanted as u32
                    || wanted == 0 && group != pgid(p)
                    || wanted < -1 && group != wanted.unsigned_abs()
                {
                    continue;
                }
                any = true;
                if let Some(code) = child.exit.with(|exit| *exit) {
                    return Ok(Some((child.pid(), code, true)));
                }
                let event = state(child).wait_event.load(Ordering::Acquire);
                if event != 0
                    && (event == 0xffff && options & 8 != 0 || event != 0xffff && options & 2 != 0)
                {
                    return Ok(Some((child.pid(), event as i64, false)));
                }
            }
            if any { Ok(None) } else { Err(10i64) }
        })?;
        if let Some((pid, code, exited)) = result {
            // Validate output before consuming the zombie.
            let (signal, cpu) = state(p).children.with(|v| {
                v.iter().find(|c| c.pid() == pid).map_or((0, 0), |c| {
                    let cpu = if exited { c.cpu_tsc() + state(c).children_cpu.load(Ordering::Relaxed) } else { 0 };
                    let mut signal = state(c).term_signal.load(Ordering::Relaxed);
                    // Ended from outside with SIGKILL's code (128 + 9), as the kernel ends a process whose page fault
                    // it can't pay for: a parent sees SIGKILL, as it would see Linux's out-of-memory killer.
                    if signal == 0 && exited && code == 137 && !state(c).exit_called.load(Ordering::Acquire) {
                        signal = 9;
                    }
                    (signal, cpu)
                })
            });
            let status = if !exited {
                code as u32
            } else if signal != 0 {
                signal
            } else {
                (code as u32 & 255) << 8
            };
            if peek {
                return Ok(Some((pid, status, cpu)));
            }
            if exited {
                state(p).children_cpu.fetch_add(cpu, Ordering::Relaxed);
                state(p)
                    .children
                    .update(|v| v.retain(|child| child.pid() != pid));
                PROCESSES.lock().remove(&pid);
            } else {
                state(p).children.with(|v| {
                    if let Some(child) = v.iter().find(|c| c.pid() == pid) {
                        state(child).wait_event.store(0, Ordering::Release);
                    }
                });
            }
            return Ok(Some((pid, status, cpu)));
        }
        if options & 1 != 0 {
            return Ok(None);
        }
        if super::interrupted(p) {
            return Err(EINTR);
        }
        // Bounded sleep handles both child exits and signals; no lost wakeups.
        sched::sleep_ns(1_000_000).map_err(|_| EINTR)?;
    }
}
const PR_SET_NAME: u64 = 15;
const PR_GET_NAME: u64 = 16;
pub fn dispatch(p: &Arc<Process>, f: &mut Frame, n: u64, a: [u64; 6]) -> Option<R> {
    if n == 56 && a[0] & 0x10000 != 0 {
        return None;
    }
    if n == 157 && !matches!(a[0], PR_SET_NAME | PR_GET_NAME) {
        return None;
    }
    if !matches!(n, 56..=59 | 61 | 62 | 109..=112 | 121 | 124 | 140 | 141 | 157 | 200 | 234 | 247) {
        return None;
    }
    Some(inner(p, f, n, a))
}
fn inner(p: &Arc<Process>, f: &mut Frame, n: u64, a: [u64; 6]) -> R {
    match n {
        157 if a[0] == PR_SET_NAME => {
            // A longer name is cut to fit, so it needn't end within this.
            let mut name = [0; 16];
            for (at, byte) in name[..15].iter_mut().enumerate() {
                *byte = read_user(p, a[1] + at as u64, 1)?[0];
                if *byte == 0 {
                    break;
                }
            }
            *sched::current().linux_name.lock() = name;
            Ok(0)
        }
        157 => {
            let mut name = *sched::current().linux_name.lock();
            if name[0] == 0 {
                let program = procfs::comm(p);
                let length = program.len().min(15);
                name[..length].copy_from_slice(&program.as_bytes()[..length]);
            }
            write_user(p, a[1], &name)?;
            Ok(0)
        }
        // getpriority: the lowest nice value among them, as 20 - nice, which libc turns back.
        140 => {
            track(p);
            let targets = priority_targets(p, a[0], a[1])?;
            let nice = targets.iter().map(|q| state(q).nice.load(Ordering::Relaxed)).min().unwrap();
            Ok((20 - nice) as u64)
        }
        // setpriority: only root may lower a nice value, or change another user's.
        141 => {
            track(p);
            let targets = priority_targets(p, a[0], a[1])?;
            let nice = (a[2] as i32).clamp(-20, 19);
            let euid = state(p).credentials.lock().uid[1];
            for q in &targets {
                if euid != 0 && (state(q).credentials.lock().uid[0] != euid || nice < state(q).nice.load(Ordering::Relaxed)) {
                    return Err(if nice < state(q).nice.load(Ordering::Relaxed) { EACCES } else { 1 });
                }
            }
            for q in &targets {
                state(q).nice.store(nice, Ordering::Relaxed);
            }
            Ok(0)
        }
        57 => fork(p, f, 0, false),
        58 => fork(p, f, 0, true),
        56 if a[0] & 0x10000 == 0 => {
            // Only the vfork/posix_spawn process-clone shape is supported.
            if a[0] & !0x4111 != 0 {
                Err(EINVAL)
            } else {
                fork(p, f, a[1], a[0] & 0x100 != 0)
            }
        }
        59 => exec(p, f, a),
        61 => wait(p, a),
        247 => waitid(p, a),
        110 => Ok(state(p).parent.lock().upgrade().map_or(1, |p| p.pid()) as u64),
        109 => {
            track(p);
            if a[0] > i32::MAX as u64 || a[1] > i32::MAX as u64 {
                return Err(EINVAL);
            }
            let target = if a[0] == 0 {
                p.clone()
            } else {
                PROCESSES
                    .lock()
                    .get(&(a[0] as u32))
                    .and_then(Weak::upgrade)
                    .ok_or(3)?
            };
            if target.pid() != p.pid()
                && state(&target)
                    .parent
                    .lock()
                    .upgrade()
                    .is_none_or(|parent| parent.pid() != p.pid())
            {
                return Err(3);
            }
            let session = sid(p);
            let group = if a[1] == 0 { target.pid() } else { a[1] as u32 };
            if sid(&target) != session
                || state(&target).sid.load(Ordering::Relaxed) == target.pid()
                || group != target.pid() && !group_in_session(group, session)
            {
                return Err(1);
            }
            state(&target).pgid.store(group, Ordering::Relaxed);
            Ok(0)
        }
        111 => Ok(pgid(p) as u64),
        121 | 124 => {
            track(p);
            let target = if a[0] == 0 {
                p.clone()
            } else {
                PROCESSES
                    .lock()
                    .get(&(a[0] as u32))
                    .and_then(Weak::upgrade)
                    .ok_or(3)?
            };
            Ok(if n == 121 {
                pgid(&target)
            } else {
                sid(&target)
            } as u64)
        }
        112 => {
            // Native-spawned Linux programs start without a Unix session. A Unix
            // process group leader cannot create a second session afterwards.
            if state(p).sid.load(Ordering::Relaxed) != 0 && pgid(p) == p.pid() {
                return Err(1);
            }
            state(p).sid.store(p.pid(), Ordering::Relaxed);
            state(p).pgid.store(p.pid(), Ordering::Relaxed);
            *state(p).ctty.lock() = None;
            track(p);
            Ok(p.pid() as u64)
        }
        // tkill and tgkill: one thread.
        200 | 234 => {
            let (group, tid, sig) = if n == 234 {
                (Some(a[0] as u32), a[1] as u32, a[2] as u32)
            } else {
                (None, a[0] as u32, a[1] as u32)
            };
            if sig > 64 {
                return Err(EINVAL);
            }
            track(p);
            let found = PROCESSES
                .lock()
                .values()
                .filter_map(Weak::upgrade)
                .find_map(|t| {
                    if group.is_some_and(|g| g != t.pid()) {
                        return None;
                    }
                    t.thread_with_tid(tid).map(|thread| (t, thread))
                });
            let (target, thread) = found.ok_or(3i64)?;
            let uid = state(p).credentials.lock().uid[1];
            if uid != 0 && uid != state(&target).credentials.lock().uid[0] {
                return Err(1);
            }
            if sig != 0 {
                super::signals::send_thread(&target, &thread, sig);
            }
            Ok(0)
        }
        62 => {
            let sig = a[1] as u32;
            if sig > 64 {
                Err(EINVAL)
            } else {
                track(p);
                let target = a[0] as i32;
                // PID 1 is init, which isn't a Linux program here: as with BusyBox's, SIGTERM asks it to reboot
                // and SIGUSR2 to power off.
                if n == 62 && target == 1 {
                    if state(p).credentials.lock().uid[1] != 0 {
                        return Err(1);
                    }
                    if sig == 15 {
                        return crate::qemu::end_session(&alloc::format!("reboot by {}", p.name), dross_rt::unix_power::Action::Restart);
                    }
                    if sig == 12 {
                        return crate::qemu::end_session(&alloc::format!("poweroff by {}", p.name), dross_rt::unix_power::Action::PowerOff);
                    }
                    return Ok(0);
                }
                let targets: Vec<_> = PROCESSES
                    .lock()
                    .values()
                    .filter_map(Weak::upgrade)
                    .filter(|t| {
                        if target > 0 {
                            t.pid() == target as u32
                        } else {
                            pgid(t)
                                == if target == 0 {
                                    pgid(p)
                                } else {
                                    target.unsigned_abs()
                                }
                        }
                    })
                    .collect();
                if targets.is_empty() {
                    Err(3)
                } else {
                    let uid = state(p).credentials.lock().uid[1];
                    let mut allowed = false;
                    for t in targets {
                        if uid == 0 || uid == state(&t).credentials.lock().uid[0] {
                            allowed = true;
                            if sig != 0 {
                                super::signals::send(&t, sig);
                            }
                        }
                    }
                    if allowed { Ok(0) } else { Err(1) }
                }
            }
        }
        _ => Err(ENOSYS),
    }
}
