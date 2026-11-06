use core::sync::atomic::{AtomicU32, Ordering};
static ONLINE: AtomicU32 = AtomicU32::new(0);
pub fn online() -> u32 {
    ONLINE.load(Ordering::Acquire)
}
pub fn set_online(n: u32) {
    ONLINE.store(n, Ordering::Release);
}
