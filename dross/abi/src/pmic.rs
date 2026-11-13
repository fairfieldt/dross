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
