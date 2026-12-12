//! The log on the board's serial port, and on a framebuffer firmware left running if the board has one.
use crate::fbcon::Console;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};
static SCREEN: spin::Mutex<Option<Console>> = spin::Mutex::new(None);
/// Set by a panic or a fatal fault: the log goes back on the screen even if a program has it.
static EMERGENCY: AtomicBool = AtomicBool::new(false);
/// Whether a panic or fatal fault is being reported: a board's own text screen (the PC's) then shows the log
/// whoever has the display.
#[cfg(target_arch = "x86")]
pub fn in_emergency() -> bool {
    EMERGENCY.load(Ordering::Relaxed)
}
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
    // Behind programs' lines if any wait, rather than writing them all out first (`log_ring::queue_kernel_line`).
    let us = crate::time::now_ns() / 1000;
    if crate::log_ring::queue_kernel_line(us, a) {
        crate::log_ring::add(us, a);
        return;
    }
    let mut screen = SCREEN.lock();
    // Programs' queued lines come first: they were said before this.
    crate::log_ring::before_kernel_line(&mut |_, text, _, end| piece(screen.as_mut(), text, end));
    let _ = writeln!(Serial { screen: screen.as_mut() }, "{}", a);
    crate::log_ring::add(crate::time::now_ns()/1000,a);
}
/// For crash and lockup reports (`crash`, `watch`): `print`, except that while another CPU holds the console the line
/// goes only into the ring, which logd and /dev/kmsg readers take. A CPU stuck holding the console must not also stop
/// the report that it is stuck.
pub fn print_nowait(a: fmt::Arguments) {
    let us = crate::time::now_ns() / 1000;
    if crate::log_ring::queue_kernel_line(us, a) {
        crate::log_ring::add(us, a);
        return;
    }
    if let Some(mut screen) = SCREEN.try_lock() {
        crate::log_ring::before_kernel_line(&mut |_, text, _, end| piece(screen.as_mut(), text, end));
        let _ = writeln!(Serial { screen: screen.as_mut() }, "{}", a);
    }
    crate::log_ring::add(us, a);
}
/// Queued program lines, which `f` writes in pieces through the writer it is given, all under one hold of the
/// console.
/// Unless `wait`, says None, writing nothing, while another CPU holds the console, rather than waiting out its writing
/// (see the x86 console's).
pub fn console(wait: bool, f: &mut dyn FnMut(crate::log_ring::Piece) -> bool) -> Option<bool> {
    let mut screen = if wait { SCREEN.lock() } else { SCREEN.try_lock()? };
    Some(f(&mut |_, text, _, end| piece(screen.as_mut(), text, end)))
}
/// A piece of a line already in the ring, to the serial port and screen only. (The serial log carries no time stamp
/// here.)
fn piece(screen: Option<&mut Console>, text: &str, end: bool) {
    let mut w = Serial { screen };
    let _ = w.write_str(text);
    if end {
        let _ = w.write_str("\n");
    }
}
/// For panics and fatal faults: doesn't wait for a lock another CPU may hold forever.
pub fn emergency(a: fmt::Arguments) {
    let first = !EMERGENCY.swap(true, Ordering::Relaxed);
    crate::fbcon::abort_splash();
    if let Some(mut screen) = SCREEN.try_lock()
        && screen.as_mut().is_none_or(|screen| screen.emergency_output(true, first))
    {
        // What programs said before this, unless another CPU is in the middle of it.
        crate::log_ring::before_kernel_line(&mut |_, text, _, end| piece(screen.as_mut(), text, end));
        let _ = writeln!(Serial { screen: screen.as_mut() }, "{}", a);
    } else {
        let _ = writeln!(Serial { screen: None }, "{}", a);
    }
}

