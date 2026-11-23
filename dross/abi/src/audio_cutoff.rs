// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed AP88 actuator authority. This is neither a codec-mute nor a DMA-stop ABI.
//! Native grants: the low-check, and one bounded muted-init window with no RENEW.
pub const VERSION: u64 = 1;
pub const NATIVE_LOW_SCOPE: u64 = 0x8112_0088;
/// J413 protected speaker lease: CLAIM, one BEGIN_MUTED_INIT window (kernel
/// cutoff at its deadline or on owner loss), RENEW only with a contiguous
/// 4096-frame feedback receipt and four gain readbacks, REVOKE and QUERY.
pub const NATIVE_MUTED_INIT_SCOPE: u64 = 0x8112_0089;
pub const CLAIM: u64 = 0;
pub const BEGIN_MUTED_INIT: u64 = 1;
pub const RENEW: u64 = 2;
pub const REVOKE: u64 = 3;
pub const LOW_CHECK: u64 = 4;
pub const QUERY: u64 = 5;
/// Kernel fixture operation: compiled only for the exact QEMU RAM-only board.
/// The kernel refuses that fixture build on Apple boards. No native MMIO path.
pub const FIXTURE_RUN: u64 = 0x100;
pub const FIXTURE_ARM_HIGH_CLOSE: u64 = 0x101;
pub const FIXTURE_REPORT_HIGH_CLOSE: u64 = 0x102;
pub const FIXTURE_REPORT_EXIT: u64 = 0x103;
pub const FIXTURE_SCOPE: u64 = 0x5145_4d55;
pub const FIXTURE_OWNER_SCOPE: u64 = 0x5145_4d56;
pub const FIXTURE_CLOSE_SCOPE: u64 = 0x5145_4d57;
pub const FIXTURE_EXIT_SCOPE: u64 = 0x5145_4d58;
pub const LOW_CHECK_NS: u64 = 100_000_000;
pub const MAX_LOW_CHECKS: u64 = 32;
pub const FLAG_LOW_ONLY: u64 = 1;
pub const FLAG_RAM_ONLY: u64 = 2;
pub const FLAG_GPIO_PMGR_RAW_PAGE_TCB: u64 = 4;
pub const FLAG_NO_NATIVE_HIGH_PROFILE: u64 = 8;
/// High only inside kernel deadlines extended by feedback receipts (RENEW).
pub const FLAG_FEEDBACK_RENEW: u64 = 32;
/// (cap, operation, epoch, input-or-output pointer, exact bytes, 0).
/// CLAIM: epoch/pointer/bytes zero; returns epoch. BEGIN/REVOKE/LOW_CHECK:
/// pointer/bytes zero. BEGIN and LOW_CHECK return cutoff deadline; REVOKE
/// returns low observation time. RENEW consumes exactly Feedback::BYTES;
/// QUERY writes exactly Snapshot::BYTES. Rights: READ for QUERY, WRITE otherwise.
/// All ordinary calls reject non-CPU0 BEFORE entering the actuator Gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Feedback {
    pub sequence: u64,
    pub command_serial: u64,
    pub started_ns: u64,
    pub completed_ns: u64,
    pub gains_observed_ns: u64,
    pub gain_mask: u64,
}
impl Feedback {
    pub const BYTES: usize = 48;
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        let w = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
        Some(Self {
            sequence: w(0),
            command_serial: w(1),
            started_ns: w(2),
            completed_ns: w(3),
            gains_observed_ns: w(4),
            gain_mask: w(5),
        })
    }
}
/// Fixed, sequentially sampled receipt. All timestamps use kernel monotonic
/// nanoseconds. low_* proves only the named store/readback in that epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Snapshot {
    pub version: u64,
    pub scope: u64,
    pub epoch: u64,
    pub phase: u64,
    pub error: u64,
    pub armed_deadline_ns: u64,
    pub last_deadline_ns: u64,
    pub generation: u64,
    pub armed_ns: u64,
    pub irq_entry_ns: u64,
    pub irq_lock_ns: u64,
    pub low_started_ns: u64,
    pub low_completed_ns: u64,
    pub pin_before: u64,
    pub pin_after: u64,
    pub power_before: u64,
    pub power_after: u64,
    pub low_writes: u64,
    pub high_writes: u64,
    pub max_gate_wait_ns: u64,
    pub max_gate_hold_ns: u64,
    pub last_gate_wait_ns: u64,
    pub last_gate_hold_ns: u64,
    pub last_gate_cpu: u64,
    pub last_gate_daif: u64,
    pub closes: u64,
    pub flags: u64,
    pub claim_count: u64,
    pub reserved: [u64; 4],
}
impl Snapshot {
    pub const BYTES: usize = 256;
    pub fn encode(self) -> [u8; Self::BYTES] {
        let w = [
            self.version,
            self.scope,
            self.epoch,
            self.phase,
            self.error,
            self.armed_deadline_ns,
            self.last_deadline_ns,
            self.generation,
            self.armed_ns,
            self.irq_entry_ns,
            self.irq_lock_ns,
            self.low_started_ns,
            self.low_completed_ns,
            self.pin_before,
            self.pin_after,
            self.power_before,
            self.power_after,
            self.low_writes,
            self.high_writes,
            self.max_gate_wait_ns,
            self.max_gate_hold_ns,
            self.last_gate_wait_ns,
            self.last_gate_hold_ns,
            self.last_gate_cpu,
            self.last_gate_daif,
            self.closes,
            self.flags,
            self.claim_count,
            self.reserved[0],
            self.reserved[1],
            self.reserved[2],
            self.reserved[3],
        ];
        let mut b = [0; Self::BYTES];
        for (i, x) in w.into_iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
        }
        b
    }
}
const _: () = assert!(core::mem::size_of::<Feedback>() == Feedback::BYTES);
const _: () = assert!(core::mem::size_of::<Snapshot>() == Snapshot::BYTES);
