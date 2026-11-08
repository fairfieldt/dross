use crate::{sync::atomic::AtomicU32, sys::pal, time::Duration};
pub type Futex = AtomicU32;
pub type Primitive = u32;
pub type SmallFutex = AtomicU32;
pub type SmallPrimitive = u32;
pub fn futex_wait(word: &AtomicU32, expected: u32, timeout: Option<Duration>) -> bool {
    let deadline = timeout.map_or(u64::MAX, |duration| {
        unsafe { pal::dross_host_clock() }
            .saturating_add(duration.as_nanos().min(u64::MAX as u128) as u64)
    });
    unsafe { pal::dross_host_park(word.as_ptr(), expected, deadline) }
}
pub fn futex_wake(word: &AtomicU32) -> bool {
    unsafe { pal::dross_host_unpark(word.as_ptr(), 1) != 0 }
}
pub fn futex_wake_all(word: &AtomicU32) {
    unsafe { pal::dross_host_unpark(word.as_ptr(), u64::MAX) };
}
