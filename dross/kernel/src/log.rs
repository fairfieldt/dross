//! The kernel log: a loopback-verified COM1 at 115200 8N1 (QEMU's `-serial`) and the firmware framebuffer.
//! Machines without a UART may read either zero or all ones from its line-status port.

use core::fmt::{self, Write};
use alloc::sync::{Arc, Weak};
use spin::Mutex;
use x86_64::instructions::port::Port;

const COM1: u16 = 0x3f8;
static UART_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

struct Serial {
    fb: Option<crate::fbcon::Console>,
    io_state: crate::framebuffer_io_state::State,
    // Weak retains allocation identity even after process death; no PID reuse.
    io_owner: Option<Weak<crate::process::Process>>,
    needs_clear: bool,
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
        if framebuffer_io_allowed() {
          if let Some(fb) = &mut self.fb {
            if !crate::fbcon::claimed() || EMERGENCY.load(core::sync::atomic::Ordering::Relaxed) {
                if self.needs_clear && !crate::fbcon::claimed() {
                    fb.clear(); self.needs_clear = false;
                }
                fb.put(b as char);
            }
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

static SERIAL: Mutex<Serial> = Mutex::new(Serial {
    fb: None, io_state: crate::framebuffer_io_state::State::new(),
    io_owner: None, needs_clear: false,
});
static FRAMEBUFFER_IO_ALLOWED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
pub(crate) fn framebuffer_io_allowed() -> bool {
    FRAMEBUFFER_IO_ALLOWED.load(core::sync::atomic::Ordering::Acquire)
}

pub(crate) fn framebuffer_hold(owner: &Arc<crate::process::Process>) -> Result<u64, dross_abi::Error> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut serial = SERIAL.try_lock().ok_or(dross_abi::Error::Busy)?;
        if serial.fb.is_none() { return Err(dross_abi::Error::NotFound); }
        let token = serial.io_state.hold(Arc::as_ptr(owner) as usize)?;
        serial.io_owner = Some(Arc::downgrade(owner));
        serial.needs_clear = true;
        FRAMEBUFFER_IO_ALLOWED.store(false, core::sync::atomic::Ordering::Release);
        // Complete prior possible WC stores before the caller may power down.
        unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)); }
        #[cfg(feature = "framebuffer-io-test")]
        {
            assert!(crate::cpu::Features::detect().hypervisor);
            AUDIT_AT_HOLD.store(AUDIT_PIXEL_WRITES.load(core::sync::atomic::Ordering::Relaxed), core::sync::atomic::Ordering::Relaxed);
            serial.fb.as_mut().unwrap().poison_for_test();
        }
        Ok(token)
    })
}
#[cfg(feature = "framebuffer-io-test")]
static AUDIT_PIXEL_WRITES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "framebuffer-io-test")]
static AUDIT_AT_HOLD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "framebuffer-io-test")]
pub(crate) fn audit_busy_hold(owner: &Arc<crate::process::Process>) {
    static ONCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if ONCE.swap(true, core::sync::atomic::Ordering::Relaxed) { return; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        let serial = SERIAL.lock();
        assert!(!serial.io_state.held());
        assert_eq!(framebuffer_hold(owner), Err(dross_abi::Error::Busy));
        assert!(framebuffer_io_allowed());
        assert!(!serial.io_state.held());
    });
    crate::println!("fbio-test: busy SERIAL rejects Hold without partial gate change");
}
#[cfg(feature = "framebuffer-io-test")]
pub(crate) fn audit_pixel_written() { AUDIT_PIXEL_WRITES.fetch_add(1, core::sync::atomic::Ordering::Relaxed); }
#[cfg(feature = "framebuffer-io-test")]
pub(crate) fn audit_framebuffer_exclusion() {
    assert!(crate::cpu::Features::detect().hypervisor);
    assert!(SERIAL.lock().io_state.held());
    assert!(!framebuffer_io_allowed());
    crate::println!("fbio-test: normal log while held");
    emergency(format_args!("fbio-test: emergency log while held"));
    resume_framebuffer();
    drop(crate::fbcon::Claim::new());
    // Deliberately exercise central pixel defense, bypassing outer clear checks.
    if let Some(fb) = &mut SERIAL.lock().fb { fb.clear(); }
    assert_eq!(AUDIT_PIXEL_WRITES.load(core::sync::atomic::Ordering::Relaxed), AUDIT_AT_HOLD.load(core::sync::atomic::Ordering::Relaxed));
    crate::println!("fbio-test: poisoned aperture untouched by normal/emergency/clear/last-Claim; kmsg continues");
}
pub(crate) fn framebuffer_release_authorized(owner: &Arc<crate::process::Process>, token: u64)
    -> Result<crate::framebuffer_io_state::Release, dross_abi::Error> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let serial = SERIAL.try_lock().ok_or(dross_abi::Error::Busy)?;
        serial.io_state.authorize_release(Arc::as_ptr(owner) as usize, token)
    })
}
/// Caller has validated the retained PCI binding and owns positive display
/// restoration proof. No error/owner death/Drop invokes this completion.
pub(crate) fn framebuffer_release(owner: &Arc<crate::process::Process>, token: u64) -> Result<(), dross_abi::Error> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut serial = SERIAL.try_lock().ok_or(dross_abi::Error::Busy)?;
        if serial.io_state.authorize_release(Arc::as_ptr(owner) as usize, token)? == crate::framebuffer_io_state::Release::Replay {
            return Ok(());
        }
        serial.io_state.release(Arc::as_ptr(owner) as usize, token)?;
        FRAMEBUFFER_IO_ALLOWED.store(true, core::sync::atomic::Ordering::Release);
        if !crate::fbcon::claimed() {
            if let Some(fb) = &mut serial.fb { fb.clear(); }
            serial.needs_clear = false;
        }
        Ok(())
    })
}

