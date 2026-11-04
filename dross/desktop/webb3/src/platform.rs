//! Threads and queues: `std`'s for tests, the runtime's on dross.
use core::time::Duration;

#[cfg(feature = "std")]
pub use std::sync::mpsc::{Receiver, Sender, channel};
#[cfg(not(feature = "std"))]
pub use dross_rt::sync::{Receiver, Sender, channel};

#[cfg(feature = "std")]
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}
#[cfg(feature = "std")]
pub fn sleep(interval: Duration) {
    std::thread::sleep(interval);
}

// Parsing JSON and decoding pictures recurse a little.
#[cfg(not(feature = "std"))]
const STACK: u64 = 2 << 20;

#[cfg(not(feature = "std"))]
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    use dross_rt::thread::{Options, spawn_with};
    let thread = spawn_with(Options { stack_bytes: STACK, ..Options::default() }, f);
    thread.expect("a thread").detach();
}
#[cfg(not(feature = "std"))]
pub fn sleep(interval: Duration) {
    let nanos = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(nanos));
}
