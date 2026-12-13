//! The log on the loader's framebuffer (GRUB's `gfxpayload`): what the screen shows when the loader left text mode,
//! on a machine with no serial port.
//!
//! The framebuffer is device memory far above the direct map, so its console starts when the kernel can map it:
//! after the frame allocator, before anything that depends on the machine's timers and interrupt controllers. What
//! the log said before that is kept here and drawn first, so the screen has the log from its first line. A kernel
//! that stops earlier still shows nothing; the text screen (`vga`) is the one that is there from the first byte.
use core::sync::atomic::{AtomicBool, Ordering};

use crate::fbcon::Console;
use bootinfo::{Framebuffer, splash::{self, Rotation}};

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

/// Inspect only the plain desktop bundle's directory. No decompression
/// before the clock starts; diagnostic images and camera boots keep text.
fn rotation(info: &super::multiboot::Info) -> Option<Rotation> {
    if info.command_line().split_whitespace().any(|word| word == "font=large") {
        return None;
    }
    let (_, bytes) = super::boot_module(info)?;
    let directory = boot_bundle::directory::Directory::parse(bytes).ok()?;
    let m = directory.find(splash::MODULE)?;
    Rotation::decode(&bytes[m.offset..m.offset + m.size])
}

/// Map once and paint the first picture instead of clearing to black.
/// Sample the counter before replaying the buffered log into its rows.
pub fn start(fb: &Framebuffer, info: &super::multiboot::Info) -> Option<u64> {
    let address = crate::mem::map_mmio(fb.base, fb.size);
    let console = Console::create(fb, address, rotation(info));
    KEEPING.store(false, Ordering::Relaxed);
    let mut console = console?;
    let painted = console.showing_splash().then(crate::cpu::rdtsc);
    let kept = KEPT.lock();
    for &byte in &kept.bytes[..kept.used] {
        console.put(byte as char);
    }
    super::log::init_framebuffer(console);
    painted
}
