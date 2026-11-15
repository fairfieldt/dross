// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112 CPU cluster performance states. Registers follow Linux's apple-soc-cpufreq.c for t8112: the command
//! register at +0x20 takes the state in [4:0] with SET (bit 25) and reports BUSY (bit 31) during a transition. The
//! device tree's cpu nodes name each cluster's register block (`performance-domains`).
//!
//! m1n1 leaves each cluster at a fixed state (E 7, P 6 on hallow), its base here; nothing goes above it. A cluster
//! whose CPUs have all been halted for HOLD drops to its lowest state, and the first of its CPUs to wake for anything
//! else puts the base state back before it handles the wake, waiting out a transition in progress so that the restore
//! lands.
//! Blocking IPC halts CPUs for far less than HOLD all the time; those halts never pay a transition. (The earlier
//! governor, removed in 14a5d64f, dropped on every halt and skipped a restore while a transition was BUSY: GPU
//! composition took 349 ms a frame instead of 96.)
use crate::cpu::MAX_CPUS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use dross_abi::io;

const CMD: u64 = 0x20;
const BUSY: u64 = 1 << 31;
const SET: u64 = 1 << 25;
const STATE: u64 = 0x1f;
const LOW: u32 = 1;
/// How long a whole cluster must stay halted before it drops to its lowest state.
const HOLD_NS: u64 = 5_000_000;
/// The longest a restore waits for a transition in progress to finish.
const BUSY_WAIT_NS: u64 = 100_000;
/// How often the residency line is logged.
const REPORT_NS: u64 = 30_000_000_000;
const NONE: u8 = u8::MAX;

struct Cluster {
    /// Mapped register block; zero for an unused slot.
    base: AtomicU64,
    /// m1n1's state: the state while any CPU of the cluster works.
    working: AtomicU32,
    /// CPU indices in this cluster, and those halted now.
    members: AtomicU64,
    halted: AtomicU64,
    /// CPUs the device tree places in the cluster.
    expected: AtomicU32,
    /// Counter ticks when the whole cluster last became halted; zero while any CPU of it works.
    quiet_since: AtomicU64,
    lowered: AtomicBool,
    lowered_at: AtomicU64,
    /// Ticks spent lowered, and transitions made, since the last report.
    low_ticks: AtomicU64,
    transitions: AtomicU32,
    writing: AtomicBool,
}
impl Cluster {
    const fn new() -> Self {
        Self {
            base: AtomicU64::new(0),
            working: AtomicU32::new(0),
            members: AtomicU64::new(0),
            halted: AtomicU64::new(0),
            expected: AtomicU32::new(0),
            quiet_since: AtomicU64::new(0),
            lowered: AtomicBool::new(false),
            lowered_at: AtomicU64::new(0),
            low_ticks: AtomicU64::new(0),
            transitions: AtomicU32::new(0),
            writing: AtomicBool::new(false),
        }
    }
    /// Writes `state`; with `wait`, first waits (bounded) for a transition in progress. False if not written.
    fn request(&self, state: u32, wait: bool) -> bool {
        if self.writing.swap(true, Ordering::Acquire) {
            return false;
        }
        let base = self.base.load(Ordering::Relaxed);
        let mut command = io::read64(base + CMD);
        if wait && command & BUSY != 0 {
            let until = crate::platform::ticks().saturating_add(crate::time::ns_to_ticks(BUSY_WAIT_NS));
            while command & BUSY != 0 && crate::platform::ticks() < until {
                core::hint::spin_loop();
                command = io::read64(base + CMD);
            }
        }
        let written = command & BUSY == 0;
        if written {
            io::write64(base + CMD, (command & !STATE) | state as u64 | SET);
            self.transitions.fetch_add(1, Ordering::Relaxed);
        }
        self.writing.store(false, Ordering::Release);
        written
    }
    /// Puts the working state back, unless another CPU is writing the state: that one checks again when it is done.
    fn restore(&self, now: u64) {
        if self.request(self.working.load(Ordering::Relaxed), true) {
            self.lowered.store(false, Ordering::SeqCst);
            let since = self.lowered_at.load(Ordering::Relaxed);
            self.low_ticks.fetch_add(now.saturating_sub(since), Ordering::Relaxed);
        }
    }
    /// Every CPU of the cluster has started (so `members` is complete) and is halted.
    fn all_halted(&self) -> bool {
        let members = self.members.load(Ordering::SeqCst);
        members.count_ones() == self.expected.load(Ordering::Relaxed) && self.halted.load(Ordering::SeqCst) == members
    }
}
static CLUSTERS: [Cluster; 2] = [Cluster::new(), Cluster::new()];
/// Each cluster's CPUs by MPIDR affinity (Aff2.Aff1.Aff0), from the device tree.
static MPIDRS: [AtomicU64; 16] = [const { AtomicU64::new(u64::MAX) }; 16];
static CLUSTER_OF: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(NONE) }; MAX_CPUS];
static HOLD: AtomicU64 = AtomicU64::new(0);
static REPORTED: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// Finds the clusters, maps their registers and reads the state m1n1 left each at.
pub fn init(fdt: &fdt::Fdt<'_>) {
    let mut domains: [Option<usize>; 2] = [None; 2];
    let mut cpu_count = 0;
    for cpu in fdt.all_nodes().filter(|n| n.property("device_type").and_then(|p| p.as_str()) == Some("cpu")) {
        let Some(domain) = cpu.property("performance-domains").and_then(|p| p.as_usize()) else { continue };
        let Some(node) = fdt.find_phandle(domain as u32) else { continue };
        if !node.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-cluster-cpufreq")) {
            continue;
        }
        let Some(reg) = node.reg().and_then(|mut r| r.next()) else { continue };
        let slot = match domains.iter().position(|d| *d == Some(reg.starting_address as usize)) {
            Some(slot) => slot,
            None => {
                let Some(slot) = domains.iter().position(Option::is_none) else { continue };
                domains[slot] = Some(reg.starting_address as usize);
                let cluster = &CLUSTERS[slot];
                let base = crate::mem::map_mmio(reg.starting_address as u64, 4096);
                let state = (io::read64(base + CMD) & STATE) as u32;
                if state <= LOW {
                    // Nothing to lower from: leave this cluster alone.
                    continue;
                }
                cluster.base.store(base, Ordering::Relaxed);
                cluster.working.store(state, Ordering::Relaxed);
                slot
            }
        };
        let Some(mpidr) = cpu.reg().and_then(|mut r| r.next()).map(|r| r.starting_address as u64) else { continue };
        if cpu_count < MPIDRS.len() {
            MPIDRS[cpu_count].store(mpidr << 8 | slot as u64, Ordering::Relaxed);
            CLUSTERS[slot].expected.fetch_add(1, Ordering::Relaxed);
            cpu_count += 1;
        }
    }
    if cpu_count == 0 {
        return;
    }
    HOLD.store(crate::time::ns_to_ticks(HOLD_NS), Ordering::Relaxed);
    for (slot, cluster) in CLUSTERS.iter().enumerate() {
        let working = cluster.working.load(Ordering::Relaxed);
        if working != 0 {
            crate::log::print(format_args!("cpufreq: cluster {slot} works at state {working}, idles at {LOW}"));
        }
    }
    REPORTED.store(crate::platform::ticks(), Ordering::Relaxed);
    READY.store(true, Ordering::Release);
}

