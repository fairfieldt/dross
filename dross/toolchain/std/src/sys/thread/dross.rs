use crate::sys::pal;
use crate::{ffi::CStr, io, num::NonZeroUsize, thread::ThreadInit, time::Duration};
pub const DEFAULT_MIN_STACK_SIZE: usize = 2 << 20;
pub struct Thread(u32);
// SAFETY: a kernel status handle can be waited on and closed from any thread.
unsafe impl Send for Thread {}
// SAFETY: shared references do not mutate or close the owned status handle.
unsafe impl Sync for Thread {}
impl Thread {
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Self> {
        extern "C" fn run(arg: usize) {
            let init = unsafe { Box::from_raw(arg as *mut ThreadInit) };
            init.init()();
        }
        // The kernel takes whole 4 KiB stack pages. Builder accepts a byte count.
        let stack = stack
            .max(4096)
            .checked_next_multiple_of(4096)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let arg = Box::into_raw(init);
        let handle = unsafe { pal::dross_host_thread_try_start(run, arg as usize, stack) };
        if handle < 0 {
            drop(unsafe { Box::from_raw(arg) });
            Err(crate::sys::pipe::error(handle as i32))
        } else {
            Ok(Self(handle as u32))
        }
    }
    pub fn join(self) {
        unsafe { pal::dross_host_thread_join(self.0) };
    }
}
impl Drop for Thread {
    fn drop(&mut self) {
        unsafe { pal::dross_host_thread_close(self.0) };
    }
}
pub fn available_parallelism() -> io::Result<NonZeroUsize> {
    NonZeroUsize::new(unsafe { pal::dross_host_cpu_count() } as usize)
        .ok_or_else(|| io::ErrorKind::Unsupported.into())
}
pub fn current_os_id() -> Option<u64> {
    Some(unsafe { pal::dross_host_thread_self() })
}
pub fn yield_now() {
    unsafe { pal::dross_host_yield() };
}
pub fn set_name(_: &CStr) {}
pub fn sleep(duration: Duration) {
    let mut ns = duration.as_nanos();
    while ns != 0 {
        let step = ns.min(u64::MAX as u128) as u64;
        unsafe { pal::dross_host_sleep(step) };
        ns -= step as u128;
    }
}
