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

/// Operations of `PMIC_CONTROL` on a `PmicControl` resource whose base is the profile. A profile is a fixed set of
/// PMIC registers its holder may read and write and of peripherals whose arbiter interrupt channel it may use
/// (`qcom_spmi::controls::{read_allowed, write_allowed, irq_ppids}`); the sequences that use them run in the holder.
/// Anything outside the profile is AccessDenied with nothing done.
pub mod control {
    /// Profile 1: the key interrupt sources: the PON `KPDPWR` interrupt (PPID 0x008), PM8998 GPIO5 and GPIO6 (0x0c4,
    /// 0x0c5), their interrupt registers 0x11..=0x16. The slider and hall pins are their page holder's
    /// (`qcom_tlmm::arm`), not the kernel's.
    pub const PROFILE_KEYS_IRQ: u64 = 1;
    /// Profile 2: the vibration motor's buffer-mode registers (PMI8998 haptics, 0x3c000); never its voltage.
    pub const PROFILE_VIBRA: u64 = 2;
    /// (flat address | bytes 1..=8 << 32) -> the bytes, little endian. A flat address is `slave << 16 | address`.
    pub const READ: u64 = 8;
    /// (flat address | bytes 1..=8 << 32, the bytes little endian) -> 0. One arbiter write; no read-back.
    pub const WRITE: u64 = 9;
    /// (PPID, 1 on | 0 off) -> 0. The peripheral's interrupts accumulate into the arbiter's line, or stop.
    pub const IRQ_ENABLE: u64 = 10;
    /// (PPID) -> the peripheral's pending interrupt bits at the arbiter.
    pub const IRQ_STATUS: u64 = 11;
    /// (PPID, bits) -> 0. Clear pending bits at the arbiter; the peripheral's latch is cleared with WRITE.
    pub const IRQ_CLEAR: u64 = 12;
    /// () -> count | APID << 32: pending channels outside the profile that can have raised the line, and the last.
    pub const IRQ_FOREIGN: u64 = 13;
}
