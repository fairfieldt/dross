// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112 CPU cluster performance states, chosen from utilisation as Linux's schedutil does. Registers follow Linux's
//! apple-soc-cpufreq.c for t8112: the command register at +0x20 takes the state in [4:0] with SET (bit 25) and
//! reports BUSY (bit 31) during a transition. The device tree's cpu nodes name each cluster's register block
//! (`performance-domains`) and its states (`operating-points-v2`: `opp-level`, `opp-hz`; Asahi's t8112 tables).
//!
//! No cluster goes above the state m1n1 left it at (E 7 of 7, P 6 of 14 on hallow): with the P cluster held at its top
//! state, hallow's wired network stopped answering, even when idle (results/apple-m2/20261110-preflight/
//! power-idle-ab/headless-*). The states above wait until that is understood.
//!
//! Every WINDOW a cluster's utilisation is the threads' run time on every governed CPU together (both clusters, as the
//! scheduler counts it for /proc), as a share of one CPU (at most all of it), scaled by the cluster's frequency over its top frequency (so it measures work, not
//! time). It rises at once and decays over about TAU. The cluster runs at the lowest state with 25% headroom over it,
//! schedutil's `1.25 * util * max`, and at its top state while that share is SATURATED. All CPUs together, not the
//! busiest one or one cluster's: a frame passes between Quake, agxd, windowd, unixd and the storage drivers, on both
//! clusters, so no one CPU or cluster is busy for long while the chain as a whole is. The busiest CPU's share held
//! Quake at 45 ms a frame instead of 18 (results/apple-m2/20261110-preflight/power-ab-5a799c33d/framecheck), and each
//! cluster's own CPUs at 25-70 ms with stalls of up to 9.8 s (power-ab-e4ed3a921/framecheck). Time not halted, measured
//! around the idle loop's halt, saw 1-4% of one CPU at idle where run time saw 11-19%, and 30-44% under Quake where run
//! time saw 77-79%: with run time Quake ran at 16.6-16.9 ms a frame, base's speed (power-ab-cand4-ec7a8a1c). A cluster whose CPUs have all been halted
//! for HOLD drops to its lowest state, and the first CPU to wake for anything puts the chosen state back before it
//! handles the wake, waiting out a transition in progress so that the restore lands. (The removed governor, c4ed8a72,
//! dropped on every halt and skipped writes during a transition, which could leave a working cluster at its lowest
//! state: #2026's composition frame took 349 ms instead of 96, and 130 ms at m1n1's fixed states.)
use crate::cpu::MAX_CPUS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use dross_abi::io;

const CMD: u64 = 0x20;
const BUSY: u64 = 1 << 31;
const SET: u64 = 1 << 25;
const STATE: u64 = 0x1f;
const MAX_STATES: usize = 24;
/// How often a working cluster's state is chosen again.
const WINDOW_NS: u64 = 4_000_000;
/// A cluster this busy (of one CPU's time, all its CPUs together) runs at its top state: busy time can't show how much
/// more work there is.
const SATURATED_PERCENT: u64 = 95;
/// Utilisation falls by about 1/e over this long without work (PELT's 32 ms).
const TAU_NS: u64 = 32_000_000;
/// How long a whole cluster must stay halted before it drops to its lowest state.
const HOLD_NS: u64 = 5_000_000;
/// The longest a write waits for a transition in progress to finish.
const BUSY_WAIT_NS: u64 = 100_000;
/// How often the residency line is logged.
const REPORT_NS: u64 = 30_000_000_000;
/// Utilisation in 1/1024ths of the cluster's top frequency.
const SCALE: u64 = 1024;
const NONE: u8 = u8::MAX;

