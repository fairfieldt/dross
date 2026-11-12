// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact trusted initial-boot all-stream PCIe deny owner; never a DMA Domain.
pub const VERSION: u64 = 1;
pub const SCOPE: u64 = 0x8112_0002;
pub const BEGIN: u64 = 0;
pub const CHECK: u64 = 1;
pub const INFO: u64 = 2;
pub const WORD: u64 = 3;
pub const FAULT: u64 = 4;
/// Fixed DenyOnly continuation; no address/value or deadline operand.
/// Callable by the bound factory owner. Production callers do not invoke it;
/// this is caller dormancy, not a native NotSupported enforcement gate.
pub const TOPOLOGY: u64 = 5;
/// Cached topology words only; never live validity. argument/floor0.
/// index0 chip,1 EROM pointer,2 raw count,3 reread count,4 wrapper-valid bits,
/// 5 transport-complete (not policy validity),6..13 CR4/D11[0..3] IOCTL/reset,
/// 14.. raw EROM then reread EROM. Partial words survive failed attempts.
/// 0x10000..0x10005 last BAR sample: page,offset,raw-present,raw,validation,
/// error status. Validation:0pending,1valid,2failed. Failed raw is diagnostic
/// only and never feeds parsing/qualification. Error status is a signed ABI
/// Error represented as u64; zero when no validation error was recorded.
pub const TOPOLOGY_WORD: u64 = 6;
/// Endpoint-local Passive1 only; fixed operands, never address/value.
/// Callable by the bound owner after TopologyQualified. The explicit private
/// cold-passive1 qualification mode invokes it; deny/topology controls do not.
/// A prepared qualification packet is not physical acceptance.
/// Same epoch1, argument/index0 and latest floor; returns final watermark.
pub const PASSIVE1:u64=7;
/// Cached passive observations/attempts only; argument/floor0. No live reads.
/// Headers0complete,1events,2auditwords,3storeattempts,4originaldeadline,
/// 5watermark,6signed error as u64,7eventlimit;8..15validated IOCTL/reset
/// for CR4,D11[0..3],16validbits.32..543events packed tag/status/raw;
/// tag:kind low4(1read,2store,3wait),core<<4,word/write/delay<<8,
/// rawpresent bit14,attempt bit15. Status0pending,1valid,negative ABI error
/// as u16.1024..2047fresh EROM audit;0x2000..0x21ffevent clock samples.
/// 0x10000..0x10005last inventory BAR sample (TOPOLOGY_WORD layout).
/// Complete denotes source-sequence/transport completion, not live policy
/// validity. Guard-valid reads may precede a later sequence failure; terminal
/// phase and the complete/error fields must be assessed separately.
/// Invalid/pending raw and uncertain store attempts are diagnostic only.
pub const PASSIVE_WORD:u64=8;
/// One coherent cached progress word; no clocks, device access or validity check.
/// argument/index/floor=0. Epoch0 or1 before BEGIN; epoch1 after binding.
/// READ and the current exact Process/Resource/slot are required. Contended
/// authentication returns Busy; this read never waits on active admission.
/// Bits0..7 stage,8..15 opcode,16..31 outcome,32..63 wrapping revision.
/// Outcome0=pending,1=success,otherwise a signed ABI Error as u16.
/// Revisions count published boundary markers, not hardware work or time.
/// Marker publication is bounded/best-effort; contention may drop a marker.
/// Before BEGIN establishes an exact diagnostic owner, only pristine0 is
/// visible. The exact owner can inspect entry and refused-return markers even
/// before hardware admission. Never validity, deadline renewal, cancellation,
/// completion, or permission for later I/O.
pub const PROGRESS: u64 = 9;
/// Private diagnostic publisher. Same bounded READ authentication as PROGRESS;
/// epoch1, argument=user cached progress word, index/floor0. Returns one kernel
/// progress snapshot and appends the numeric pair to the cached kernel ring.
/// Busy means authentication/ring contention: no waiting or console delivery.
/// This opcode never publishes a boundary marker or changes owner state.
pub const PROGRESS_LOG: u64 = 10;
pub const PROGRESS_PRISTINE: u8 = 0;
pub const PROGRESS_SYSCALL_ENTRY: u8 = 1;
pub const PROGRESS_CONTROLLER_ENTRY: u8 = 2;
pub const PROGRESS_CONTROLLER_RETURN: u8 = 3;
pub const PROGRESS_SYSCALL_RETURN: u8 = 4;
pub const PROGRESS_CLAIM_ENTRY: u8 = 5;
pub const PROGRESS_CLAIM_RETURN: u8 = 6;
pub const PROGRESS_PENDING: u16 = 0;
pub const PROGRESS_SUCCESS: u16 = 1;
pub const EPOCH: u64 = 1;
pub const MAX_RUN_NS: u64 = 2_000_000_000;
/// syscall122(cap,op,epoch,argument,index,floor). BEGIN requires epoch/index0;
/// argument is the trusted owner's UNCHANGED original absolute deadline.
/// Remaining budget must be positive and <=2s; it is never renewed. BEGIN
/// passes the Engine latest clock floor and returns
/// the final checked watermark; epoch is the fixed one-use EPOCH1. Merge the
/// returned watermark BEFORE any user clock read, access or publication.
/// TOPOLOGY/PASSIVE1 require epoch1, argument/index0 and carries the latest clock floor;
/// it returns the final watermark to merge before further clock reads/access.
/// Other non-BEGIN calls require floor0. CHECK requires argument/index0 and returns
/// the latest checked clock watermark.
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
pub const PHASE_TOPOLOGY_QUALIFIED: u64 = 4;
pub const PHASE_PASSIVE1:u64=5;

/// Shared marshalling for the actual SVC caller and source-coupled CPU transport.
pub const fn arguments(
    cap: u64,
    op: u64,
    epoch: u64,
    arg: u64,
    index: u64,
    floor: u64,
) -> [u64; 6] {
    [cap, op, epoch, arg, index, floor]
}
