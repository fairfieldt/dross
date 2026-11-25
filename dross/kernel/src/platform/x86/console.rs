//! The kernel log: a loopback-verified COM1 at 115200 8N1 (QEMU's `-serial`) and the firmware framebuffer.
//! Machines without a UART may read either zero or all ones from its line-status port.

use core::fmt::{self, Write};
use spin::Mutex;
use x86_64::instructions::port::Port;

const COM1: u16 = 0x3f8;
static UART_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

struct Serial {
    fb: Option<crate::fbcon::Console>,
}

impl Serial {
    fn put(&mut self, b: u8) {
        // Some AMD machines return zero for an absent UART. Do not spend the
        // full transmit timeout on every framebuffer character in that case.
        if UART_READY.load(core::sync::atomic::Ordering::Relaxed) {
            // SAFETY: COM1 was verified during init; the transmit wait is bounded.
            unsafe {
                let mut lsr = Port::<u8>::new(COM1 + 5);
                for _ in 0..100_000 {
                    if lsr.read() & 0x20 != 0 {
                        break;
                    }
                }
                Port::<u8>::new(COM1).write(b);
            }
        }
        if let Some(fb) = &mut self.fb {
            if !crate::fbcon::claimed() || EMERGENCY.load(core::sync::atomic::Ordering::Relaxed) {
                fb.put(b as char);
            }
        }
    }
}

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.put(b'\r');
            }
            self.put(b);
        }
        Ok(())
    }
}

static SERIAL: Mutex<Serial> = Mutex::new(Serial { fb: None });

pub fn init(fb: &bootinfo::Framebuffer, rotation: Option<bootinfo::splash::Rotation>) {
    SERIAL.lock().fb = crate::fbcon::Console::new(fb, rotation);
    // SAFETY: programming COM1: no interrupts, divisor 1 (115200), 8N1, FIFOs on.
    unsafe {
        for (reg, v) in [(1, 0x00u8), (3, 0x80), (0, 0x01), (1, 0x00), (3, 0x03), (2, 0xc7), (4, 0x03)] {
            Port::<u8>::new(COM1 + reg).write(v);
        }
        // A 16550 loopback proves the data path, rather than treating a floating
        // line-status value as an idle UART. Loopback does not drive the pins.
        Port::<u8>::new(COM1 + 4).write(0x1e);
        Port::<u8>::new(COM1).write(0xae);
        let mut ready = false;
        for _ in 0..4096 {
            if Port::<u8>::new(COM1 + 5).read() & 1 != 0 {
                ready = Port::<u8>::new(COM1).read() == 0xae;
                break;
            }
        }
        Port::<u8>::new(COM1 + 4).write(0x03);
        UART_READY.store(ready, core::sync::atomic::Ordering::Relaxed);
    }
}

fn line(w: &mut Serial, args: fmt::Arguments) {
    let us = crate::time::now_ns() / 1000;
    write_line(w, us, args);
    crate::log_ring::add(us, args);
}

fn write_line(w: &mut Serial, us: u64, args: fmt::Arguments) {
    let _ = write!(w, "[{:5}.{:06}] {}\n", us / 1_000_000, us % 1_000_000, args);
}

/// Queued program lines, which `f` writes in pieces through the writer it is given, all under one hold of the
/// serial port and screen.
/// Unless `wait`, says None, writing nothing, while another CPU holds the port: a kernel line writes the whole queue
/// before itself, for as long as the UART takes, and a program's `LOG` spinning here with interrupts off waited that
/// long too, its CPU's threads with it (results/net-tun-unixd/dns-miss).
pub fn console(wait: bool, f: &mut dyn FnMut(crate::log_ring::Piece) -> bool) -> Option<bool> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = if wait { SERIAL.lock() } else { SERIAL.try_lock()? };
        Some(f(&mut |us, text, start, end| piece(&mut s, us, text, start, end)))
    })
}

/// A piece of a program's line already in the ring, stamped `us`, to the serial port and screen only.
fn piece(s: &mut Serial, us: u64, text: &str, start: bool, end: bool) {
    if start {
        let _ = write!(s, "[{:5}.{:06}] ", us / 1_000_000, us % 1_000_000);
    }
    let _ = s.write_str(text);
    if end {
        let _ = s.write_str("\n");
    }
}


pub fn print(args: fmt::Arguments) {
    #[cfg(feature = "pm-probe")]
    crate::pm::probe_log(args);
    // Behind programs' lines if any wait, rather than writing them all out first (`log_ring::queue_kernel_line`).
    let us = crate::time::now_ns() / 1000;
    if crate::log_ring::queue_kernel_line(us, args) {
        crate::log_ring::add(us, args);
        return;
    }
    // Interrupts off while holding the lock, so a handler on this CPU that logs can't deadlock on it.
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = SERIAL.lock();
        // Programs' queued lines come first: they were said before this.
        crate::log_ring::before_kernel_line(&mut |us, text, start, end| piece(&mut s, us, text, start, end));
        line(&mut s, args)
    });
}

/// For crash and lockup reports (`crash`, `watch`): `print`, except that while another CPU holds the port the line goes
/// only into the ring, which logd and /dev/kmsg readers take.
pub fn print_nowait(args: fmt::Arguments) {
    let us = crate::time::now_ns() / 1000;
    if crate::log_ring::queue_kernel_line(us, args) {
        crate::log_ring::add(us, args);
        return;
    }
    x86_64::instructions::interrupts::without_interrupts(|| match SERIAL.try_lock() {
        Some(mut s) => {
            crate::log_ring::before_kernel_line(&mut |us, text, start, end| piece(&mut s, us, text, start, end));
            line(&mut s, args)
        }
        None => crate::log_ring::add(us, args),
    });
}

/// Last display mapping is gone. Clear stale application pixels before the
/// console resumes; fbcon serializes this with acquisition by another owner.
pub fn resume_framebuffer() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(fb) = &mut SERIAL.lock().fb { fb.clear(); }
    });
}

pub fn end_splash() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        if let Some(fb) = &mut SERIAL.lock().fb { fb.end_splash(); }
    });
}

pub fn pause_framebuffer() {
    x86_64::instructions::interrupts::without_interrupts(|| drop(SERIAL.lock()));
}

pub fn splash_frame(now: u64) -> Option<crate::fbcon::SplashFrame> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        SERIAL.try_lock()?.fb.as_mut()?.splash_frame(now)
    })
}

/// For panics and fatal exceptions: does not wait for a lock another CPU may hold forever.
/// Set by a panic, a fatal fault or a reset: the log goes back on the screen even if a program has it.
static EMERGENCY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn emergency(args: fmt::Arguments) {
    let first = !EMERGENCY.swap(true, core::sync::atomic::Ordering::Relaxed);
    crate::fbcon::abort_splash();
    let us = crate::time::now_ns() / 1000;
    if let Some(mut s) = SERIAL.try_lock()
        && s.fb.as_mut().is_none_or(|fb| fb.emergency_output(true, first))
    {
        // What programs said before this, unless another CPU is in the middle of it.
        crate::log_ring::before_kernel_line(&mut |us, text, start, end| piece(&mut s, us, text, start, end));
        write_line(&mut s, us, args);
    } else {
        write_line(&mut Serial { fb: None }, us, args);
    }
    crate::log_ring::try_add_emergency(us, args);
}

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => { $crate::log::print(format_args!($($t)*)) };
}