/// This CPU's cluster, learned from its MPIDR on first use.
fn cluster(cpu: usize) -> Option<&'static Cluster> {
    let mut slot = CLUSTER_OF[cpu].load(Ordering::Relaxed);
    if slot == NONE {
        let id = crate::cpu::this().hw_id as u64 & 0xff_ffff;
        let found = MPIDRS.iter().map(|m| m.load(Ordering::Relaxed)).find(|m| *m != u64::MAX && m >> 8 == id);
        slot = found.map_or(NONE - 1, |m| m as u8);
        CLUSTER_OF[cpu].store(slot, Ordering::Relaxed);
        if let Some(cluster) = CLUSTERS.get(slot as usize) {
            cluster.members.fetch_or(1 << cpu, Ordering::AcqRel);
        }
    }
    CLUSTERS.get(slot as usize).filter(|c| c.working.load(Ordering::Relaxed) != 0)
}

/// Just before this CPU halts in the idle loop, with nothing left to run. When it is the last of its cluster to halt,
/// the counter tick by which it must wake again to lower the cluster; once the cluster has been halted that long, it
/// lowers the cluster here, so that a cluster is only ever lowered with every CPU of it about to halt.
pub fn idle_enter() -> Option<u64> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    let cpu = crate::cpu::this().index as usize;
    let cluster = cluster(cpu)?;
    cluster.halted.fetch_or(1u64 << cpu, Ordering::SeqCst);
    if !cluster.all_halted() || cluster.lowered.load(Ordering::SeqCst) {
        return None;
    }
    let now = crate::platform::ticks();
    let since = match cluster.quiet_since.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => now,
        Err(since) => since,
    };
    let due = since.saturating_add(HOLD.load(Ordering::Relaxed));
    if now < due {
        return Some(due);
    }
    if cluster.request(LOW, false) {
        cluster.lowered_at.store(now, Ordering::Relaxed);
        cluster.lowered.store(true, Ordering::SeqCst);
        // A CPU that woke while the state was being written may have seen the cluster not yet lowered.
        if !cluster.all_halted() {
            cluster.restore(now);
        }
        None
    } else {
        // A transition in progress: try again shortly.
        Some(now.saturating_add(HOLD.load(Ordering::Relaxed) / 8))
    }
}

/// Just after this CPU wakes in the idle loop, before it takes the interrupt that woke it. Any wake may bring work, so
/// a lowered cluster gets its working state back first. The wake that ends a hold keeps the cluster's quiet start, so
/// that the next halt lowers it.
pub fn idle_exit() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let cpu = crate::cpu::this().index as usize;
    let Some(cluster) = cluster(cpu) else { return };
    let now = crate::platform::ticks();
    cluster.halted.fetch_and(!(1u64 << cpu), Ordering::SeqCst);
    let since = cluster.quiet_since.load(Ordering::Acquire);
    if cluster.lowered.load(Ordering::SeqCst) {
        cluster.quiet_since.store(0, Ordering::Release);
        cluster.restore(now);
    } else if since == 0 || now.saturating_sub(since) < HOLD.load(Ordering::Relaxed) {
        cluster.quiet_since.store(0, Ordering::Release);
    }
    report(now);
}

/// Every REPORT_NS: each cluster's share of the time at its lowest state, and its transitions.
fn report(now: u64) {
    let last = REPORTED.load(Ordering::Relaxed);
    let window = now.saturating_sub(last);
    if window < crate::time::ns_to_ticks(REPORT_NS)
        || REPORTED.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    for (slot, cluster) in CLUSTERS.iter().enumerate() {
        if cluster.working.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let mut low = cluster.low_ticks.swap(0, Ordering::Relaxed);
        if cluster.lowered.load(Ordering::Acquire) {
            low += now.saturating_sub(cluster.lowered_at.swap(now, Ordering::Relaxed));
        }
        let transitions = cluster.transitions.swap(0, Ordering::Relaxed);
        crate::log::print(format_args!(
            "cpufreq: cluster {slot} lowered {}% of the last 30 s, {transitions} transitions",
            (low.min(window) * 100).checked_div(window).unwrap_or(0)
        ));
    }
}
