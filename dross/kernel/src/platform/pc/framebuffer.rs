//! The log on the loader's framebuffer (GRUB's `gfxpayload`): what the screen shows when the loader left text mode,
//! on a machine with no serial port.
//!
//! The framebuffer is device memory far above the direct map, so its console starts when the kernel can map it:
//! after the frame allocator, before anything that depends on the machine's timers and interrupt controllers. What
//! the log said before that is kept here and drawn first, so the screen has the log from its first line. A kernel
//! that stops earlier still shows nothing; the text screen (`vga`) is the one that is there from the first byte.
use core::sync::atomic::{AtomicBool, Ordering};

use crate::fbcon::Console;
use bootinfo::Framebuffer;

/// More than the kernel says before it has its memory: its name, the CPU, the loader and the memory map.
const KEPT_BYTES: usize = 2048;

struct Kept {
    bytes: [u8; KEPT_BYTES],
    used: usize,
}

static KEPT: spin::Mutex<Kept> = spin::Mutex::new(Kept { bytes: [0; KEPT_BYTES], used: 0 });
static KEEPING: AtomicBool = AtomicBool::new(false);

/// The loader left a framebuffer the console can draw on: the log is kept until `start`.
pub fn expect() {
    KEEPING.store(true, Ordering::Relaxed);
}

/// One byte of the log.
pub fn put(byte: u8) {
    if KEEPING.load(Ordering::Relaxed) {
        let mut kept = KEPT.lock();
        if kept.used < KEPT_BYTES {
            let at = kept.used;
            kept.bytes[at] = byte;
            kept.used += 1;
        }
    }
}

/// Maps the framebuffer and makes it the log's screen, starting with what the log has said so far.
pub fn start(fb: &Framebuffer) {
    let address = crate::mem::map_mmio(fb.base, fb.size);
    let console = Console::at(fb, address);
    KEEPING.store(false, Ordering::Relaxed);
    let Some(mut console) = console else { return };
    let kept = KEPT.lock();
    for &byte in &kept.bytes[..kept.used] {
        console.put(byte as char);
    }
    super::log::init_framebuffer(console);
}
