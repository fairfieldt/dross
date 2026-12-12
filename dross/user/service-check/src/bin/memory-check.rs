//! The machine's free memory, in the log, for a boot that has to fit a small machine: i586/test-native.py runs it
//! between the stages of its boots at 240 MB. `%at` says where in the boot this is, and with `%least` (MiB) it
//! fails when less is free. Bootstrap: `system`, the read-only one (`@boot-log=system`). Native memory is pinned
//! when it is made, so what is free is what the programs running have not reserved, this one's heap included.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("memory-check bootstrap");
    let info = sys::system_memory_info(b.handle("system").expect("system resource")).expect("memory information");
    let free = info.physical_free >> 20;
    println!("memory-check: {}: {free} MiB free of {}, kernel heap {} KiB", b.value("at").unwrap_or("now"),
        sys::memory_total() >> 20, info.heap_committed >> 10);
    i32::from(free < b.value_u64("least").unwrap_or(0))
}
