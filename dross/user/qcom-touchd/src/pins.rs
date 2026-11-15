// SPDX-License-Identifier: GPL-2.0-only
//! The sensor's five TLMM pins, one page each (pinctrl-sdm845-v2 PINGROUP: CTL at 0, IO at 4, INTR_CFG at 8).
//! CTL: pull bits 1:0 (3 = pull-up), function bits 5:2, drive bits 8:6 (2 mA per step from 2 mA), output enable bit 9.
//! IO: bit 0 the input level, bit 1 the output latch. INTR_CFG: interrupt on bit 0, polarity 1, detection 3:2, raw
//! status 4, target 7:5, direct connection 8.

/// The pins in the order the driver indexes them, by TLMM number.
pub const NUMBERS: [u8; 5] = [49, 50, 88, 99, 125];
/// I2C12 clock and data, function 1 (`qup12`).
pub const SCL: usize = 0;
pub const SDA: usize = 1;
/// The sensor's 1.8 V IO supply enable (`synaptics,1v8-gpio`), an output.
pub const VIO: usize = 2;
/// The sensor's reset (`synaptics,reset-gpio`), an output, active low.
pub const RESET: usize = 3;
/// The sensor's attention line (`synaptics,irq-gpio`, level low), an input with pull-up.
pub const ATTENTION: usize = 4;

pub const CTL: u32 = 0;
pub const IO: u32 = 4;
pub const INTR_CFG: u32 = 8;
const OUTPUT_ENABLE: u32 = 1 << 9;
/// INTR_CFG: the interrupt on, raw status, direct connection; TARGET_APPS in bits 7:5.
const INTERRUPT: u32 = 1;
const RAW_STATUS: u32 = 1 << 4;
const DIRECT_CONNECT: u32 = 1 << 8;
const TARGET_APPS: u32 = 3;
const FUNCTION: u32 = 0xf << 2;
/// Bus pins: function 1, 2 mA, no pull (the board's `qupv3_se12_i2c_active`).
const BUS: u32 = 1 << 2;
/// Reset and attention when active: GPIO, 16 mA, pull-up (`ts_active`).
const ACTIVE: u32 = 7 << 6 | 3;

/// What the pins are reached through: the driver's mappings of the kernel's pin pages, or a test's model.
pub trait Board {
    fn read(&mut self, pin: usize, offset: u32) -> u32;
    fn write(&mut self, pin: usize, offset: u32, value: u32);
    fn delay_ms(&mut self, ms: u64);
}

/// A pin that did not read as the sequence needs: which, which register and what it held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub pin: u8,
    pub offset: u32,
    pub value: u32,
}
type Result = core::result::Result<(), Refused>;

fn refused(board: &mut impl Board, pin: usize, offset: u32) -> Refused {
    Refused { pin: NUMBERS[pin], offset, value: board.read(pin, offset) }
}

fn control(board: &mut impl Board, pin: usize, mask: u32, value: u32) -> Result {
    let expected = (board.read(pin, CTL) & !mask) | (value & mask);
    board.write(pin, CTL, expected);
    if board.read(pin, CTL) != expected {
        return Err(refused(board, pin, CTL));
    }
    Ok(())
}

/// R11 msm_gpio_direction_output: the output latch before output enable.
fn output(board: &mut impl Board, pin: usize, high: bool) -> Result {
    let latch = (board.read(pin, IO) & !2) | if high { 2 } else { 0 };
    board.write(pin, IO, latch);
    if board.read(pin, IO) & 2 != latch & 2 {
        return Err(refused(board, pin, IO));
    }
    control(board, pin, OUTPUT_ENABLE, OUTPUT_ENABLE)
}