struct Cluster {
    /// Mapped register block; zero for an unused slot.
    base: AtomicU64,
    /// The states, by rising frequency: `opp-level`s and MHz.
    levels: [AtomicU32; MAX_STATES],
    mhz: [AtomicU32; MAX_STATES],
    count: AtomicU32,
    /// Index of the state chosen from utilisation: the cluster's state whenever it isn't lowered.
    chosen: AtomicU32,
    util: AtomicU64,
    evaluated: AtomicU64,
    /// Each CPU's threads' run time at this cluster's last evaluation.
    last_run: [AtomicU64; MAX_CPUS],
    /// Since the last report: run time (all CPUs together, at most one CPU's per window), and saturated windows of all
    /// windows.
    run_busy: AtomicU64,
    saturated: AtomicU32,
    windows: AtomicU32,
    /// CPU indices in this cluster, and those halted now.
    members: AtomicU64,
    halted: AtomicU64,
    /// CPUs the device tree places in the cluster.
    expected: AtomicU32,
    /// The device tree's `capacity-dmips-mhz` of its CPUs: work per clock, relative to the other cluster's.
    capacity: AtomicU32,
    /// Counter ticks when the whole cluster last became halted; zero while any CPU of it works.
    quiet_since: AtomicU64,
    lowered: AtomicBool,
    lowered_at: AtomicU64,
    /// Since the last report: ticks lowered, MHz x ticks and ticks while not lowered, and transitions.
    low_ticks: AtomicU64,
    mhz_ticks: AtomicU64,
    span: AtomicU64,
    transitions: AtomicU32,
    writing: AtomicBool,
}
impl Cluster {
    const fn new() -> Self {
        Self {
            base: AtomicU64::new(0),
            levels: [const { AtomicU32::new(0) }; MAX_STATES],
            mhz: [const { AtomicU32::new(0) }; MAX_STATES],
            count: AtomicU32::new(0),
            chosen: AtomicU32::new(0),
            util: AtomicU64::new(SCALE),
            evaluated: AtomicU64::new(0),
            last_run: [const { AtomicU64::new(0) }; MAX_CPUS],
            run_busy: AtomicU64::new(0),
            saturated: AtomicU32::new(0),
            windows: AtomicU32::new(0),
            members: AtomicU64::new(0),
            halted: AtomicU64::new(0),
            expected: AtomicU32::new(0),
            capacity: AtomicU32::new(0),
            quiet_since: AtomicU64::new(0),
            lowered: AtomicBool::new(false),
            lowered_at: AtomicU64::new(0),
            low_ticks: AtomicU64::new(0),
            mhz_ticks: AtomicU64::new(0),
            span: AtomicU64::new(0),
            transitions: AtomicU32::new(0),
            writing: AtomicBool::new(false),
        }
    }
    fn level(&self, index: u32) -> u32 {
        self.levels[index as usize].load(Ordering::Relaxed)
    }
    fn mhz(&self, index: u32) -> u64 {
        self.mhz[index as usize].load(Ordering::Relaxed) as u64
    }
    /// Writes state `level`, first waiting (bounded) for a transition in progress. False if not written: another CPU
    /// is writing, or the transition outlasted the wait.
    fn request(&self, level: u32) -> bool {
        if self.writing.swap(true, Ordering::Acquire) {
            return false;
        }
        let base = self.base.load(Ordering::Relaxed);
        let mut command = io::read64(base + CMD);
        if command & BUSY != 0 {
            let until = crate::platform::ticks().saturating_add(crate::time::ns_to_ticks(BUSY_WAIT_NS));
            while command & BUSY != 0 && crate::platform::ticks() < until {
                core::hint::spin_loop();
                command = io::read64(base + CMD);
            }
        }
        let written = command & BUSY == 0;
        if written && command & STATE != level as u64 {
            io::write64(base + CMD, (command & !STATE) | level as u64 | SET);
            self.transitions.fetch_add(1, Ordering::Relaxed);
        }
        self.writing.store(false, Ordering::Release);
        written
    }
    /// Puts the chosen state back after a drop, unless another CPU is writing: that one checks again when done.
    fn restore(&self, now: u64) {
        if self.request(self.level(self.chosen.load(Ordering::Relaxed))) {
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
    /// Chooses the state from the last window's work, at most once a WINDOW.
    fn evaluate(&self, now: u64) {
        let last = self.evaluated.load(Ordering::Relaxed);
        let window = now.saturating_sub(last);
        if window < WINDOW.load(Ordering::Relaxed)
            || self.evaluated.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
        {
            return;
        }
        let governed = CLUSTERS.iter().fold(0, |m, c| m | c.members.load(Ordering::Acquire));
        let mut busy = 0u64;
        for cpu in (0..MAX_CPUS).filter(|i| governed & (1 << i) != 0) {
            let ran = crate::sched::busy_ticks(cpu);
            busy += ran.saturating_sub(self.last_run[cpu].swap(ran, Ordering::Relaxed)).min(window);
        }
        let busy = busy.min(window);
        self.run_busy.fetch_add(busy, Ordering::Relaxed);
        self.windows.fetch_add(1, Ordering::Relaxed);
        let count = self.count.load(Ordering::Relaxed);
        let chosen = self.chosen.load(Ordering::Relaxed);
        let (current, top) = (self.mhz(chosen), self.mhz(count - 1));
        self.mhz_ticks.fetch_add(current * window, Ordering::Relaxed);
        self.span.fetch_add(window, Ordering::Relaxed);
        let now_util = (busy * SCALE / window) * current / top;
        let old = self.util.load(Ordering::Relaxed);
        let util = if now_util >= old {
            now_util
        } else {
            let tau = TAU.load(Ordering::Relaxed);
            old - (old - now_util) * window / (window + tau)
        };
        self.util.store(util, Ordering::Relaxed);
        let wanted = util * top * 5 / (SCALE * 4);
        let index = if busy * 100 >= window * SATURATED_PERCENT {
            self.saturated.fetch_add(1, Ordering::Relaxed);
            count - 1
        } else {
            (0..count).find(|&i| self.mhz(i) >= wanted).unwrap_or(count - 1)
        };
        if index != chosen && !self.lowered.load(Ordering::SeqCst) && self.request(self.level(index)) {
            self.chosen.store(index, Ordering::Relaxed);
        }
    }
}
static CLUSTERS: [Cluster; 2] = [Cluster::new(), Cluster::new()];
/// Each cluster's CPUs by MPIDR affinity (Aff2.Aff1.Aff0), from the device tree.
static MPIDRS: [AtomicU64; 16] = [const { AtomicU64::new(u64::MAX) }; 16];
static CLUSTER_OF: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(NONE) }; MAX_CPUS];
static WINDOW: AtomicU64 = AtomicU64::new(0);
static TAU: AtomicU64 = AtomicU64::new(0);
static HOLD: AtomicU64 = AtomicU64::new(0);
static REPORTED: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// Finds the clusters, their states and registers; each starts at the state m1n1 left it at.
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
                let mut states = [(0u32, 0u32); MAX_STATES];
                let mut n = 0;
                let table = cpu.property("operating-points-v2").and_then(|p| p.as_usize()).and_then(|p| fdt.find_phandle(p as u32));
                for opp in table.into_iter().flat_map(|t| t.children()) {
                    let level = opp.property("opp-level").and_then(|p| p.as_usize());
                    let hz = opp.property("opp-hz").and_then(|p| p.as_usize());
                    if let (Some(level), Some(hz)) = (level, hz)
                        && (1..=31).contains(&level)
                        && n < MAX_STATES
                    {
                        states[n] = (level as u32, (hz / 1_000_000) as u32);
                        n += 1;
                    }
                }
                let states = &mut states[..n];
                states.sort_unstable_by_key(|s| s.1);
                if n < 2 {
                    continue;
                }
                let cluster = &CLUSTERS[slot];
                let base = crate::mem::map_mmio(reg.starting_address as u64, 4096);
                let start = (io::read64(base + CMD) & STATE) as u32;
                for (i, &(level, mhz)) in states.iter().enumerate() {
                    cluster.levels[i].store(level, Ordering::Relaxed);
                    cluster.mhz[i].store(mhz, Ordering::Relaxed);
                }
                // The top usable state is m1n1's (see above); a start state not in the table leaves the whole table.
                let top = states.iter().position(|s| s.0 == start).unwrap_or(n - 1);
                cluster.chosen.store(top as u32, Ordering::Relaxed);
                cluster.count.store(top as u32 + 1, Ordering::Relaxed);
                cluster.base.store(base, Ordering::Relaxed);
                crate::log::print(format_args!(
                    "cpufreq: cluster {slot} states {}-{} of {}, {}-{} MHz, starts at {start}",
                    states[0].0, states[top].0, states[n - 1].0, states[0].1, states[top].1
                ));
                slot
            }
        };
        let Some(mpidr) = cpu.reg().and_then(|mut r| r.next()).map(|r| r.starting_address as u64) else { continue };
        if cpu_count < MPIDRS.len() {
            MPIDRS[cpu_count].store(mpidr << 8 | slot as u64, Ordering::Relaxed);
            CLUSTERS[slot].expected.fetch_add(1, Ordering::Relaxed);
            if let Some(capacity) = cpu.property("capacity-dmips-mhz").and_then(|p| p.as_usize()) {
                CLUSTERS[slot].capacity.store(capacity as u32, Ordering::Relaxed);
            }
            cpu_count += 1;
        }
    }
    if cpu_count == 0 {
        return;
    }
    WINDOW.store(crate::time::ns_to_ticks(WINDOW_NS), Ordering::Relaxed);
    TAU.store(crate::time::ns_to_ticks(TAU_NS), Ordering::Relaxed);
    HOLD.store(crate::time::ns_to_ticks(HOLD_NS), Ordering::Relaxed);
    let now = crate::platform::ticks();
    REPORTED.store(now, Ordering::Relaxed);
    for cluster in &CLUSTERS {
        cluster.evaluated.store(now, Ordering::Relaxed);
    }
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
    CLUSTERS.get(slot as usize).filter(|c| c.count.load(Ordering::Relaxed) != 0)
}

