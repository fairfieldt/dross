//! The runtime's blocking primitives, thread options and heap, under load across CPUs.
use super::*;
use alloc::{sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::sync::{Condvar, Mutex, RecvError, channel};
use dross_rt::thread::{self, JoinHandle, Options};

const WORKERS: usize = 4;
/// Long for a test under emulation; a lost wakeup ends the check instead of hanging the boot.
const TEST_MS: u64 = 60_000;
const MIB: usize = 1 << 20;

fn joined(workers: Vec<JoinHandle>) -> bool {
    let deadline = sys::after_ms(TEST_MS);
    workers.into_iter().all(|mut worker| worker.wait_until(deadline).is_ok())
}

fn parking(t: &mut Tally) {
    let word = Arc::new(AtomicU32::new(0));
    let changed = sys::park(&word, 1, FOREVER) == Err(Error::ShouldWait);
    let immediate = sys::park(&word, 0, 0) == Err(Error::TimedOut);
    let start = sys::clock();
    let timed = sys::park(&word, 0, sys::after_ms(20)) == Err(Error::TimedOut) && sys::clock() - start >= 20_000_000;
    let misaligned = sys::park_address(word.as_ptr() as u64 + 1, 0, 0) == Err(Error::InvalidArgs);
    let unmapped = sys::park_address(0x10, 0, 0) == Err(Error::InvalidArgs);
    let none_waiting = sys::unpark(&word, 1) == Ok(0);
    let waiter = word.clone();
    let woken = Arc::new(AtomicU32::new(0));
    let saw = woken.clone();
    let worker = thread::spawn_with(Options::default(), move || {
        while waiter.load(Ordering::Acquire) == 0 {
            let _ = sys::park(&waiter, 0, FOREVER);
        }
        saw.store(1, Ordering::Release);
    })
    .unwrap();
    thread::sleep(Duration::from_millis(10));
    word.store(1, Ordering::Release);
    let _ = sys::unpark(&word, 1);
    let finished = joined(vec![worker]) && woken.load(Ordering::Acquire) == 1;
    t.check("park and unpark", changed && immediate && timed && misaligned && unmapped && none_waiting && finished, "");
}

fn mutex(t: &mut Tally) {
    const ROUNDS: u64 = 20_000;
    let total = Arc::new(Mutex::new(0u64));
    let mut workers = Vec::new();
    for _ in 0..WORKERS {
        let total = total.clone();
        workers.push(
            thread::spawn_with(Options::default(), move || {
                for _ in 0..ROUNDS {
                    *total.lock() += 1;
                }
            })
            .unwrap(),
        );
    }
    let finished = joined(workers);
    let held = total.lock();
    let refused = total.try_lock().is_none();
    let counted = *held == ROUNDS * WORKERS as u64;
    drop(held);
    t.check("mutex excludes under contention", finished && counted && refused && total.try_lock().is_some(), "");
}

fn condvar(t: &mut Tally) {
    const ROUNDS: u32 = 2_000;
    struct Turn {
        next: Mutex<u32>,
        changed: Condvar,
    }
    let turn = Arc::new(Turn { next: Mutex::new(0), changed: Condvar::new() });
    let mut workers = Vec::new();
    for player in 0..2u32 {
        let turn = turn.clone();
        workers.push(
            thread::spawn_with(Options::default(), move || {
                let mut next = turn.next.lock();
                while *next < ROUNDS {
                    if *next % 2 == player {
                        *next += 1;
                        turn.changed.notify_all();
                    } else {
                        next = turn.changed.wait(next);
                    }
                }
            })
            .unwrap(),
        );
    }
    let finished = joined(workers);
    let waited = Condvar::new();
    let lock = Mutex::new(());
    let deadline = Deadline::from_now(Duration::from_millis(20));
    drop(waited.wait_until(lock.lock(), deadline));
    t.check("condvar alternates and times out", finished && *turn.next.lock() == ROUNDS && deadline.has_elapsed(), "");
}

fn queues(t: &mut Tally) {
    const EACH: u64 = 5_000;
    let (sender, receiver) = channel::<u64>();
    let mut workers = Vec::new();
    for worker in 0..WORKERS as u64 {
        let sender = sender.clone();
        workers.push(
            thread::spawn_with(Options::default(), move || {
                for value in 0..EACH {
                    sender.send(worker << 32 | value).unwrap();
                }
            })
            .unwrap(),
        );
    }
    let empty = {
        let (_keep, quiet) = channel::<u64>();
        quiet.recv_until(Deadline::from_now(Duration::from_millis(5))) == Err(RecvError::TimedOut)
            && quiet.try_iter().next().is_none()
    };
    drop(sender);
    let deadline = Deadline::from_now(Duration::from_millis(TEST_MS));
    let mut next = [0u64; WORKERS];
    let mut ordered = true;
    let closed = loop {
        match receiver.recv_until(deadline) {
            Ok(item) => {
                let (worker, value) = ((item >> 32) as usize, item & 0xffff_ffff);
                ordered &= next[worker] == value;
                next[worker] += 1;
            }
            Err(error) => break error == RecvError::Closed,
        }
    };
    let finished = joined(workers);
    let complete = next.iter().all(|&count| count == EACH);
    let (sender, receiver) = channel::<u64>();
    drop(receiver);
    let refused = sender.send(7) == Err(7);
    t.check("channel keeps each sender's order and reports closure", empty && closed && finished && ordered && complete && refused, "");
}

fn threads(t: &mut Tally) {
    // A stack larger than the default, used to near its end.
    let used = Arc::new(AtomicU64::new(0));
    let saw = used.clone();
    let worker = thread::spawn_with(Options { stack_bytes: 2 * MIB as u64, ..Options::default() }, move || {
        let mut block = [0u8; 3 * MIB / 2];
        for at in (0..block.len()).step_by(4096) {
            // SAFETY: in bounds; volatile so that the pages are really touched.
            unsafe { block.as_mut_ptr().add(at).write_volatile(1) };
        }
        saw.store(core::hint::black_box(&block)[4096] as u64, Ordering::Release);
    })
    .unwrap();
    let large_stack = joined(vec![worker]) && used.load(Ordering::Acquire) == 1;
    let start = sys::clock();
    thread::sleep(Duration::from_millis(20));
    let slept = sys::clock() - start >= 20_000_000;
    t.check("thread stack size and sleep", large_stack && slept, "");
}

fn charged() -> u64 {
    sys::account_info(Handle(0)).unwrap()[0]
}

fn heap(t: &mut Tally) {
    // Past one arena in small blocks, each of which stays intact.
    let before = dross_rt::heap_used();
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    for index in 0..48usize {
        blocks.push(vec![index as u8; MIB - 4096]);
    }
    let grew = dross_rt::heap_used() >= before + 40 * MIB;
    let intact = blocks.iter().enumerate().all(|(index, block)| block.iter().all(|&byte| byte == index as u8));
    drop(blocks);
    let released = dross_rt::heap_used() <= before + MIB;
    t.check("heap grows past one arena", grew && intact && released, "");

    // A large block's memory goes back to the program's account when freed. Smaller on a 32-bit machine, which may
    // have 112 MB in all (the Sony VAIO C1MSX).
    const LARGE: usize = if cfg!(target_pointer_width = "32") { 16 * MIB } else { 64 * MIB };
    let charged_before = charged();
    let mut large: Vec<u8> = Vec::new();
    let reserved = large.try_reserve_exact(LARGE).is_ok();
    if reserved {
        large.resize(LARGE, 3);
    }
    let held = charged() >= charged_before + LARGE as u64;
    let kept = large.iter().all(|&byte| byte == 3);
    drop(large);
    let returned = charged() <= charged_before + MIB as u64;
    t.check("large block returns to the account", reserved && held && kept && returned, "");

    let zeroed = vec![0u8; 4 * MIB].iter().all(|&byte| byte == 0);
    let mut impossible: Vec<u8> = Vec::new();
    // More than any account holds, and on a 32-bit machine as much as an allocation can ask for.
    #[cfg(target_pointer_width = "64")]
    const IMPOSSIBLE: usize = 1 << 46;
    #[cfg(target_pointer_width = "32")]
    const IMPOSSIBLE: usize = isize::MAX as usize;
    let refused = impossible.try_reserve_exact(IMPOSSIBLE).is_err();
    let still_works = vec![1u8; 2 * MIB][0] == 1;
    t.check("large allocation is zeroed and fails without ending the program", zeroed && refused && still_works, "");

    // Small and large blocks from every worker at once.
    let mut workers = Vec::new();
    for worker in 0..WORKERS {
        workers.push(
            thread::spawn_with(Options::default(), move || {
                for round in 0..200usize {
                    let fill = (worker + round) as u8;
                    let size = if round % 16 == 0 { 2 * MIB } else { 64 + round * 37 };
                    let block = vec![fill; size];
                    assert!(block.iter().all(|&byte| byte == fill));
                }
            })
            .unwrap(),
        );
    }
    t.check("heap under concurrent use", joined(workers), "");
}

pub fn run(t: &mut Tally) {
    parking(t);
    mutex(t);
    condvar(t);
    queues(t);
    threads(t);
    heap(t);
}
