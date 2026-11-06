//! Threads stay on one CPU, so one spinning for a lock held by another that was preempted on the same CPU would
//! spin out its whole time slice while the holder waits behind it. These locks give the CPU up instead.
pub struct YieldNow;
impl spin::RelaxStrategy for YieldNow {
    #[inline]
    fn relax() {
        for _ in 0..16 {
            core::hint::spin_loop();
        }
        dross_rt::sys::yield_now();
    }
}
pub type Mutex<T> = spin::mutex::Mutex<T, YieldNow>;
pub use spin::mutex::MutexGuard;
