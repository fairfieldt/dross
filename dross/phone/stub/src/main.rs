//! The first image to run on a phone: fill the screen, draw one line of registers, reset.
//!
//! ABL leaves a live framebuffer, but nothing says yet that CPU writes reach the command-mode panel. This answers that
//! with no driver, no device tree and no state. It runs at EL1 with the MMU off, from any 4 KiB-aligned address, and
//! touches only the framebuffer and PSCI. A read from the display controller is left out: one note calls it probably
//! safe if the display is running, others say to stay away from MDSS, and a read with a clock off could hang the phone.
#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

const FRAMEBUFFER: usize = 0x9d40_0000;
const WIDTH: usize = 1080;
#[cfg(not(feature = "enchilada"))]
const HEIGHT: usize = 2340;
#[cfg(feature = "enchilada")]
const HEIGHT: usize = 2280;
const STRIDE: usize = 4320;
// a8r8g8b8: B, G, R, A in memory.
const BACKGROUND: u32 = 0xff00_6080;
const FAULT_BACKGROUND: u32 = 0xffa0_0000;
const NO_RESET_BACKGROUND: u32 = 0xffa0_00a0;
const TEXT: u32 = 0xffff_ffff;
const SCALE: usize = 5;
const CELL: usize = 6 * SCALE;
const LEFT: usize = (WIDTH - 31 * CELL) / 2;
const TOP: usize = (HEIGHT - 7 * SCALE) / 2;
const RESET_DELAY_SECONDS: u64 = 10;
// Renegade's figure, for firmware that left CNTFRQ_EL0 at zero, which would reset before anyone could read the screen.
const FALLBACK_TIMER_HZ: u64 = 19_200_000;

global_asm!(
    r#"
    .section .head, "ax"
    .global _start
_start:
    b       entry
    .word   0
    .quad   0x80000                 // text_offset, which ABL never reads. It enters at base + 0x80000.
    .quad   __image_end             // image_size, with the stack.
    .quad   0xa                     // Little-endian, 4 KiB pages, anywhere in memory.
    .quad   0, 0, 0
    .ascii  "ARM\x64"
    .word   0

entry:
    msr     daifset, #0xf           // ABL masks I, F and A, but leaves D.
    msr     tpidr_el1, xzr
    adr     x9, vectors
    msr     vbar_el1, x9            // ABL's vectors are gone with its memory map.
    adr     x9, __stack_top
    mov     sp, x9
    isb
    bl      first_contact

    .balign 2048
vectors:
    .rept   16
    .balign 128
    b       vector
    .endr

vector:
    mrs     x9, tpidr_el1           // Faults so far. Paint the first, only try to reset on the next, then give up.
    add     x10, x9, #1
    msr     tpidr_el1, x10
    cbnz    x9, 1f
    adr     x9, __stack_top
    mov     sp, x9
    mrs     x0, esr_el1
    mrs     x1, elr_el1
    mrs     x2, far_el1
    bl      fault
1:  cmp     x9, #1
    b.ne    2f
    bl      system_reset
2:  wfi
    b       2b

    .global system_reset
system_reset:
    movz    x0, #0x0009
    movk    x0, #0x8400, lsl #16    // PSCI SYSTEM_RESET. The phone's conduit is smc; hvc reaches QHEE with unknown effect.
    smc     #0
    ret
"#
);

extern "C" {
    fn system_reset() -> u64;
}

macro_rules! read {
    ($register:literal) => {{
        let value: u64;
        unsafe { asm!(concat!("mrs {}, ", $register), out(reg) value, options(nomem, nostack)) };
        value
    }};
}

const FONT: [[u8; 7]; 16] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
    [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
    [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
    [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
    [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
    [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
    [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
];

fn pixel(x: usize, y: usize, colour: u32) {
    let at = (FRAMEBUFFER + y * STRIDE + x * 4) as *mut u32;
    unsafe { at.write_volatile(colour) };
}

/// Writes go straight to memory with the MMU off, but ABL's dirty lines could still be evicted over them, and the display
/// doesn't snoop. So drop those lines first, and clean again in case firmware's stage 2 made the writes cacheable after all.
fn clean_and_invalidate() {
    let line = 4usize << ((read!("ctr_el0") >> 16) & 0xf);
    let mut at = FRAMEBUFFER;
    while at < FRAMEBUFFER + HEIGHT * STRIDE {
        unsafe { asm!("dc civac, {}", in(reg) at, options(nostack)) };
        at += line;
    }
    unsafe { asm!("dsb sy", options(nostack)) };
}

/// `digits` hex digits of each value, with a gap between values.
fn paint(background: u32, values: &[(u64, u32)]) {
    clean_and_invalidate();
    let mut y = 0;
    while y < HEIGHT {
        let mut x = 0;
        while x < WIDTH {
            pixel(x, y, background);
            x += 1;
        }
        y += 1;
    }
    let mut x = LEFT;
    for &(value, digits) in values {
        let mut digit = digits;
        while digit > 0 {
            digit -= 1;
            draw_digit(x, ((value >> (4 * digit)) & 0xf) as usize);
            x += CELL;
        }
        x += CELL;
    }
    clean_and_invalidate();
}

fn draw_digit(left: usize, digit: usize) {
    let mut row = 0;
    while row < 7 {
        let mut column = 0;
        while column < 5 * SCALE {
            if FONT[digit & 0xf][row] >> (4 - column / SCALE) & 1 != 0 {
                let mut down = 0;
                while down < SCALE {
                    pixel(left + column, TOP + row * SCALE + down, TEXT);
                    down += 1;
                }
            }
            column += 1;
        }
        row += 1;
    }
}

/// Leaves the screen up long enough to read, then resets. If PSCI comes back, shows why and holds.
fn wait_then_reset() -> ! {
    let hz = match read!("cntfrq_el0") {
        0 => FALLBACK_TIMER_HZ,
        hz => hz,
    };
    let start = read!("cntvct_el0");
    while read!("cntvct_el0").wrapping_sub(start) < RESET_DELAY_SECONDS * hz {}
    let error = unsafe { system_reset() };
    paint(NO_RESET_BACKGROUND, &[(error, 16)]);
    loop {
        unsafe { asm!("wfi", options(nomem, nostack)) };
    }
}

#[no_mangle]
extern "C" fn first_contact() -> ! {
    paint(
        BACKGROUND,
        &[(read!("currentel"), 2), (read!("midr_el1"), 8), (read!("mpidr_el1"), 10), (read!("ctr_el0"), 8)],
    );
    wait_then_reset()
}

#[no_mangle]
extern "C" fn fault(esr: u64, elr: u64, far: u64) -> ! {
    paint(FAULT_BACKGROUND, &[(esr, 8), (elr, 10), (far, 10)]);
    wait_then_reset()
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    wait_then_reset()
}
