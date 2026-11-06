//! The log on the board's serial port.
pub use crate::log_ring::read_record;
use core::fmt::{self, Write};
static LOCK: spin::Mutex<()> = spin::Mutex::new(());
struct Serial;
impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                crate::board::uart_put(b'\r');
            }
            crate::board::uart_put(b);
        }
        Ok(())
    }
}
pub fn print(a: fmt::Arguments) {
    let _lock = LOCK.lock();
    let _ = writeln!(Serial, "{}", a);
    if let Some(mut ring) = crate::log_ring::RING.try_lock() { ring.record(crate::time::now_ns()/1000,a); }
}
pub fn emergency(a: fmt::Arguments) {
    let _ = writeln!(Serial, "{}", a);
}
pub fn resume_framebuffer() {}
