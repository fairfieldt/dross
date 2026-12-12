//! /proc: what `ps`, `free` and `top` read. Each lookup makes a file with its contents as of then, in a node of its own.
use super::vfs::{DIR, LINK, Node, REG};
use super::*;
use crate::process;

const TICK_NS: u64 = 10_000_000;
const FILES: [&str; 9] = [
    "cpuinfo",
    "loadavg",
    "meminfo",
    "mounts",
    "self",
    "stat",
    "uptime",
    "version",
    "filesystems",
];
const PROCESS_FILES: [&str; 9] = [
    "auxv", "cmdline", "comm", "cwd", "exe", "mounts", "stat", "statm", "status",
];

fn ticks(ns: u64) -> u64 {
    ns / TICK_NS
}
fn tsc_ticks(tsc: u64) -> u64 {
    ticks(time::tsc_to_ns(tsc))
}
fn memory() -> (u64, u64, u64) {
    let free = crate::mem::free_bytes();
    (crate::mem::total_bytes(), free, vfs::content_cache_bytes())
}
enum ProcessView {
    Unix(Arc<Process>),
    Native(process::Snapshot),
}
impl ProcessView {
    fn pid(&self) -> u32 {
        match self {
            Self::Unix(p) => p.pid(),
            Self::Native(p) => p.pid as u32,
        }
    }
    fn state_letter(&self) -> char {
        match self {
            Self::Unix(p) => p.state_letter(),
            Self::Native(p) => p.state_letter(),
        }
    }
}
/// A pid is gone once wait has returned it, as on Linux.
fn listed(p: &Process) -> bool {
    p.linux.is_none() || super::processes::not_reaped(p.pid())
}
/// Unix state supplies credentials, ancestry and zombies. Native tasks expose
/// metadata snapshots only: observing /proc never grants a task capability.
fn processes() -> Vec<ProcessView> {
    let mut processes: Vec<_> = process::all()
        .into_iter()
        .filter(|p| p.pid() != 0 && (p.linux.is_some() || p.live_threads() != 0) && listed(p))
        .map(ProcessView::Unix)
        .collect();
    for snapshot in process::snapshots() {
        if snapshot.pid != 0
            && snapshot.threads != 0
            && !processes.iter().any(|p| p.pid() as u64 == snapshot.pid)
        {
            processes.push(ProcessView::Native(snapshot));
        }
    }
    processes.sort_unstable_by_key(ProcessView::pid);
    processes
}
fn find(pid: u32) -> Option<ProcessView> {
    if pid == 0 {
        return None;
    }
    if let Some(process) = process::find(pid).filter(|p| listed(p)) {
        return Some(ProcessView::Unix(process));
    }
    process::snapshots()
        .into_iter()
        .find(|p| p.pid == pid as u64 && p.threads != 0)
        .map(ProcessView::Native)
}
fn native_comm(p: &process::Snapshot) -> String {
    p.name().chars().take(15).collect()
}
fn native_stat_text(p: &process::Snapshot) -> String {
    let pid = p.pid;
    alloc::format!(
        "{pid} ({}) {} 0 {pid} {pid} 0 -1 0 0 0 0 0 {} 0 0 0 20 0 {} 0 {} {} {} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        native_comm(p),
        p.state_letter(),
        ticks(p.cpu_ns),
        p.threads,
        ticks(p.started_ns),
        p.virtual_bytes,
        p.mapped_bytes / 4096,
    )
}
fn native_status_text(p: &process::Snapshot) -> String {
    let letter = p.state_letter();
    let word = if letter == 'R' { "running" } else { "sleeping" };
    alloc::format!(
        "Name:\t{}\nState:\t{letter} ({word})\nTgid:\t{}\nPid:\t{}\nPPid:\t0\nUid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nVmSize:\t{} kB\nVmRSS:\t{} kB\nThreads:\t{}\n",
        native_comm(p),
        p.pid,
        p.pid,
        p.virtual_bytes / 1024,
        p.mapped_bytes / 1024,
        p.threads,
    )
}
fn native_node(p: &process::Snapshot, name: Option<&str>) -> Option<Arc<Node>> {
    let node = |mode, data| vfs::special(mode, data, 0, 0);
    Some(match name {
        None => node(DIR | 0o555, Vec::new()),
        Some("stat") => node(REG | 0o444, native_stat_text(p).into_bytes()),
        Some("status") => node(REG | 0o444, native_status_text(p).into_bytes()),
        Some("comm") => node(
            REG | 0o444,
            alloc::format!("{}\n", native_comm(p)).into_bytes(),
        ),
        Some("statm") => node(
            REG | 0o444,
            alloc::format!(
                "{} {} 0 0 0 0 0\n",
                p.virtual_bytes / 4096,
                p.mapped_bytes / 4096
            )
            .into_bytes(),
        ),
        Some("cmdline") => node(REG | 0o444, Vec::new()),
        Some("mounts") => node(REG | 0o444, vfs::mounts_text().into_bytes()),
        _ => return None,
    })
}
fn is_linux(p: &Process) -> bool {
    p.linux.is_some()
}
/// A program's name for /proc: the last part of what it was started as, as Linux keeps it, 15 bytes.
pub(crate) fn comm(p: &Process) -> String {
    if let Some(name) = p
        .first_thread()
        .map(|thread| *thread.linux_name.lock())
        .filter(|name| name[0] != 0)
    {
        let length = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        return String::from_utf8_lossy(&name[..length]).into_owned();
    }
    let line = if is_linux(p) {
        state(p).cmdline.lock().clone()
    } else {
        Vec::new()
    };
    let first = line.split(|&b| b == 0).next().unwrap_or_default();
    let name = String::from_utf8_lossy(first.rsplit(|&b| b == b'/').next().unwrap_or_default())
        .into_owned();
    let name = if name.is_empty() {
        p.name.clone()
    } else {
        name
    };
    name.chars().take(15).collect()
}
fn parent(p: &Process) -> u32 {
    if is_linux(p) {
        state(p).parent.lock().upgrade().map_or(0, |q| q.pid())
    } else {
        0
    }
}
/// Not a Linux file: each system call number unixd has served and how often ("NR COUNT"), then how often it asked the
/// kernel for a native descriptor's state. Two reads apart show what keeps unixd busy.
fn served_text() -> String {
    use core::fmt::Write;
    let mut out = String::new();
    for (nr, count) in super::super::SERVED.iter().enumerate() {
        let count = count.load(Ordering::Relaxed);
        if count != 0 {
            let _ = writeln!(out, "{nr} {count}");
        }
    }
    let _ = writeln!(out, "native-queries {}", crate::events::NATIVE_QUERIES.load(Ordering::Relaxed));
    let _ = writeln!(out, "native-queries-monitor {}", crate::events::MONITOR_QUERIES.load(Ordering::Relaxed));
    let _ = writeln!(out, "native-queries-poll {}", crate::events::POLL_QUERIES.load(Ordering::Relaxed));
    let _ = writeln!(out, "native-monitor-wakes {}", crate::events::MONITOR_WAKES.load(Ordering::Relaxed));
    out
}
fn stat_text(p: &Process) -> String {
    let (vsize, rss) = p.aspace.sizes();
    let (group, session) = if is_linux(p) {
        (pgid(p), sid(p))
    } else {
        (p.pid(), p.pid())
    };
    let tty = if is_linux(p) {
        state(p).ctty.lock().as_ref().map_or(0, |t| 136 << 8 | t.id)
    } else {
        0
    };
    let nice = if is_linux(p) { state(p).nice.load(Ordering::Relaxed) } else { 0 };
    alloc::format!(
        "{} ({}) {} {} {group} {session} {tty} -1 0 0 0 0 0 {} 0 0 0 {} {nice} {} 0 {} {vsize} {} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        p.pid(),
        comm(p),
        p.state_letter(),
        parent(p),
        tsc_ticks(p.cpu_tsc()),
        20 + nice,
        p.live_threads(),
        ticks(p.started_ns()),
        rss / 4096,
    )
}
fn status_text(p: &Process) -> String {
    let (vsize, rss) = p.aspace.sizes();
    let letter = p.state_letter();
    let word = match letter {
        'R' => "running",
        'Z' => "zombie",
        'T' => "stopped",
        _ => "sleeping",
    };
    let (uid, gid) = if is_linux(p) {
        let c = state(p).credentials.lock();
        (c.uid[1], c.gid[1])
    } else {
        (0, 0)
    };
    alloc::format!(
        "Name:\t{}\nState:\t{letter} ({word})\nTgid:\t{}\nPid:\t{}\nPPid:\t{}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{gid}\t{gid}\t{gid}\t{gid}\nVmSize:\t{} kB\nVmRSS:\t{} kB\nThreads:\t{}\n{}",
        comm(p),
        p.pid(),
        p.pid(),
        parent(p),
        vsize / 1024,
        rss / 1024,
        p.live_threads(),
        // Not a Linux field: the system calls unixd has served for this program (unixd's time goes to them).
        if is_linux(p) {
            alloc::format!("Syscalls:\t{}\n", state(p).syscalls.load(Ordering::Relaxed))
        } else {
            String::new()
        },
    )
}
fn meminfo_text() -> String {
    let (total, free, cached) = memory();
    let kb = |bytes: u64| bytes / 1024;
    alloc::format!(
        "MemTotal: {:>14} kB\nMemFree: {:>15} kB\nMemAvailable: {:>10} kB\nBuffers: {:>15} kB\nCached: {:>16} kB\nSwapCached: {:>12} kB\nShmem: {:>17} kB\nSwapTotal: {:>13} kB\nSwapFree: {:>14} kB\n",
        kb(total),
        kb(free),
        kb(free + cached),
        0,
        kb(cached),
        0,
        0,
        0,
        0,
    )
}
fn stat_all_text() -> String {
    let now = time::now_ns();
    let cpus = crate::smp::online() as usize;
    let mut lines = String::new();
    let (mut busy_all, mut idle_all) = (0, 0);
    for cpu in 0..cpus {
        let busy = tsc_ticks(sched::busy_tsc(cpu)).min(ticks(now));
        let idle = ticks(now) - busy;
        busy_all += busy;
        idle_all += idle;
        lines.push_str(&alloc::format!("cpu{cpu} {busy} 0 0 {idle} 0 0 0 0 0 0\n"));
    }
    let processes = processes();
    let running = processes.iter().filter(|p| p.state_letter() == 'R').count();
    alloc::format!(
        "cpu  {busy_all} 0 0 {idle_all} 0 0 0 0 0 0\n{lines}intr 0\nctxt 0\nbtime {}\nprocesses {}\nprocs_running {running}\nprocs_blocked 0\n",
        clock_ns(0).saturating_sub(now) / 1_000_000_000,
        processes.len(),
    )
}
#[cfg(target_arch = "riscv64")]
fn cpuinfo_text() -> String {
    riscv_cpuinfo_text(crate::smp::online())
}
/// The native RV64 build requires the GC ISA; report logical processor indices
/// without inventing privileged hart/vendor identifiers unavailable to Unixd.
#[cfg(any(target_arch = "riscv64", test))]
fn riscv_cpuinfo_text(cpus: u32) -> String {
    let mut out = String::new();
    for processor in 0..cpus {
        out.push_str(&alloc::format!(
            "processor\t: {processor}\nisa\t\t: rv64imafdc_zicsr_zifencei\n\n"
        ));
    }
    out
}
/// Reports what `hwcap` promises, without identifiers Unixd can't read from user mode.
#[cfg(target_arch = "aarch64")]
fn cpuinfo_text() -> String {
    let mut out = String::new();
    for processor in 0..crate::smp::online() {
        out.push_str(&alloc::format!("processor\t: {processor}\nFeatures\t: fp asimd\n\n"));
    }
    out
}
#[cfg(target_arch = "x86_64")]
fn cpuinfo_text() -> String {
    let mut brand = [0u8; 48];
    for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
        let r = cpu::cpuid(leaf, 0);
        for (j, v) in [r.0, r.1, r.2, r.3].into_iter().enumerate() {
            brand[i * 16 + j * 4..i * 16 + j * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    let name = String::from_utf8_lossy(&brand);
    let name = name.trim_matches(|c: char| c == '\0' || c == ' ');
    let mut out = String::new();
    for cpu in 0..crate::smp::online() {
        out.push_str(&alloc::format!(
            "processor\t: {cpu}\nmodel name\t: {name}\n\n"
        ));
    }
    out
}
/// What Linux reports of a 32-bit x86 processor that programs read: its identification, the model name where the
/// CPU has one (a Pentium has no brand string) and the feature flags `hwcap` offers.
#[cfg(target_arch = "x86")]
fn cpuinfo_text() -> String {
    let vendor = cpu::cpuid(0, 0);
    let vendor: Vec<u8> = [vendor.1, vendor.3, vendor.2].into_iter().flat_map(u32::to_le_bytes).collect();
    let signature = cpu::cpuid(1, 0).0;
    let (mut family, mut model, stepping) = (signature >> 8 & 15, signature >> 4 & 15, signature & 15);
    if family == 15 {
        family += signature >> 20 & 0xff;
    }
    if family >= 6 {
        model |= (signature >> 16 & 15) << 4;
    }
    let mut brand = Vec::new();
    if cpu::cpuid(0x8000_0000, 0).0 >= 0x8000_0004 {
        for leaf in 0x8000_0002u32..=0x8000_0004 {
            let r = cpu::cpuid(leaf, 0);
            brand.extend([r.0, r.1, r.2, r.3].into_iter().flat_map(u32::to_le_bytes));
        }
    }
    let text = |bytes: &[u8]| String::from(String::from_utf8_lossy(bytes).trim_matches(|c: char| c == '\0' || c == ' '));
    let name = if brand.is_empty() { alloc::format!("{} family {family} model {model}", text(&vendor)) } else { text(&brand) };
    let flags: Vec<&str> = [(0, "fpu"), (4, "tsc"), (8, "cx8"), (15, "cmov"), (23, "mmx")]
        .into_iter()
        .filter(|(bit, _)| cpu::hwcap() >> bit & 1 != 0)
        .map(|(_, name)| name)
        .collect();
    let mut out = String::new();
    for processor in 0..crate::smp::online() {
        out.push_str(&alloc::format!(
            "processor\t: {processor}\nvendor_id\t: {}\ncpu family\t: {family}\nmodel\t\t: {model}\nmodel name\t: {name}\nstepping\t: {stepping}\nflags\t\t: {}\n\n",
            text(&vendor),
            flags.join(" "),
        ));
    }
    out
}
/// `sysinfo(2)`, which `free` and `uptime` use.
pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    if n != 99 {
        return None;
    }
    let (total, free, cached) = memory();
    let mut info = [0u8; 112];
    let mut put = |at: usize, value: u64| info[at..at + 8].copy_from_slice(&value.to_le_bytes());
    put(0, time::now_ns() / 1_000_000_000);
    put(32, total);
    put(40, free);
    put(56, cached);
    info[80..82].copy_from_slice(&(processes().len().min(65535) as u16).to_le_bytes());
    info[104..108].copy_from_slice(&1u32.to_le_bytes());
    Some(write_user(p, a[0], &info).map(|_| 0))
}
/// Under /proc, what `path` is, for process `me`. None: not something here.
pub fn lookup(me: &Process, path: &str) -> Option<(String, Arc<Node>)> {
    let path = vfs::normalize(path);
    let rest = path.strip_prefix("/proc")?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let mut parts = rest.trim_start_matches('/').splitn(2, '/');
    let first = parts.next().unwrap_or_default();
    let more = parts.next();
    let shown = |node| Some((path.clone(), node));
    let file = |text: String| vfs::text_file(text);
    let directory = || vfs::special(DIR | 0o555, Vec::new(), 0, 0);
    if first.is_empty() {
        return shown(directory());
    }
    if first == "net" && more == Some("resolv.conf") {
        return shown(file(super::links::resolv_conf_text()));
    }
    if more.is_none() {
        match first {
            "self" => {
                return shown(vfs::special(
                    LINK | 0o777,
                    alloc::format!("{}", me.pid()).into_bytes(),
                    0,
                    0,
                ));
            }
            "meminfo" => return shown(file(meminfo_text())),
            "stat" => return shown(file(stat_all_text())),
            "syscalls" => return shown(file(served_text())),
            "uptime" => {
                let up = time::now_ns();
                return shown(file(alloc::format!(
                    "{}.{:02} 0.00\n",
                    up / 1_000_000_000,
                    up / TICK_NS % 100
                )));
            }
            "loadavg" => {
                return shown(file(alloc::format!(
                    "0.00 0.00 0.00 1/{} 0\n",
                    processes().len()
                )));
            }
            "cpuinfo" => return shown(file(cpuinfo_text())),
            "version" => {
                return shown(file(String::from(
                    "Linux version 6.12.0-dross (dross) #1 SMP dross\n",
                )));
            }
            "filesystems" => {
                return shown(file(String::from(
                    "\text4\nnodev\ttmpfs\nnodev\tproc\nnodev\tsysfs\nnodev\tdevtmpfs\n",
                )));
            }
            "mounts" => return shown(file(vfs::mounts_text())),
            _ => {}
        }
    }
    let pid = if first == "self" {
        me.pid()
    } else {
        first.parse().ok()?
    };
    let target = match find(pid)? {
        ProcessView::Unix(target) => target,
        ProcessView::Native(snapshot) => return shown(native_node(&snapshot, more)?),
    };
    let (uid, gid) = if is_linux(&target) {
        let c = state(&target).credentials.lock();
        (c.uid[1], c.gid[1])
    } else {
        (0, 0)
    };
    let owned = |mode, data: Vec<u8>| vfs::special(mode, data, uid, gid);
    let Some(name) = more else {
        return shown(owned(DIR | 0o555, Vec::new()));
    };
    let linux = is_linux(&target);
    let node = match name {
        "auxv" if linux => owned(REG | 0o400, state(&target).auxv.lock().clone()),
        "stat" => owned(REG | 0o444, stat_text(&target).into_bytes()),
        "status" => owned(REG | 0o444, status_text(&target).into_bytes()),
        "comm" => owned(
            REG | 0o444,
            alloc::format!("{}\n", comm(&target)).into_bytes(),
        ),
        "statm" => {
            let (v, r) = target.aspace.sizes();
            owned(
                REG | 0o444,
                alloc::format!("{} {} 0 0 0 0 0\n", v / 4096, r / 4096).into_bytes(),
            )
        }
        "cmdline" => owned(
            REG | 0o444,
            if linux {
                state(&target).cmdline.lock().clone()
            } else {
                Vec::new()
            },
        ),
        "mounts" => owned(REG | 0o444, vfs::mounts_text().into_bytes()),
        "exe" if linux => owned(LINK | 0o777, state(&target).exe.lock().clone().into_bytes()),
        "cwd" if linux => owned(LINK | 0o777, state(&target).cwd.lock().clone().into_bytes()),
        _ => return None,
    };
    shown(node)
}
/// A /proc directory's entries, for getdents.
pub fn entries(path: &str) -> Option<Vec<(String, Arc<Node>)>> {
    let path = vfs::normalize(path);
    let rest = path.strip_prefix("/proc")?;
    let me = sched::current_process();
    let names: Vec<String> = if rest.is_empty() {
        let mut names: Vec<String> = FILES.iter().map(|n| String::from(*n)).collect();
        names.extend(processes().iter().map(|p| alloc::format!("{}", p.pid())));
        names
    } else if rest[1..].split('/').count() == 1 && lookup(&me, &path).is_some() {
        PROCESS_FILES.iter().map(|n| String::from(*n)).collect()
    } else {
        return None;
    };
    Some(
        names
            .into_iter()
            .filter_map(|name| {
                Some((
                    name.clone(),
                    lookup(&me, &alloc::format!("{path}/{name}"))?.1,
                ))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riscv_cpuinfo_uses_riscv_isa_and_logical_processors() {
        let text = riscv_cpuinfo_text(2);
        assert_eq!(text.matches("processor\t:").count(), 2);
        assert!(text.contains("processor\t: 0\nisa\t\t: rv64imafdc_zicsr_zifencei"));
        assert!(text.contains("processor\t: 1"));
        assert!(!text.contains("x86"));
    }

    #[test]
    fn native_stat_matches_linux_field_positions() {
        let mut name = [0; 32];
        name[..3].copy_from_slice(b"fsd");
        let snapshot = process::Snapshot {
            pid: 42,
            threads: 3,
            cpu_ns: 70_000_000,
            started_ns: 20_000_000,
            virtual_bytes: 16_384,
            mapped_bytes: 8_192,
            runnable: false,
            name,
        };
        let text = native_stat_text(&snapshot);
        let fields: Vec<_> = text.split_whitespace().collect();
        for (index, expected) in [
            (0, "42"),
            (1, "(fsd)"),
            (2, "S"),
            (3, "0"),
            (4, "42"),
            (5, "42"),
            (13, "7"),
            (19, "3"),
            (21, "2"),
            (22, "16384"),
            (23, "2"),
        ] {
            assert_eq!(fields[index], expected, "Linux stat field {}", index + 1);
        }
        let status = native_status_text(&snapshot);
        assert!(status.contains("State:\tS (sleeping)\n"));
        assert!(status.contains("Uid:\t0\t0\t0\t0\n"));
    }
}
