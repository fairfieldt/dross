//! Light threads on the little CPUs, busy ones on the big: where a platform has CPUs that do less work per clock for
//! less energy (`platform::cpu_little_mask`, the M2's E cores), the kernel places the threads it chooses a CPU for
//! (`Thread::movable`) as Linux's energy-aware scheduling does, by each thread's recent share of a CPU. A new thread
//! starts on a little CPU (`affinity::pick`). After each switch away, a thread's share is sampled; one that blocks on a
//! big CPU while light moves to a little one, and one that stays busy on a little CPU moves to a big one with fewer
//! threads. Elsewhere (no little CPUs) nothing here runs.
use super::*;

/// The shortest span a share is measured over.
const SAMPLE_NS: u64 = 50_000_000;
/// Shares in 1/1024ths of a CPU. Below LIGHT a thread belongs on a little CPU, above BUSY on a big one; between, it
/// stays where it is.
const SCALE: u64 = 1024;
const LIGHT: u32 = 154;
const BUSY: u32 = 819;

/// After `t` left this CPU (from `after_switch`, with no run queue held): samples its share and, if it belongs on the
/// other kind of CPU, starts its move (`affinity::finish` completes it).
pub(super) fn after_run(t: &Arc<Thread>) {
    if !t.movable || t.process.is_none() {
        return;
    }
    let little = platform::cpu_little_mask() & online_mask();
    if little == 0 {
        return;
    }
    let now = platform::ticks();
    let since = t.util_since.load(Ordering::Relaxed);
    let span = now.saturating_sub(since);
    if since == 0 {
        t.util_since.store(now, Ordering::Relaxed);
        t.util_base.store(t.cpu_ticks.load(Ordering::Relaxed), Ordering::Relaxed);
        return;
    }
    if span < time::ns_to_ticks(SAMPLE_NS) {
        return;
    }
    let ran = t.cpu_ticks.load(Ordering::Relaxed);
    let share = (ran.saturating_sub(t.util_base.swap(ran, Ordering::Relaxed)) * SCALE / span).min(SCALE) as u32;
    t.util_since.store(now, Ordering::Relaxed);
    // Half the last sample, half this one: one long block or one burst doesn't move a thread by itself.
    let util = (t.util.load(Ordering::Relaxed) + share) / 2;
    t.util.store(util, Ordering::Relaxed);
    if t.migrate_to.load(Ordering::Acquire) != ANY_CPU {
        return;
    }
    let here = t.cpu_index();
    let allowed = thread_affinity(t) & online_mask();
    let big = allowed & !little;
    let on_little = little & (1u64 << here) != 0;
    let to = if !on_little && util < LIGHT && t.state() == State::Blocked && little & allowed != 0 {
        affinity::pick(little & allowed)
    } else if on_little && util > BUSY && big != 0 {
        let to = affinity::pick(big);
        let load = |c: u32| THREADS[c as usize].load(Ordering::Relaxed) + affinity::INCOMING[c as usize].load(Ordering::Relaxed);
        // Only to a big CPU less crowded than this one.
        if load(to) + 1 >= load(here) && load(to) != 0 {
            return;
        }
        to
    } else {
        return;
    };
    if affinity::steer(t, to) {
        let moves = MOVES.fetch_add(1, Ordering::Relaxed) + 1;
        if moves.is_power_of_two() && moves >= 16 {
            crate::println!("sched: {moves} moves between little and big CPUs");
        }
    }
}

/// Threads moved between little and big CPUs since boot.
pub static MOVES: AtomicU64 = AtomicU64::new(0);
