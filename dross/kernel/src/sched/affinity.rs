//! Explicit affinity changes reserve the destination before changing a mask. A running thread moves only after
//! its stack has been saved; sleeping threads carry their timer with them. Ordinary scheduling takes no global lock.
use super::*;

static CHANGES: Mutex<()> = Mutex::new(());
pub(super) static INCOMING: [AtomicU32; cpu::MAX_CPUS] = [const { AtomicU32::new(0) }; cpu::MAX_CPUS];

pub fn online_mask() -> u64 {
    u64::MAX >> (64 - crate::smp::online().min(64))
}
pub fn thread_affinity(t: &Thread) -> u64 {
    t.affinity.load(Ordering::Acquire)
}
/// The least crowded CPU of `mask`, the highest-numbered on a tie; a little CPU (`placement`) if `mask` has one.
pub(super) fn pick(mask: u64) -> u32 {
    let little = platform::cpu_little_mask() & mask;
    let mask = if little != 0 { little } else { mask };
    (0..crate::smp::online() as usize).rev().filter(|&c| mask & (1u64 << c) != 0)
        .min_by_key(|&c| THREADS[c].load(Ordering::Relaxed) + INCOMING[c].load(Ordering::Relaxed))
        .expect("empty CPU affinity") as u32
}

pub fn set_thread_affinity(t: &Arc<Thread>, mask: u64) -> Result<(), Error> {
    let mask = mask & online_mask();
    if mask == 0 || t.process.is_none() { return Err(Error::InvalidArgs); }
    let changes = CHANGES.lock();
    let (pc, rq) = lock_queue_of(t);
    if t.state() == State::Dead { return Err(Error::NotFound); }
    let old = t.migrate_to.load(Ordering::Relaxed);
    let to = if mask & (1u64 << pc.index) != 0 { ANY_CPU } else { pick(mask) };
    if to != ANY_CPU && to != old {
        let mut target = cpu::get(to as usize).unwrap().sched.rq.lock();
        let count = THREADS[to as usize].load(Ordering::Relaxed) as usize
            + INCOMING[to as usize].load(Ordering::Relaxed) as usize + 2;
        let (q, timers) = (target.queue.len(), target.timers.len());
        target.queue.try_reserve(count.saturating_sub(q)).map_err(|_| Error::NoMemory)?;
        target.timers.try_reserve(count.saturating_sub(timers)).map_err(|_| Error::NoMemory)?;
        INCOMING[to as usize].fetch_add(1, Ordering::Relaxed);
    }
    if old != ANY_CPU && old != to { INCOMING[old as usize].fetch_sub(1, Ordering::Relaxed); }
    t.affinity.store(mask, Ordering::Release);
    t.migrate_to.store(to, Ordering::Release);
    drop(rq);
    drop(changes);
    finish(t);
    // Also interrupt Blocking/Woken: it may cancel its block and return without scheduling otherwise.
    if to != ANY_CPU {
        if pc.index == cpu::this().index { request_resched(); }
        else { platform::ipi::reschedule(pc.index); }
    }
    Ok(())
}

/// Starts moving a kernel-placed thread to CPU `to`, within its affinity, as `set_thread_affinity` does without
/// changing the mask; `finish` moves it once it is off its CPU. False if it is already moving or `to` is out of reach.
pub(super) fn steer(t: &Arc<Thread>, to: u32) -> bool {
    let changes = CHANGES.lock();
    let (pc, rq) = lock_queue_of(t);
    if t.state() == State::Dead || t.migrate_to.load(Ordering::Relaxed) != ANY_CPU || pc.index == to
        || thread_affinity(t) & (1u64 << to) == 0
    {
        return false;
    }
    {
        let mut target = cpu::get(to as usize).unwrap().sched.rq.lock();
        let count = THREADS[to as usize].load(Ordering::Relaxed) as usize
            + INCOMING[to as usize].load(Ordering::Relaxed) as usize + 2;
        let (q, timers) = (target.queue.len(), target.timers.len());
        if target.queue.try_reserve(count.saturating_sub(q)).is_err()
            || target.timers.try_reserve(count.saturating_sub(timers)).is_err()
        {
            return false;
        }
        INCOMING[to as usize].fetch_add(1, Ordering::Relaxed);
    }
    t.migrate_to.store(to, Ordering::Release);
    drop(rq);
    drop(changes);
    true
}

pub(super) fn finish(t: &Arc<Thread>) {
    if t.migrate_to.load(Ordering::Acquire) == ANY_CPU { return; }
    let _changes = CHANGES.lock();
    let (from, mut source) = lock_queue_of(t);
    let to = t.migrate_to.load(Ordering::Acquire);
    if to == ANY_CPU || t.on_cpu.load(Ordering::Acquire) { return; }
    if t.state() == State::Dead {
        INCOMING[to as usize].fetch_sub(1, Ordering::Relaxed);
        t.migrate_to.store(ANY_CPU, Ordering::Release);
        return;
    }
    let dest = cpu::get(to as usize).unwrap();
    let mut target = dest.sched.rq.lock();
    if let Some(at) = source.queue.iter().position(|q| Arc::ptr_eq(q, t)) {
        target.queue.push_back(source.queue.remove(at).unwrap());
    }
    if let Some(at) = source.timers.iter().position(|(_, q)| Arc::ptr_eq(q, t)) {
        target.timers.push(source.timers.swap_remove(at));
    }
    if t.preempted.swap(false, Ordering::Relaxed) { STEALABLE.fetch_sub(1, Ordering::AcqRel); }
    THREADS[from.index as usize].fetch_sub(1, Ordering::Relaxed);
    THREADS[to as usize].fetch_add(1, Ordering::Relaxed);
    INCOMING[to as usize].fetch_sub(1, Ordering::Relaxed);
    t.cpu.store(to, Ordering::Release);
    t.migrate_to.store(ANY_CPU, Ordering::Release);
    drop(target);
    drop(source);
    if dest.index == cpu::this().index { request_resched(); }
    else { platform::ipi::reschedule(dest.index); }
}
