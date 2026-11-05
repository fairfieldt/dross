# Fixed cold PGFSM status observation

`deck-acp-pgfsm` is a separate experimental fixture. Native135 completed the
bounded cold observation below. The original
`deck-acpcheck` main, guard/protocol bodies, tests, native130 evidence and frozen
ELF are unchanged. The package adds this bin and one library module declaration;
no original observer mode is replaced. Later images require separate review.

The approved source scope is two fixed COMMAND-word attempts followed, only
after all guards, by one32-bit `ACP_PGFSM_STATUS` observation. No PMCSR,
vendor/SMN, clock, power-gate, reset, engine, SRAM/PTE, IRQ, DMA or firmware write
is present. There is no System/suspend, power-control, result or readiness role,
public option, retry, fallback, poll, engine-inactivity proof or storage/ACP
driver claim. Completion means the bounded sample and post-guards succeeded;
it supplies no PM readiness.

## Native135 accepted observation

Native135 ran the exact frozen provider e946486f and fixture f9d3e5f after all four
inherited cold graphics checks. It completed the two COMMAND16 preparations
0000→0400→0402 and its one1428 load returned raw 0, the Linux power-on FSM value
at that sample. The actual result was stageComplete/complete=true, with two
command attempts and one load attempt. This does not establish DMA/engine idle,
clock ownership, reset state, power quiescence or readiness for S3.

All four fresh APR replies had the same nonce, sequences1..4, cold Running/
epoch0/saved0 and stable 22-field first/last parent snapshots. Root independently
checked parent3.end≤read-before≤read-after≤parent4.start. The returned read was
bracketed by guest nanoseconds29383679340..29384164938; that bracket includes
intent logging/syscalls and is not a measured bus-load latency. The final keeper
log followed, retaining the owner/endpoints/mapping until full reset.

Root verified normal return to Stock with BootCurrent0000 and no BootNext,
without issuing a reset. No additional post-probe Vulkan or bulk Ethernet test
was run; do not infer one from the initial graphics gates or log access.
Evidence is in results/deck-20261104/boot135/diagnostic-result.json and
native-ACP-status-proof-log.txt; recovery was independently confirmed by root.
The source/runtime checkpoint is 56e278a and the exact freeze remains
target/acp-pgfsm-review-2. This docs-only acceptance update changes no runtime
source or ELF. It accepts one experimental status observation, no ACP power
owner, always-on clock, engine-inactivity, D3 or physical S3 result.

## Source context and limits

Pinned Linux v6.11 `sound/soc/amd/vangogh/pci-acp5x.c:25–46` first reads
PGFSM_STATUS before its ACP power-on/control/reset/clock programming.
`vg_chip_offset_byte.h:120` identifies internal01241428; acp5x.h defines
physical base01240000 and acp_readl subtracts that base, so BAR offset is1428.
The mask/values in acp5x.h are0 on,1 on-progress,2 off,3 off-progress.
Only the first status-register access context is adopted: no subsequent Linux
power write or polling loop is ported.

This is source support for one reviewed experiment after PCI enable/parent
guards, not an always-on aperture guarantee. Linux has additional platform/
parent context; PCI-D0 does not prove ACP's independently firmware-controlled
clocks. No unconditional `_PS0` call is inferred or executed. The captured ACP
firmware methods and separate proposal remain relevant, not an authority to
invoke their mailbox/PGFSM writes. See the frozen source-only plan at
results/deck-20261104/acp-pgfsm-observe-plan-1/PLAN.md and its primary references.

A configuration or MMIO CPU load may stall in hardware. Software deadlines
bound accepted progress and attempts; they cannot cancel such a load. An outer
finite watchdog/full reset is recovery, never proof of a completed sample.

## Retained one-shot sequence

Use the same private long-lived CPU0 fixture context as130, after all four cold
graphics checks. A future image must keep Ethernet/GPU/USB live and exclude all
PCI/ACPI/device PM coordinators, System roles and ancestor mutations. No shared
bridge is OPENed. The source-level launch shape is simply:

```
native deck-acp-pgfsm %cpu=0
```

This is integration documentation, not an image/hardware authorization. It must
use the exact reviewed successor PCID with APR1/APA1 support and its compatible
kernel/ABI source, never an older provider or mixed private image.

Before LIST/OPEN, the fixture duplicates and retains that exact `pci` endpoint.
One monotonic5s budget includes all RPCs, guards, preparation, mapping, intent
logging, the load and post-guards; each RPC is at most1s. No reply is accepted
at or after its deadline. Timeout, clock rollback/overflow, malformed/late reply,
unexpected handles, server refusal or guard failure stops traffic permanently.

1. LIST and exact0405 OPEN must agree byte-for-byte on the qualified inventory:
  1022:15e2/rev50/class048000/rawheader80/subsystem1e44:1776, nonzero assigned
  32-bit non-prefetch BAR0 of exactly40000, all other BARs unused. It does not
   size/probe a BAR. Native130's80380000 is provenance, not a live constant.
2. Reuse the original32-read fixed leaf snapshot/known-cap qualification. Require
   exact COMMAND0000,STATUS0010,PMCSR0008,MSI0080,interrupt line/pin02ff and no
   PCI/PCIe error, transaction pending or link training. Check the original
   immutable schema fields again on every later guard. Unexpected initial0400,
  0402,BME/I/O/MSI/PME/pending state refuses; no generic RMW/enable helper runs.
