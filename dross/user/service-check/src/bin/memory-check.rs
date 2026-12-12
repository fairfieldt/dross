//! The machine's free memory, in the log, for a boot that has to fit a small machine: i586/test-native.py runs it
//! between the stages of its boots at 112 MB. `%at` says where in the boot this is, and with `%least` (MiB) it
//! fails when less is free. Each running program's mapped memory follows on one line, largest first: native memory
//! is pinned when it is made, so that is what the program holds, except that memory two programs map (a shared
//! surface, a boot module) counts for both. Bootstrap: `system`, the read-only one (`@boot-log=system`).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use core::fmt::Write;
use dross_abi::task::Snapshot;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

/// Every process with a live thread, in the order of their ids.
fn programs(system: Handle) -> Vec<Snapshot> {
    let mut all = Vec::new();
    let mut after = 0;
    loop {
        let mut task = Snapshot::default();
        match sys::raw(dross_abi::sys::TASK_NEXT, [system.0 as u64, after, &raw mut task as u64, 0, 0, 0]) {
            Ok(next) if next > after => {
                all.push(task);
                after = next;
            }
            _ => return all,
        }
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("memory-check bootstrap");
    let system = b.handle("system").expect("system resource");
    let at = b.value("at").unwrap_or("now");
    let info = sys::system_memory_info(system).expect("memory information");
    let free = info.physical_free >> 20;
    let mut programs = programs(system);
    programs.sort_by_key(|task| core::cmp::Reverse(task.mapped_bytes));
    let mut held = String::new();
    for task in &programs {
        let name = task.name.split(|&byte| byte == 0).next().unwrap_or_default();
        let _ = write!(held, " {}={}K", String::from_utf8_lossy(name), task.mapped_bytes >> 10);
    }
    println!("memory-check: {at}: {free} MiB free of {}, kernel heap {} KiB", sys::memory_total() >> 20, info.heap_committed >> 10);
    println!("memory-check: {at}: mapped:{held}");
    i32::from(free < b.value_u64("least").unwrap_or(0))
}
