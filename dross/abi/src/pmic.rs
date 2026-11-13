// SPDX-License-Identifier: GPL-2.0-only
//! Operations of the `PMIC` call on a `PmicRead` resource. Reads only: the call has no write operation.
//! A flat PMIC address is `slave << 16 | address` (20 bits).

/// () -> arbiter hardware version word.
pub const VERSION: u64 = 0;
/// (PPID, n) -> the nth channel mapped to the PPID, inside the resource's range:
/// bits 0..9 APID, 10..12 write-owner EE, 13 interrupt-owner flag, 14 the channel the driver would use,
/// 16..25 how many channels map the PPID. NotFound past the last one.
pub const PERIPHERAL: u64 = 1;
/// (flat address, bytes 1..=8) -> the bytes, little endian, from one observer read.
pub const READ: u64 = 2;
/// () -> kind << 32 | status of the last failed transaction. Kinds: 1 denied, 2 failed, 3 dropped, 4 timed out
/// (the service stops), 5 no channel for the peripheral, 6 not the write owner, 7 forbidden register,
/// 8 invalid request, 9 unsupported arbiter version (status is the version word).
pub const LAST_FAILURE_OP: u64 = 3;
/// () -> 0. One bounded step of waiting for a key: the kernel borrows the finite-boot guard for at most 1 s and
/// completes it, which may pet the watchdog (not in the first 2 s, not after 60 s from arming). Between steps
/// the caller polls with `READ` and sleeps; a caller that stops stepping is reset by the watchdog.
pub const KEY_WAIT_STEP: u64 = 4;

/// Operations of `PMIC_CONTROL` on a `PmicControl` resource whose base is the profile.
/// Every operation is a named, bounded action; there is no register or value operand beyond the small ones below.
pub mod control {
    /// Profile 1: the key interrupt sources. Source numbers: 0 power key (PON), 1 volume down (PM8998 GPIO5),
    /// 2 volume up (GPIO6), 3..=6 TLMM pins 24, 52, 124, 126 (slider bottom, middle, hall sensor, slider top).
    pub const PROFILE_KEYS_IRQ: u64 = 1;
    /// Profile 2: the notification LED.
    pub const PROFILE_LED: u64 = 2;
    /// Profile 3: the vibration motor.
    pub const PROFILE_VIBRA: u64 = 3;
    /// (source) -> 0. Both-edge interrupt on, read back; refused if the source is already enabled by someone else.
    pub const IRQ_ARM: u64 = 0;
    /// (source) -> 0. Interrupt off and anything latched cleared.
    pub const IRQ_DISARM: u64 = 1;
    /// (0 PMIC arbiter | 1 TLMM summary) -> edges serviced in bits 0..15; bit 31 set when the interrupt had no
    /// explanation among the armed sources (the caller must then leave the GIC line masked).
    pub const IRQ_SERVICE: u64 = 2;
    /// (source) -> edges counted since arming.
    pub const IRQ_COUNT: u64 = 3;
    /// (0 | 1) -> unexplained interrupts of that controller since boot.
    pub const IRQ_STRAY: u64 = 4;
    /// (channel 0 blue, 1 green, 2 red; duty 0..=128 of 512) -> the channel's enable control byte in bits 0..7 and the
    /// TRILED enable byte in bits 8..15, read after the change. Duty 0 is off.
    pub const LED_SET: u64 = 10;
    /// () -> 0. All three channels off.
    pub const LED_ALL_OFF: u64 = 11;
    /// (sample byte 1..=0x28, milliseconds 1..=200) -> status | enable << 8 | play << 16 read after the stop, and the
    /// same three read right after the start in bits 24..47.
    /// The kernel starts, waits the time itself, stops and switches the module off inside this call. At least
    /// 500 ms must separate two pulses.
    pub const VIBRA_PULSE: u64 = 20;
}
