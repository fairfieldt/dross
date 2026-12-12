//! The log on COM1 at 115200 8N1, where there is one: QEMU's `-serial`. The VAIO has no serial port, and a port
//! that isn't there reads as zeros or ones, so a 16550's loopback has to prove the data path first.
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu::{inb, outb};

const COM1: u16 = 0x3f8;
static READY: AtomicBool = AtomicBool::new(false);

pub fn init() {
    // SAFETY: COM1's registers: no interrupts, divisor 1 (115200), 8N1, FIFOs on; then loopback, which doesn't
    // drive the pins, and back to normal with DTR and RTS.
    unsafe {
        for (register, value) in [(1, 0x00u8), (3, 0x80), (0, 0x01), (1, 0x00), (3, 0x03), (2, 0xc7), (4, 0x1e)] {
            outb(COM1 + register, value);
        }
        outb(COM1, 0xae);
        let mut ready = false;
        for _ in 0..4096 {
            if inb(COM1 + 5) & 1 != 0 {
                ready = inb(COM1) == 0xae;
                break;
            }
        }
        outb(COM1 + 4, 0x03);
        READY.store(ready, Ordering::Relaxed);
    }
}

pub fn put(byte: u8) {
    if !READY.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: COM1 answered its loopback; the wait for room in the transmitter is bounded.
    unsafe {
        for _ in 0..100_000 {
            if inb(COM1 + 5) & 0x20 != 0 {
                break;
            }
        }
        outb(COM1, byte);
    }
}