/// Before secondary CPUs or userspace start, simulate either lock being
/// held by a stopped writer. The QEMU audit captures the two serial markers.
#[cfg(all(target_arch = "aarch64", feature = "audit-test"))]
pub fn audit_emergency_fallback(fb: &bootinfo::Framebuffer) {
    crate::fbcon::audit_with_splash_writer_held(|| {
        emergency(format_args!("paging: emergency serial fallback with splash writer held"));
        retained_emergency(format_args!("paging: retained serial fallback with splash writer held"));
    });
    {
        let _screen = SCREEN.lock();
        emergency(format_args!("paging: emergency serial fallback with console held"));
        retained_emergency(format_args!("paging: retained serial fallback with console held"));
    }
    // SAFETY: the audit supplies a live, directly mapped RAM framebuffer.
    let corner = (crate::mem::virt(fb.base) as *const u32).wrapping_add(
        (fb.height as usize - 1) * fb.stride as usize + fb.width as usize - 1);
    let before = unsafe { corner.read_volatile() };
    assert_ne!(before, 0);
    retained_emergency(format_args!("paging: retained console without clearing the screen"));
    assert_eq!(unsafe { corner.read_volatile() }, before);
    EMERGENCY.store(false, Ordering::Relaxed);
    crate::fbcon::audit_reset_abort();
    start_splash(bootinfo::splash::Rotation::Normal);
}
/// Qualification-only: bounded text, no queued-log drain or waiting for a lock.
/// A fault while reporting reaches the early recursive-fault retained halt.
#[cfg(any(feature = "apple-restart-qualification", all(target_arch = "aarch64", feature = "audit-test")))]
pub fn retained_emergency(a: fmt::Arguments) {
    struct Text { bytes: [u8; 256], used: usize }
    impl Write for Text {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let n = text.floor_char_boundary(self.bytes.len() - self.used);
            self.bytes[self.used..self.used+n].copy_from_slice(&text.as_bytes()[..n]);
            self.used += n;
            if n == text.len() { Ok(()) } else { Err(fmt::Error) }
        }
    }
    EMERGENCY.store(true, Ordering::Relaxed);
    crate::fbcon::abort_splash();
    let mut text = Text { bytes: [0; 256], used: 0 };
    let _ = text.write_fmt(a);
    let text = core::str::from_utf8(&text.bytes[..text.used]).unwrap_or("qualification retained");
    let mut guard = SCREEN.try_lock();
    let screen = guard.as_mut().and_then(|guard| guard.as_mut()).and_then(|screen|
        screen.emergency_output(false, false).then_some(screen));
    let _ = writeln!(Serial { screen }, "{text}");
}
#[allow(dead_code)]
pub fn init_framebuffer(console: Console) {
    *SCREEN.lock() = Some(console);
}
pub fn resume_framebuffer() {
    if let Some(screen) = SCREEN.lock().as_mut() { screen.clear(); }
}

pub fn pause_framebuffer() {
    drop(SCREEN.lock());
}

#[cfg(target_arch = "aarch64")]
pub fn start_splash(rotation: bootinfo::splash::Rotation) {
    if let Some(screen) = SCREEN.lock().as_mut() { screen.start_splash(rotation); }
}

pub fn end_splash() {
    let mut screen = SCREEN.lock();
    if let Some(console) = screen.as_mut() {
        console.end_splash();
        // The virtio surface belongs to its display owner after the first
        // mapping. The kernel diagnostic console remains on firmware displays.
        #[cfg(target_arch = "aarch64")]
        if console.is_ram_backed() {
            *screen = None;
        }
    }
}

pub fn splash_frame(now: u64) -> Option<crate::fbcon::SplashFrame> {
    SCREEN.try_lock()?.as_mut()?.splash_frame(now)
}

// Finite silent qualification only. Never count a banner request, text sent
// to USB, or a framebuffer address without readback as a visible notice.
#[cfg(feature="enchilada-indicator-check")]
static BANNER:AtomicBool=AtomicBool::new(false);
#[cfg(feature="enchilada-indicator-check")]
pub(crate) fn banner_on()->bool{BANNER.load(Ordering::Acquire)}
#[cfg(feature="enchilada-indicator-check")]
pub(crate) fn mic_banner(show:bool)->bool{
 let mut screen=SCREEN.lock();let Some(s)=screen.as_mut()else{return false};
 if show{if BANNER.swap(true,Ordering::AcqRel){return false}}
 else if !banner_on() || !s.mic_banner(true,true){return false}
 if !s.mic_banner(show,false)||!s.mic_banner(show,true){return false}
 if !show{BANNER.store(false,Ordering::Release)}true
}

#[cfg(feature="enchilada-wake-browser")]static SPEAK:AtomicBool=AtomicBool::new(false);
#[cfg(feature="enchilada-wake-browser")]pub(crate) fn speak_now()->bool{SPEAK.load(Ordering::Acquire)}
#[cfg(feature="enchilada-wake-browser")]pub(crate) fn command_prompt()->bool{
 let mut screen=SCREEN.lock();let Some(s)=screen.as_mut()else{return false};
 if !banner_on()||speak_now()||!s.mic_banner(true,true){return false}
 SPEAK.store(true,Ordering::Release);s.mic_banner(true,false)&&s.mic_banner(true,true)
}