/// The CPUs of the cluster that does less work per clock (the E cores), once every CPU of both clusters has started;
/// zero before then, and with one cluster or equal ones.
pub fn little_mask() -> u64 {
    if !READY.load(Ordering::Acquire) {
        return 0;
    }
    let [a, b] = &CLUSTERS;
    let complete = |c: &Cluster| {
        let members = c.members.load(Ordering::Acquire);
        c.count.load(Ordering::Relaxed) != 0 && members.count_ones() == c.expected.load(Ordering::Relaxed)
    };
    if !complete(a) || !complete(b) {
        return 0;
    }
    let (ca, cb) = (a.capacity.load(Ordering::Relaxed), b.capacity.load(Ordering::Relaxed));
    match ca.cmp(&cb) {
        core::cmp::Ordering::Less if ca != 0 => a.members.load(Ordering::Acquire),
        core::cmp::Ordering::Greater if cb != 0 => b.members.load(Ordering::Acquire),
        _ => 0,
    }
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
    let now = crate::platform::ticks();
    cluster.halted.fetch_or(1u64 << cpu, Ordering::SeqCst);
    if !cluster.all_halted() || cluster.lowered.load(Ordering::SeqCst) {
        return None;
    }
    let since = match cluster.quiet_since.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => now,
        Err(since) => since,
    };
    let due = since.saturating_add(HOLD.load(Ordering::Relaxed));
    if now < due {
        return Some(due);
    }
    if cluster.request(cluster.level(0)) {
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
/// a lowered cluster gets its chosen state back first. The wake that ends a hold keeps the cluster's quiet start, so
/// that the next halt lowers it.
pub fn idle_exit() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let cpu = crate::cpu::this().index as usize;
    let Some(cluster) = cluster(cpu) else { return };
    let now = crate::platform::ticks();
    cluster.halted.fetch_and(!(1u64 << cpu), Ordering::SeqCst);
    let quiet = cluster.quiet_since.load(Ordering::Acquire);
    if cluster.lowered.load(Ordering::SeqCst) {
        cluster.quiet_since.store(0, Ordering::Release);
        cluster.restore(now);
    } else if quiet == 0 || now.saturating_sub(quiet) < HOLD.load(Ordering::Relaxed) {
        cluster.quiet_since.store(0, Ordering::Release);
    }
    cluster.evaluate(now);
    report(now);
}

