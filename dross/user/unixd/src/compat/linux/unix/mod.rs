//! Opt-in Unix personality extensions. Default hardware boots retain the original ABI.
pub mod channel;
pub mod entropy;
pub mod epoll;
pub mod fifo;
pub mod files;
pub mod locks;
pub mod mount;
mod multiplex;
pub mod links;
pub mod net;
pub mod netlink;
mod processes;
pub(crate) mod procfs;
pub mod pty;
mod ramfs_quota;
pub mod signals;
pub mod crash;
pub mod timerfd;
pub mod tun;
pub mod vfs;

pub use signals::ThreadSignals;

use super::*;
use alloc::{
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use crate::compat::lock::Mutex;

pub struct State {
    pub registered: AtomicBool,
    pub vfork: Mutex<Option<Arc<WaitCell<bool>>>>,
    /// The exec that ends a vfork is on its way: the next call, which only the new image can make, is free of its limits.
    pub vfork_ending: AtomicBool,
    pub cwd: Mutex<String>,
    pub mask: AtomicU32,
    pub credentials: Mutex<Credentials>,
    pub parent: Mutex<Weak<Process>>,
    pub children: WaitCell<Vec<Arc<Process>>>,
    /// CPU time of the children waited for, and theirs.
    pub children_cpu: AtomicU64,
    /// Where private copies of files are mapped, by address and length. `madvise` leaves them.
    pub file_copies: Mutex<alloc::collections::BTreeMap<u64, u64>>,
    pub pgid: AtomicU32,
    pub sid: AtomicU32,
    pub pending: AtomicU64,
    pub term_signal: AtomicU32,
    /// It ended itself with exit_group, so its code is its exit status. Otherwise it was ended from outside: by the
    /// kernel for memory it couldn't be given on a fault, or by a native service, with SIGKILL's code.
    pub exit_called: AtomicBool,
    pub wait_event: AtomicU32,
    pub stopped: WaitCell<bool>,
    pub ctty: Mutex<Option<Arc<pty::Pty>>>,
    pub alarm: Mutex<signals::Alarm>,
    /// `ITIMER_VIRTUAL` and `ITIMER_PROF`.
    pub cpu_timers: Mutex<[signals::CpuTimer; 2]>,
    /// What it was started as, for /proc: NUL-separated arguments, and the program's path.
    pub cmdline: Mutex<Vec<u8>>,
    /// Where its SSH login came from: SSH_CLIENT's address in the environment of its last exec, or its parent's. Only
    /// for the question a grant puts to the user (`origin`), never trusted.
    pub ssh_from: Mutex<Option<String>>,
    /// The exact auxiliary vector installed by exec, including AT_NULL.
    pub auxv: Mutex<Vec<u8>>,
    pub exe: Mutex<String>,
    /// The nice value setpriority gave it, -20 to 19. The kernel's scheduler has no priorities, so nothing else reads it.
    pub nice: core::sync::atomic::AtomicI32,
    /// System calls this process made, for /proc/PID/status: unixd's own time is spent serving them, so this is what
    /// tells which program keeps it busy.
    pub syscalls: core::sync::atomic::AtomicU64,
}
#[derive(Clone)]
pub struct Credentials {
    pub uid: [u32; 3],
    pub gid: [u32; 3],
    pub groups: Vec<u32>,
}
impl State {
    pub fn new() -> Self {
        Self {
            registered: AtomicBool::new(false),
            vfork: Mutex::new(None),
            vfork_ending: AtomicBool::new(false),
            cwd: Mutex::new(String::from("/")),
            mask: AtomicU32::new(0o022),
            credentials: Mutex::new(Credentials {
                uid: [0; 3],
                gid: [0; 3],
                groups: Vec::new(),
            }),
            parent: Mutex::new(Weak::new()),
            children: WaitCell::new(Vec::new()),
            children_cpu: AtomicU64::new(0),
            file_copies: Mutex::new(alloc::collections::BTreeMap::new()),
            pgid: AtomicU32::new(0),
            sid: AtomicU32::new(0),
            pending: AtomicU64::new(0),
            term_signal: AtomicU32::new(0),
            exit_called: AtomicBool::new(false),
            wait_event: AtomicU32::new(0),
            stopped: WaitCell::new(false),
            ctty: Mutex::new(None),
            alarm: Mutex::new(signals::Alarm::new()),
            cpu_timers: Mutex::new([signals::CpuTimer::new(), signals::CpuTimer::new()]),
            cmdline: Mutex::new(Vec::new()),
            auxv: Mutex::new(Vec::new()),
            ssh_from: Mutex::new(None),
            exe: Mutex::new(String::new()),
            nice: core::sync::atomic::AtomicI32::new(0),
            syscalls: core::sync::atomic::AtomicU64::new(0),
        }
    }
}

pub fn state(p: &Process) -> &State {
    &linux(p).unix
}
/// Where a program asking for a grant came from, for the question the user is asked (dross_rt::shell_grant::Origin):
/// an SSH login and its address, the desktop's terminal (a controlling terminal without SSH), or neither, with the
/// program's name and its parents', nearest first, at most eight.
pub fn origin(p: &Process) -> dross_rt::shell_grant::Origin {
    use dross_rt::shell_grant::{Origin, OriginKind};
    let address = state(p).ssh_from.lock().clone();
    let kind = if address.is_some() {
        OriginKind::Ssh
    } else if state(p).ctty.lock().is_some() {
        OriginKind::Terminal
    } else {
        OriginKind::Other
    };
    // Each name as one word of the list.
    let name = |q: &Process| -> String {
        let name: String = procfs::comm(q).chars().map(|c| if c.is_ascii_graphic() && c != ',' { c } else { '_' }).collect();
        if name.is_empty() { String::from("?") } else { name }
    };
    let mut chain = alloc::vec![name(p)];
    let mut at = state(p).parent.lock().upgrade();
    while let Some(q) = at.filter(|_| chain.len() < 8) {
        chain.push(name(&q));
        at = q.linux.is_some().then(|| state(&q).parent.lock().upgrade()).flatten();
    }
    Origin { kind, address, chain }
}
/// SSH_CLIENT's address (`ADDRESS PORT PORT`) in an exec's environment, NUL-separated `NAME=VALUE`s.
pub fn ssh_client(envp: &[u8]) -> Option<String> {
    let value = envp.split(|&b| b == 0).find_map(|entry| entry.strip_prefix(b"SSH_CLIENT="))?;
    let address = value.split(|&b| b == b' ').next()?;
    (!address.is_empty() && address.len() <= 64 && address.iter().all(|b| b.is_ascii_graphic() && *b != b','))
        .then(|| String::from_utf8_lossy(address).into_owned())
}
pub fn dispatch(p: &Arc<Process>, frame: &mut Frame, n: u64, a: [u64; 6]) -> Option<R> {
    processes::track(p);
    state(p).syscalls.fetch_add(1, Ordering::Relaxed);
    if !state(p).vfork_ending.load(Ordering::Acquire) && state(p).vfork.lock().is_some() && matches!(n, 9..=12 | 25 | 28 | 56..=58) {
        return Some(Err(ENOSYS));
    }
    if let Some(result) = processes::dispatch(p, frame, n, a) {
        return Some(result);
    }
    if let Some(result) = signals::dispatch(p, frame, n, a) {
        return Some(result);
    }
    if let Some(result) = netlink::dispatch(p, n, a) {
        return Some(result);
    }
    if let Some(result) = net::dispatch(p, n, a) {
        return Some(result);
    }
    if let Some(result) = procfs::dispatch(p, n, a) {
        return Some(result);
    }
    if let Some(result) = multiplex::dispatch(p, n, a) {
        return Some(result);
    }
    if let Some(result) = epoll::dispatch(p, n, a) {
        return Some(result);
    }
    if let Some(result) = timerfd::dispatch(p, n, a) {
        return Some(result);
    }
    files::dispatch(p, n, a)
}
pub fn exited(p: &Process) {
    if p.linux.is_none() {
        return;
    }
    if let Some(gate) = state(p).vfork.lock().take() {
        gate.update(|ready| *ready = true);
    }
    signals::stop_alarm(p);
    if let Some(parent) = state(p).parent.lock().upgrade() {
        parent.linux.as_ref().unwrap().unix.children.update(|_| ());
        signals::send(&parent, 17);
    }
}
pub fn user_return(frame: &mut Frame) {
    signals::user_return(frame);
}
/// Whether the calling thread has a signal to take, so that a wait should end.
pub fn interrupted(p: &Process) -> bool {
    signals::deliverable(p, &sched::current()) != 0
}
pub fn signal_group(pgid: u32, sig: u32) {
    processes::signal_group(pgid, sig);
}

pub fn pgid(p: &Process) -> u32 {
    let value = state(p).pgid.load(Ordering::Relaxed);
    if value == 0 { p.pid() } else { value }
}
pub fn sid(p: &Process) -> u32 {
    let value = state(p).sid.load(Ordering::Relaxed);
    if value == 0 { p.pid() } else { value }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ssh_client_gives_the_address_it_came_from() {
        assert_eq!(super::ssh_client(b"HOME=/root\0SSH_CLIENT=fe80::1%en5 51234 22\0TERM=xterm\0").as_deref(), Some("fe80::1%en5"));
        assert_eq!(super::ssh_client(b"SSH_CLIENT=192.168.0.12 4 22"), Some("192.168.0.12".into()));
        for none in [&b"HOME=/root\0"[..], b"SSH_CLIENT=\0", b"SSH_CLIENT= 1 2\0", b"XSSH_CLIENT=1.2.3.4 1 2\0", b"SSH_CLIENT=a,b 1 2"] {
            assert_eq!(super::ssh_client(none), None, "{:?}", core::str::from_utf8(none));
        }
    }
}