/// Before the supplies: the bus pins on I2C12 and the sensor held in reset with its IO supply off.
///
/// Refuses, before writing, a pin with its TLMM direct connection on (INTR_CFG bit 8), any pin but attention with its
/// interrupt on (bit 0), a bus pin driven as an output, or a sensor pin given to another function. The attention
/// pin's interrupt is this driver's (the kernel turns it off when a run's handle closes); one left on is turned off.
/// The state a previous run leaves passes, whether it stopped or died.
pub fn hold(board: &mut impl Board) -> Result {
    for pin in 0..NUMBERS.len() {
        let cfg = board.read(pin, INTR_CFG);
        if cfg & DIRECT_CONNECT != 0 || pin != ATTENTION && cfg & INTERRUPT != 0 {
            return Err(refused(board, pin, INTR_CFG));
        }
        let ctl = board.read(pin, CTL);
        let wrong = if pin == SCL || pin == SDA { ctl & OUTPUT_ENABLE != 0 } else { ctl & FUNCTION != 0 };
        if wrong {
            return Err(refused(board, pin, CTL));
        }
    }
    attention_off(board)?;
    for pin in [SCL, SDA] {
        control(board, pin, 0x1ff, BUS)?;
    }
    output(board, RESET, false)?;
    output(board, VIO, false)
}

fn attention_off(board: &mut impl Board) -> Result {
    let cfg = board.read(ATTENTION, INTR_CFG);
    if cfg & INTERRUPT != 0 {
        board.write(ATTENTION, INTR_CFG, cfg & !INTERRUPT);
        if board.read(ATTENTION, INTR_CFG) & INTERRUPT != 0 {
            return Err(refused(board, ATTENTION, INTR_CFG));
        }
    }
    Ok(())
}

/// The attention line's trigger, as R11 msm_gpio_irq_set_type sets IRQ_TYPE_LEVEL_LOW: detection level (bits 3:2 = 0),
/// polarity low (bit 1 clear), raw status on (bit 4), routed to the application processor (bits 7:5 = 3). The
/// interrupt stays off: the kernel turns it on when the driver binds `resource/qcom-touch-irq`.
pub fn arm_attention(board: &mut impl Board) -> Result {
    let cfg = board.read(ATTENTION, INTR_CFG);
    let level_low = (cfg & !(INTERRUPT | 1 << 1 | 3 << 2 | 7 << 5)) | RAW_STATUS | TARGET_APPS << 5;
    board.write(ATTENTION, INTR_CFG, level_low);
    if board.read(ATTENTION, INTR_CFG) != level_low {
        return Err(refused(board, ATTENTION, INTR_CFG));
    }
    Ok(())
}

/// After the supplies (power profile 4 held): 10 ms, VIO on, 10 ms, reset high 10 ms, low 10 ms, high; then the active
/// pin state, 100 ms for the sensor to start, and every pin read back.
pub fn release(board: &mut impl Board) -> Result {
    board.delay_ms(10);
    output(board, VIO, true)?;
    board.delay_ms(10);
    output(board, RESET, true)?;
    board.delay_ms(10);
    output(board, RESET, false)?;
    board.delay_ms(10);
    output(board, RESET, true)?;
    control(board, RESET, 0x1ff, ACTIVE)?;
    control(board, ATTENTION, 0x3ff, ACTIVE)?;
    board.delay_ms(100);
    for pin in [SCL, SDA] {
        if board.read(pin, CTL) & 0x3ff != BUS {
            return Err(refused(board, pin, CTL));
        }
    }
    for pin in [VIO, RESET] {
        if board.read(pin, CTL) & (FUNCTION | OUTPUT_ENABLE) != OUTPUT_ENABLE {
            return Err(refused(board, pin, CTL));
        }
        if board.read(pin, IO) & 2 == 0 {
            return Err(refused(board, pin, IO));
        }
    }
    if board.read(ATTENTION, CTL) & 0x3ff != ACTIVE {
        return Err(refused(board, ATTENTION, CTL));
    }
    Ok(())
}

/// A stopping run's sensor: held in reset with its IO supply off, so it neither asserts attention nor answers on the
/// bus until the next run's `release`. The supplies stay with the power lease, which passes to the next run.
pub fn quiesce(board: &mut impl Board) -> Result {
    attention_off(board)?;
    output(board, RESET, false)?;
    output(board, VIO, false)
}