/// From the timer interrupt: choose this CPU's cluster state again if a window has passed.
pub fn tick() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let cpu = crate::cpu::this().index as usize;
    if let Some(cluster) = cluster(cpu) {
        let now = crate::platform::ticks();
        cluster.evaluate(now);
        report(now);
    }
}

/// While this CPU runs a thread: when its cluster's state is next due to be chosen, so that a CPU busy with one
/// thread (and so no other timer) still raises its cluster's state.
pub fn tick_due() -> Option<u64> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    let cluster = cluster(crate::cpu::this().index as usize)?;
    Some(cluster.evaluated.load(Ordering::Relaxed).saturating_add(WINDOW.load(Ordering::Relaxed)))
}

/// Every REPORT_NS: each cluster's mean frequency while not lowered, its share of the time lowered, and its transitions.
fn report(now: u64) {
    let last = REPORTED.load(Ordering::Relaxed);
    let window = now.saturating_sub(last);
    if window < crate::time::ns_to_ticks(REPORT_NS)
        || REPORTED.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    // The PMGR survey rides on this half-minute report: once, after the machine has settled.
    super::pmgr_survey::maybe_log();
    for (slot, cluster) in CLUSTERS.iter().enumerate() {
        if cluster.count.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let mut low = cluster.low_ticks.swap(0, Ordering::Relaxed);
        if cluster.lowered.load(Ordering::Acquire) {
            low += now.saturating_sub(cluster.lowered_at.swap(now, Ordering::Relaxed));
        }
        let span = cluster.span.swap(0, Ordering::Relaxed);
        let mhz = cluster.mhz_ticks.swap(0, Ordering::Relaxed).checked_div(span);
        let percent = |busy: u64| (busy * 100).checked_div(span).unwrap_or(0);
        let run = cluster.run_busy.swap(0, Ordering::Relaxed);
        let (saturated, windows) = (cluster.saturated.swap(0, Ordering::Relaxed), cluster.windows.swap(0, Ordering::Relaxed));
        let transitions = cluster.transitions.swap(0, Ordering::Relaxed);
        crate::log::print(format_args!(
            "cpufreq: cluster {slot} {} MHz mean while not lowered, lowered {}% of the last 30 s, {transitions} transitions; \
             demand {}% of one CPU, {saturated} of {windows} windows saturated",
            mhz.unwrap_or(0),
            (low.min(window) * 100).checked_div(window).unwrap_or(0),
            percent(run)
        ));
    }
}
