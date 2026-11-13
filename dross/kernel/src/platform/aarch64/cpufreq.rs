// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112 CPU cluster performance states. Registers follow Linux's
//! apple-soc-cpufreq.c for t8112: the command register at +0x20 takes the
//! state in [4:0] with SET (bit 25) and reports BUSY (bit 31) during a
//! transition. The device tree's cpu nodes name each cluster's register block
//! (`performance-domains`) and states (`operating-points-v2`, `opp-level`).
//!
//! m1n1 leaves both clusters at a fixed state. Here a cluster follows the
//! busiest of its CPUs over the last few milliseconds, with headroom: it rises
//! at once and comes down only after the lower target has held for DOWN_NS.
//! Dropping to the lowest state whenever every CPU halted made blocking IPC
//! (each side waits on the other) run at the lowest clock.
use crate::cpu::MAX_CPUS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use dross_abi::io;

const CMD: u64 = 0x20;
const BUSY: u64 = 1 << 31;
const SET: u64 = 1 << 25;
const STATE: u64 = 0x1f;
/// Re-evaluate a busy cluster at most this often (counter ticks are set at init).
const WINDOW_NS: u64 = 4_000_000;
const NONE: u8 = u8::MAX;
/// A lower target must hold this long before the state comes down.
const DOWN_NS: u64 = 50_000_000;
/// Per-cluster mean state and writes, logged this often.
const REPORT_NS: u64 = 5_000_000_000;
/// Experiment builds only: `drop` restores the old drop-on-halt policy, `max` holds the top state.
const POLICY: &str = match option_env!("DROSS_CPUFREQ_POLICY") { Some(p) => p, None => "follow" };

