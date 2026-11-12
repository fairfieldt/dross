// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact trusted initial-boot all-stream PCIe deny owner; never a DMA Domain.
pub const VERSION: u64 = 1;
pub const SCOPE: u64 = 0x8112_0002;
pub const BEGIN: u64 = 0;
pub const CHECK: u64 = 1;
pub const INFO: u64 = 2;
pub const WORD: u64 = 3;
pub const FAULT: u64 = 4;
pub const EPOCH: u64 = 1;
pub const MAX_RUN_NS: u64 = 2_000_000_000;
/// syscall122(cap,op,epoch,argument,index,0). BEGIN requires epoch/index0;
/// argument is the trusted owner's UNCHANGED original absolute deadline.
/// Remaining budget must be positive and <=2s; it is never renewed. Returns1.
/// CHECK requires argument/index0; returns latest checked clock watermark.
/// Software clock/closure only; merge watermark before later access/success.
/// INFO(index):0version,1scope,2epoch,3original deadline,4phase,5stores,
/// 6before count,7after count,8last checked clock.  WORD(argument=0before/1after,index) returns
/// (register key<<32)|value. Keys:1=config(rid<<12|offset),2=DART,3=port.
/// FAULT(index):0source,1event_ns,2sample_ns,3valid bitmap,4attempts,
/// 5..44 cached raw DART prefix in cold_boundary::WORDS order; NotFound if none.
/// INFO/WORD/FAULT are cached diagnostics, available after closure/deadline/failure;
/// they are NOT current validity, drain, reset, requester or DMA-stop proof.
/// Resource subtype13, exact size1, READ|WRITE|TRANSFER; never DUPLICATE/MAP.
/// BEGIN permanently binds exact Process/Resource/slot and removes TRANSFER.
/// Failed or consumed attempts cannot retry; close/death retain deny custody.
pub const PHASE_FRESH: u64 = 0;
pub const PHASE_PREPARING: u64 = 1;
pub const PHASE_DENY_ONLY: u64 = 2;
pub const PHASE_CLOSED: u64 = 3;
