//! Parking threads on a 32-bit word of user memory: the mechanism under native `PARK`/`UNPARK` and Linux futexes.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use crate::memory::Memory;
use crate::process::Process;
use crate::sched::{self, Thread};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkError {
    /// The word no longer held the expected value.
    Changed,
    TimedOut,
    Killed,
    /// A signal for the caller to take, on Linux's futex.
    Interrupted,
    /// The address isn't mapped readable.
    Fault,
    NoMemory,
}

/// One word: its waiters in arrival order, each with a ticket, and the tickets woken but not yet back.
struct Word {
    waiters: VecDeque<(u64, Arc<Thread>)>,
    woken: Vec<u64>,
    next: u64,
}

type Key = (usize, u64);
static WORDS: Mutex<BTreeMap<Key, Arc<Mutex<Word>>>> = Mutex::new(BTreeMap::new());

/// A caller keeps the backing alive, preventing physical page reuse while a word is
/// active. Lookup and removal share the registry lock, so an entry cannot split
/// into two cells while another caller is preparing to wait or wake.
struct WordRef {
    key: Key,
    cell: Option<Arc<Mutex<Word>>>,
    _memory: Arc<Memory>,
}
impl WordRef {
    fn lock(&self) -> spin::MutexGuard<'_, Word> { self.cell.as_ref().unwrap().lock() }
}
impl Drop for WordRef {
    fn drop(&mut self) {
        let mut registry = WORDS.lock();
        // Registry + this caller only. All sleepers and pending wake recipients
        // hold a WordRef until they remove their ticket and finish the call.
        let cell = self.cell.take().unwrap();
        if Arc::strong_count(&cell) == 2 {
            registry.remove(&self.key);
        }
        // Release our reference before another exiting caller tests the count.
        drop(cell);
    }
}
fn word_in_memory(mem: Arc<Memory>, off: u64) -> WordRef {
    // By the page's frame, not its physical address, which a copy-on-write break changes under a waiter.
    let key = (mem.page_identity((off / 4096) as usize), off % 4096);
    let cell = WORDS.lock().entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(Word { waiters: Default::default(), woken: Vec::new(), next: 0 })))
        .clone();
    WordRef { key, cell: Some(cell), _memory: mem }
}

/// Physical backing identity survives mapping splits and aliases. The lease
/// keeps that page resident until all pending wait/wake operations finish.
fn word_at(p: &Process, addr: u64) -> Result<WordRef, ParkError> {
    let (mem, off) = p.aspace.lookup(addr).ok_or(ParkError::Fault)?;
    let page = off & !4095;
    // Its identity is its frame, which it must have.
    if mem.is_paged() { mem.fault_in(page, 4096).map_err(|_| ParkError::Fault)?; }
    let held = mem.slice(page, 4096).map_err(|_| ParkError::NoMemory)?;
    Ok(match held {
        Some(view) => word_in_memory(Arc::new(view), off % 4096),
        None => word_in_memory(mem, off),
    })
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let baseline = WORDS.lock().len();
    let memory = Arc::new(Memory::anonymous(4096, false, false).unwrap());
    let first = word_in_memory(memory.clone(), 0);
    let second = word_in_memory(memory.clone(), 0);
    assert!(Arc::ptr_eq(first.cell.as_ref().unwrap(), second.cell.as_ref().unwrap()));
    drop(first);
    let third = word_in_memory(memory.clone(), 0);
    assert!(Arc::ptr_eq(second.cell.as_ref().unwrap(), third.cell.as_ref().unwrap()));
    drop(second);
    drop(third);
    assert_eq!(WORDS.lock().len(), baseline);
    for off in (0..4096).step_by(4) { drop(word_in_memory(memory.clone(), off)); }
    assert_eq!(WORDS.lock().len(), baseline);
    let weak = Arc::downgrade(&memory);
    let held = word_in_memory(memory, 0);
    assert!(weak.upgrade().is_some());
    drop(held);
    assert!(weak.upgrade().is_none());
    #[cfg(feature="unix")]
    {
    let memory = Arc::new(Memory::anonymous_paged(8192).unwrap());
    let view = Arc::new(memory.slice(4096, 4096).unwrap().unwrap());
    let original = word_in_memory(memory, 4100);
    let sliced = word_in_memory(view, 4);
    assert!(Arc::ptr_eq(original.cell.as_ref().unwrap(), sliced.cell.as_ref().unwrap()));
    drop(original); drop(sliced);
    assert_eq!(WORDS.lock().len(), baseline);
    }
    crate::println!("park: registry lifetime tests passed");
}

/// Wakes up to `n` waiters, oldest first. Returns how many.
pub fn wake(p: &Process, addr: u64, n: u64) -> Result<u64, ParkError> {
    let word = word_at(p, addr)?;
    let mut g = word.lock();
    let k = (n as usize).min(g.waiters.len());
    for _ in 0..k {
        let (ticket, t) = g.waiters.pop_front().unwrap();
        g.woken.push(ticket);
        sched::wake(&t);
    }
    Ok(k as u64)
}

/// Sleeps while `*addr == val`, until a wake, the deadline (platform ticks), a kill, or `interrupted` says so.
/// Whatever makes it say so wakes the thread, so asking after `prepare_block` can't miss one.
pub fn wait(p: &Process, addr: u64, val: u32, deadline_ticks: u64, interrupted: impl Fn() -> bool) -> Result<(), ParkError> {
    let word = word_at(p, addr)?;
    let me = sched::current();
    let ticket = {
        let mut g = word.lock();
        // Checked under the word's lock, which wakers take too: a wake after the store this compares against
        // finds the waiter queued.
        let mut bytes = [0; 4];
        // SAFETY: with_user checked the range is mapped readable while its lock is held.
        p.aspace.copy_remote(addr, &mut bytes, false)
            .map_err(|_| ParkError::Fault)?;
        if u32::from_le_bytes(bytes) != val {
            return Err(ParkError::Changed);
        }
        let t = g.next;
        g.next += 1;
        g.waiters.push_back((t, me.clone()));
        sched::prepare_block_unless_killed(&me, deadline_ticks);
        t
    };
    loop {
        if interrupted() {
            sched::cancel_block(&me);
        }
        sched::schedule();
        let mut g = word.lock();
        if let Some(i) = g.woken.iter().position(|&t| t == ticket) {
            g.woken.swap_remove(i);
            return Ok(());
        }
        let timed_out = crate::platform::ticks() >= deadline_ticks;
        if timed_out || me.killed() {
            g.waiters.retain(|(t, _)| *t != ticket);
            return Err(if timed_out { ParkError::TimedOut } else { ParkError::Killed });
        }
        if interrupted() {
            g.waiters.retain(|(t, _)| *t != ticket);
            return Err(ParkError::Interrupted);
        }
        // Woken for something else (a timer of an earlier wait): wait again.
        sched::prepare_block_unless_killed(&me, deadline_ticks);
    }
}