struct Cluster {
    /// Mapped register block; zero for an unused slot.
    base: AtomicU64,
    max: AtomicU32,
    /// CPU indices in this cluster, and those halted now.
    members: AtomicU64,
    halted: AtomicU64,
    /// Last state written; a write skipped while BUSY is retried next time.
    current: AtomicU32,
    /// Busy-time target, used again when a CPU of an idle cluster wakes.
    target: AtomicU32,
    evaluated: AtomicU64,
    writing: AtomicBool,
    /// Since when every target has been below the current state; zero while not.
    lower_since: AtomicU64,
    /// Time-weighted state (state x ticks), the last change and the writes since the last report.
    weighted: AtomicU64,
    changed: AtomicU64,
    writes: AtomicU64,
}
impl Cluster {
    const fn new() -> Self {
        Self {
            base: AtomicU64::new(0),
            max: AtomicU32::new(0),
            members: AtomicU64::new(0),
            halted: AtomicU64::new(0),
            current: AtomicU32::new(0),
            target: AtomicU32::new(0),
            evaluated: AtomicU64::new(0),
            writing: AtomicBool::new(false),
            lower_since: AtomicU64::new(0),
            weighted: AtomicU64::new(0),
            changed: AtomicU64::new(0),
            writes: AtomicU64::new(0),
        }
    }
    fn request(&self, state: u32) {
        if self.current.load(Ordering::Relaxed) == state
            || self.writing.swap(true, Ordering::Acquire)
        {
            return;
        }
        let base = self.base.load(Ordering::Relaxed);
        let command = io::read64(base + CMD);
        if command & BUSY == 0 {
            io::write64(base + CMD, (command & !STATE) | state as u64 | SET);
            let now = crate::platform::ticks();
            let old = self.current.swap(state, Ordering::Relaxed) as u64;
            let since = self.changed.swap(now, Ordering::Relaxed);
            self.weighted.fetch_add(old * now.saturating_sub(since), Ordering::Relaxed);
            self.writes.fetch_add(1, Ordering::Relaxed);
        }
        self.writing.store(false, Ordering::Release);
    }
}
static CLUSTERS: [Cluster; 2] = [Cluster::new(), Cluster::new()];
/// Each cluster's CPUs by MPIDR affinity (Aff2.Aff1.Aff0), from the device tree.
static MPIDRS: [AtomicU64; 16] = [const { AtomicU64::new(u64::MAX) }; 16];
static CLUSTER_OF: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(NONE) }; MAX_CPUS];
static IDLE_TICKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static IDLE_SINCE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static LAST_IDLE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static WINDOW: AtomicU64 = AtomicU64::new(0);
static DOWN: AtomicU64 = AtomicU64::new(0);
static REPORT: AtomicU64 = AtomicU64::new(0);
static REPORTED: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// Finds the clusters, maps their registers and starts both at their top state.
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
                let levels = cpu
                    .property("operating-points-v2")
                    .and_then(|p| p.as_usize())
                    .and_then(|p| fdt.find_phandle(p as u32))
                    .into_iter()
                    .flat_map(|table| table.children())
                    .filter_map(|opp| opp.property("opp-level").and_then(|p| p.as_usize()))
                    .max();
                let Some(max) = levels.filter(|&m| (1..=31).contains(&m)) else { continue };
                let cluster = &CLUSTERS[slot];
                cluster.base.store(crate::mem::map_mmio(reg.starting_address as u64, 4096), Ordering::Relaxed);
                cluster.max.store(max as u32, Ordering::Relaxed);
                cluster.target.store(max as u32, Ordering::Relaxed);
                slot
            }
        };
        let Some(mpidr) = cpu.reg().and_then(|mut r| r.next()).map(|r| r.starting_address as u64) else { continue };
        if cpu_count < MPIDRS.len() {
            MPIDRS[cpu_count].store(mpidr << 8 | slot as u64, Ordering::Relaxed);
            cpu_count += 1;
        }
    }
    if cpu_count == 0 {
        return;
    }
    WINDOW.store(crate::time::ns_to_ticks(WINDOW_NS), Ordering::Relaxed);
    DOWN.store(crate::time::ns_to_ticks(DOWN_NS), Ordering::Relaxed);
    REPORT.store(crate::time::ns_to_ticks(REPORT_NS), Ordering::Relaxed);
    REPORTED.store(crate::platform::ticks(), Ordering::Relaxed);
    for (slot, cluster) in CLUSTERS.iter().enumerate() {
        let max = cluster.max.load(Ordering::Relaxed);
        if max != 0 {
            cluster.request(max);
            crate::log::print(format_args!("cpufreq: cluster {slot} states 1-{max}, policy {POLICY}"));
        }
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
    CLUSTERS.get(slot as usize).filter(|c| c.max.load(Ordering::Relaxed) != 0)
}

/// Around the halt in the idle loop.
pub fn idle(enter: bool) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let cpu = crate::cpu::this().index as usize;
    let Some(cluster) = cluster(cpu) else { return };
    let now = crate::platform::ticks();
    let bit = 1u64 << cpu;
    if enter {
        IDLE_SINCE[cpu].store(now, Ordering::Relaxed);
        let halted = cluster.halted.fetch_or(bit, Ordering::AcqRel) | bit;
        if POLICY == "drop" && halted == cluster.members.load(Ordering::Acquire) {
            cluster.request(1);
        }
    } else {
        let since = IDLE_SINCE[cpu].swap(0, Ordering::Relaxed);
        IDLE_TICKS[cpu].fetch_add(now.saturating_sub(since), Ordering::Relaxed);
        cluster.halted.fetch_and(!bit, Ordering::AcqRel);
        if POLICY == "drop" {
            cluster.request(cluster.target.load(Ordering::Relaxed));
        } else {
            // A CPU that has been idle may be the only one to see a long-idle cluster.
            evaluate(cluster, now);
        }
        // Never from the timer interrupt: it may have interrupted a log writer on this CPU.
        report(now);
    }
}

