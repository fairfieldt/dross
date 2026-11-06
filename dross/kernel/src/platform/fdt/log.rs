//! The log on the board's serial port, and on a framebuffer firmware left running if the board has one.
pub use crate::log_ring::read_record;
use crate::fbcon::Console;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};
static SCREEN: spin::Mutex<Option<Console>> = spin::Mutex::new(None);
/// Set by a panic or a fatal fault: the log goes back on the screen even if a program has it.
static EMERGENCY: AtomicBool = AtomicBool::new(false);
struct Serial<'a> {
    screen: Option<&'a mut Console>,
}
impl Write for Serial<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                crate::board::uart_put(b'\r');
            }
            crate::board::uart_put(b);
            if let Some(screen) = &mut self.screen {
                if !crate::fbcon::claimed() || EMERGENCY.load(Ordering::Relaxed) {
                    screen.put(b as char);
                }
            }
        }
        Ok(())
    }
}
pub fn print(a: fmt::Arguments) {
    let mut screen = SCREEN.lock();
    let _ = writeln!(Serial { screen: screen.as_mut() }, "{}", a);
    if let Some(mut ring) = crate::log_ring::RING.try_lock() { ring.record(crate::time::now_ns()/1000,a); }
}
/// For panics and fatal faults: doesn't wait for a lock another CPU may hold forever.
pub fn emergency(a: fmt::Arguments) {
    let first = !EMERGENCY.swap(true, Ordering::Relaxed);
    match SCREEN.try_lock() {
        Some(mut screen) => {
            // A program's pixels aren't in the console's copy of the text, so it wouldn't erase them.
            if first && crate::fbcon::claimed() {
                if let Some(screen) = screen.as_mut() { screen.clear(); }
            }
            let _ = writeln!(Serial { screen: screen.as_mut() }, "{}", a);
        }
        None => {
            let _ = writeln!(Serial { screen: None }, "{}", a);
        }
    }
}
#[allow(dead_code)]
pub fn init_framebuffer(console: Console) {
    *SCREEN.lock() = Some(console);
}
pub fn resume_framebuffer() {
    if let Some(screen) = SCREEN.lock().as_mut() { screen.clear(); }
}