3. Send actual APR1 phase1 with one nonzero nonce and sequence1 on this same
   owned endpoint. Strictly decode the actual provider APA1 reply, cold Running/
   epoch0/saved0, fixed0041 schema, live BAR/window/routing/roster sample and
   exact correlation. Provider timestamps must lie inside this RPC's caller
   interval. No phase1 success means no write, mapping or load.
4. Attempt exactly CONFIG_WRITE0405/offset04/width2/value0400. Count its attempt
   before the channel send, including lost/uncertain send/reply. Native transport
   independently enforces this literal first attempt. A checked16-byte success
   reply, fresh leaf guard with exact0400 and APR phase2/sequence2 are required
   before the next mutation. The adjacent W1C status halfword is never written.
5. Attempt exactly the same16-bit COMMAND store with value0402, counted before
   send. It adds only MSE while I/O/BME remain0 and INTx stays masked. Require
   checked reply, fresh exact0402 leaf guard and APR phase3/sequence3. All parent
   samples match phase1's qualified path/window/assignment. No third store can
   be attempted; no Device enable/MSI/reset/clock helper is used.
6. Request only owned MAP_BAR0. Require one handle, exact16-byte success reply,
   exact memory size40000, then map offset0/length40000 with literal `VM_READ`.
   Retain the handle/mapping even on a later error. Validate nonzero page-aligned
   user address, exact length, overflow-safe range and READ-only shape. MAP_BAR
   and VM_MAP do not read the aperture or change configuration; no post-APR3
   configuration mutation occurs before the load.
7. Check the shared deadline, consume the one-shot load intent, and emit one
   bounded allocation-free **intent** line. Native rechecks the shared deadline
   after logging. Only then call the isolated helper with one literal volatile
   `u32` load at mapped base+1428. There is no offset argument, poll or second
   aperture read. The emitted helper is one `movl 0x1428(%rdi),%eax; retq` plus
   alignment padding. Intent is not evidence that the hardware load returned.
8. Preserve raw data immediately, even if the post-load clock expires. FFFF or
   any bits beyond3 is an incomplete/refused observation, with no further
   traffic/read. Values0..3 are recorded literally; off/transitional values do
   not trigger a power-on operation. Require a final leaf0402 guard and fresh
   APR phase4/sequence4 before setting local `complete=true`.

All four APR requests use the actual provider codec/policy source, included as
a runtime-free module from PCID; there is no mirrored decoder or copied wire
policy. This avoids changing pcid's existing Cargo runtime defaults. Both
packages and that shared source path must remain together in a source freeze.
The normal generic unowned CONFIG_READ restriction and PPM1 protocol remain
unchanged. Parent ancestry is sampled from the enumerated roster and is not an
atomic pin or a claim about arbitrary newly hidden functions.

## Error retention and diagnostic boundaries

Observe is one-shot on every path, including success. Every early/partial/late
failure after quiet duplication holds the same process/session, lease, active/
quiet endpoints, returned memory, mappings and unexpected transferred aliases
until full reset. It never retries through a poisoned request stream, unmaps,
issues RELEASE, restores COMMAND0000 or exits after claiming the function.

Native receive reserves fallibly before reading so all received aliases can be
retained without another allocation. Console diagnostics use bounded stack
formatting. The final keeper uses a notification if available and otherwise an
infinite yield loop; notification-allocation failure cannot close the process.
No `.expect`/panic-based retention allocation is required. Existing original
observer code paths are not refactored into this fixture.

There is no final publication channel. Console reports stage, write/load
intent counts, partial raw sample and complete flag. It also records decoded
negative parent replies; merely retaining a reply is not accepting it. On error,
the last direct prep/parent/map prefix and last leaf config guard are reported
as separate bounded historical facts. A successful result's parent records
contain sample times, phase/nonce/sequence, status and raw first/last fields.
Provider APR reply publication failure latches only its observer; no failed
publication can authorize the fixture's next step.

## CPU/native evidence and first acceptance requirements

The successor provider has48 passing CPU tests (32 existing +16 receipt cases),
including same-client owner/resource refusal followed by restoration and no
further Host I/O; unrelated-client refusal remains local.

The fixture package has44 passing checks:16 unchanged original observer tests,
the same16 provider cases run through the shared source, and12 new wire/state
cases. The new tests invoke the actual Observer::route and request/reply codec
across all four phases, real captured parent/leaf bytes and the actual fixed
RPC encodings. They cover every RPC boundary with lost, late and extra-handle
replies; first/second store/readback boundaries; wrong parent/cold state; malformed
nonce/phase/sequence/length/reserved/timestamp replies; no phase1 map/write; exact
16-bit two-store/W1C behavior; unchanged owner retention; wrong mapping shape;
all0..3 statuses, unknown/FFFF raw status, one load/no retry; and budget expiration
before/after the load. The provider cases run in both suites; they are not
distinct cases twice. No CPU model establishes actual ACP clock responsiveness.

Native provider and fixture build for x86_64-unknown-none; strict fixture host/
native Clippy and formatting checks accompany the frozen source. The emitted
one-load helper and ELF metadata are archived in the successor review directory.
The initial parent-receipt freeze remains intact. Native135's accepted result
is limited to the observation above; no inactivity, full ACP driver, D3 or
physical S3 acceptance follows.