pub fn init(fb: &bootinfo::Framebuffer) {
    SERIAL.lock().fb = crate::fbcon::Console::new(fb);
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
    let _ = write!(w, "[{:5}.{:06}] {}\n", us / 1_000_000, us % 1_000_000, args);
    if let Some(mut r) = RING.try_lock() {
        r.record(us, args);
    }
}

/// The last MiB of the log as records in Linux's /dev/kmsg format ("6,SEQ,USEC,-;MESSAGE\n"), for programs that
/// read /dev/kmsg (ethd's network log sends it to the LAN).
const RING_BYTES: usize = 1 << 20;

pub struct Ring {
    buf: [u8; RING_BYTES],
    /// Bytes ever written.
    written: u64,
    seq: u64,
}

static RING: Mutex<Ring> = Mutex::new(Ring { buf: [0; RING_BYTES], written: 0, seq: 0 });

impl Ring {
    fn put(&mut self, b: u8) {
        self.buf[(self.written % RING_BYTES as u64) as usize] = b;
        self.written += 1;
    }

    fn record(&mut self, us: u64, args: fmt::Arguments) {
        struct W<'a>(&'a mut Ring);
        impl Write for W<'_> {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                // One record is one line.
                for b in s.bytes() {
                    self.0.put(if b == b'\n' { b' ' } else { b });
                }
                Ok(())
            }
        }
        let seq = self.seq;
        self.seq += 1;
        let _ = write!(W(self), "6,{seq},{us},-;{args}");
        self.put(b'\n');
    }
}

/// The record at `cursor` (a byte position, 0 for the oldest kept), with the cursor moved past it.
pub fn read_record(cursor: &mut u64) -> Option<alloc::vec::Vec<u8>> {
    let r = RING.lock();
    let oldest = r.written.saturating_sub(RING_BYTES as u64);
    if *cursor < oldest {
        // Overwritten: resume at the first whole record still there.
        let mut at = oldest;
        while at < r.written && r.buf[(at % RING_BYTES as u64) as usize] != b'\n' {
            at += 1;
        }
        *cursor = at + 1;
    }
    let mut out = alloc::vec::Vec::new();
    let mut at = *cursor;
    while at < r.written {
        let b = r.buf[(at % RING_BYTES as u64) as usize];
        out.push(b);
        at += 1;
        if b == b'\n' {
            *cursor = at;
            return Some(out);
        }
    }
    None
}

pub fn print(args: fmt::Arguments) {
    #[cfg(feature = "pm-probe")]
    crate::pm::probe_log(args);
    // Interrupts off while holding the lock, so a handler on this CPU that logs can't deadlock on it.
    x86_64::instructions::interrupts::without_interrupts(|| line(&mut SERIAL.lock(), args));
}

/// Last display mapping is gone. Clear stale application pixels before the
/// console resumes; fbcon serializes this with acquisition by another owner.
pub fn resume_framebuffer() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut serial = SERIAL.lock();
        if framebuffer_io_allowed() {
            if let Some(fb) = &mut serial.fb { fb.clear(); }
            serial.needs_clear = false;
        } else { serial.needs_clear = true; }
    });
}

/// For panics and fatal exceptions: does not wait for a lock another CPU may hold forever.
/// Set by a panic, a fatal fault or a reset: the log goes back on the screen even if a program has it.
static EMERGENCY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn emergency(args: fmt::Arguments) {
    let first = !EMERGENCY.swap(true, core::sync::atomic::Ordering::Relaxed);
    match SERIAL.try_lock() {
        Some(mut s) => {
            // A program's pixels aren't in the console's copy of the text, so it wouldn't erase them.
            if first && crate::fbcon::claimed() && framebuffer_io_allowed() {
                if let Some(fb) = &mut s.fb { fb.clear(); }
            }
            line(&mut s, args)
        }
        None => line(&mut Serial { fb: None, io_state: crate::framebuffer_io_state::State::new(), io_owner: None, needs_clear: false }, args),
    }
}

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => { $crate::log::print(format_args!($($t)*)) };
}