/// Logs each cluster's time-weighted mean state and writes every REPORT_NS, from whichever CPU gets there.
fn report(now: u64) {
    let last = REPORTED.load(Ordering::Relaxed);
    let span = now.wrapping_sub(last);
    if span < REPORT.load(Ordering::Relaxed)
        || REPORTED.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    let mut text = [(0u64, 0u64); 2];
    for (slot, cluster) in CLUSTERS.iter().enumerate().filter(|(_, c)| c.max.load(Ordering::Relaxed) != 0) {
        let current = cluster.current.load(Ordering::Relaxed) as u64;
        let since = cluster.changed.swap(now, Ordering::Relaxed).max(last);
        let weighted = cluster.weighted.swap(0, Ordering::Relaxed) + current * now.saturating_sub(since);
        text[slot] = (weighted * 10 / span.max(1), cluster.writes.swap(0, Ordering::Relaxed));
    }
    crate::log::print(format_args!(
        "cpufreq: mean state E {}.{} ({} writes), P {}.{} ({} writes)",
        text[0].0 / 10, text[0].0 % 10, text[0].1, text[1].0 / 10, text[1].0 % 10, text[1].1
    ));
}

/// From the timer interrupt: follow the busiest CPU of this cluster.
pub fn tick() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let cpu = crate::cpu::this().index as usize;
    let Some(cluster) = cluster(cpu) else { return };
    let now = crate::platform::ticks();
    evaluate(cluster, now);
}

fn evaluate(cluster: &Cluster, now: u64) {
    let last = cluster.evaluated.load(Ordering::Relaxed);
    let window = now.wrapping_sub(last);
    if window < WINDOW.load(Ordering::Relaxed)
        || cluster.evaluated.compare_exchange(last, now, Ordering::AcqRel, Ordering::Relaxed).is_err()
    {
        return;
    }
    let members = cluster.members.load(Ordering::Acquire);
    let mut busiest = 0u64;
    for other in (0..MAX_CPUS).filter(|i| members & (1 << i) != 0) {
        let since = IDLE_SINCE[other].load(Ordering::Relaxed);
        let idle = IDLE_TICKS[other].load(Ordering::Relaxed) + if since != 0 { now.saturating_sub(since) } else { 0 };
        let delta = idle.saturating_sub(LAST_IDLE[other].swap(idle, Ordering::Relaxed)).min(window);
        busiest = busiest.max(window - delta);
    }
    let max = cluster.max.load(Ordering::Relaxed);
    let target = if POLICY == "max" { max } else { state_for(busiest, window, max) };
    cluster.target.store(target, Ordering::Relaxed);
    if POLICY == "drop" || target >= cluster.current.load(Ordering::Relaxed) {
        cluster.lower_since.store(0, Ordering::Relaxed);
        cluster.request(target);
        return;
    }
    // Lower: only once every target since `lower_since` has been below the current state for DOWN_NS.
    let since = cluster.lower_since.load(Ordering::Relaxed);
    if since == 0 {
        cluster.lower_since.store(now, Ordering::Relaxed);
    } else if now.wrapping_sub(since) >= DOWN.load(Ordering::Relaxed) {
        cluster.lower_since.store(0, Ordering::Relaxed);
        cluster.request(target);
    }
}

/// The lowest state with 25% headroom over the busy fraction: a fully busy CPU
/// gets the top state.
fn state_for(busy: u64, window: u64, max: u32) -> u32 {
    if window == 0 {
        return max;
    }
    let wanted = (busy as u128 * max as u128 * 5).div_ceil(window as u128 * 4);
    (wanted as u32).clamp(1, max)
}

#[cfg(test)]
mod tests {
    use super::state_for;
    #[test]
    fn busy_fraction_to_state() {
        assert_eq!(state_for(0, 100, 17), 1);
        assert_eq!(state_for(100, 100, 17), 17);
        assert_eq!(state_for(80, 100, 17), 17);
        assert_eq!(state_for(40, 100, 17), 9);
        assert_eq!(state_for(10, 100, 7), 1);
        assert_eq!(state_for(50, 0, 7), 7);
    }
}
