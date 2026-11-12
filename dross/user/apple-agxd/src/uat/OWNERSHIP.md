# G14/13.5 UAT ownership contract

This is an internal API for the trusted AGX owner. No physical address, private
DMA handle, UAT root, firmware pointer, or retirement proof is accepted from an
application. The service translates its authenticated client IDs into these
opaque `VmId`, `BackingId`, and `MappingId` values. A caller must duplicate the
ordinary Memory handle before returning it to an application; the owner keeps
its original handle and all private chunk custody.

The implementation is limited to the already authenticated T8112/G14G firmware
13.5 capsule. Static bootstrap `Buffer`s and the qualified first compute VM1
remain available. Their backing and page-table allocations stay pinned through
the existing reset epoch. New application VMs use separate roots and BO custody.

## Source contract

Primary source revision: Aurora
`fc0a069587a6588426d9d9a87b6ad45389ef629d`.

- [file.rs:633-770](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/file.rs#L633):
  application VM window, minimum 512 MiB before inward 32 KiB alignment, split
  owner allocators, and the zeroed dummy at `0x7fffff8000`.
- [file.rs:1020-1087](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/file.rs#L1020):
  application window exclusion; exact GPU Shared read, write, and read/write
  permissions; single-page repetition and BO offset bounds.
- [pgtable.rs:983-1108](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/pgtable.rs#L983):
  empty-range admission, physical-preserving reprotection, and leaf removal.
- [mmu.rs:1732-1911](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L1732):
  cached firmware teardown, context-switch flush guarantee, stable-slot race,
  global flush slot 64, and the required invalidate/flush/remove sequence.
- [mmu.rs:2348-2385](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L2348):
  handoff flush address/size/state fields and states 0, 1, 2.
- [mmu.rs:3730-3817](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/mmu.rs#L3730):
  owned user slots 1 through 63, lower root tagged with slot ASID, G14 upper word
  zero, publication followed by translation invalidation.
- [gpu.rs:1503-1515](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/asahi/gpu.rs#L1503):
  firmware timestamp aliases in `ffffffae10000000..ffffffae14000000` with
  firmware Shared read/write permissions.

Parent/leaf encodings remain in the separately source-qualified `apple-agx`
library. New parent descriptors are `physical | 3`; no inferred access flag is
added. Inherited root entries 0 and 1 remain byte exact. New VM publication
compares all eight upper words and all 128 TTBAT words with the owner ledger.
Unexpected descriptor bits are a refusal, with a bounded WB root2 diagnostic
outside the AP lock. They do not become new ownership authority.

## Allocation and binding

`VmConfig::new(start, end)` validates the source user range and reserved window.
`create_vm_owned` records its actual reserved slot before any private allocation,
then allocates a fresh private lower root and dummy page. A failure returns
`VmCreateFailure { error, vm: Some(id) }` once that slot exists; `None` means
admission failed before retained VM state. The legacy `create_vm` wrapper keeps
its simpler error result for reset-bounded probes. `publish_vm`
binds one empty slot under the bounded AP handoff lock. Every later root update
checks the complete ledger. A retired slot receives a new incarnation and an
entirely new root; an old `VmId` never names its replacement.

`import_bo(bo::Buffer)` transfers the full composed backing into UAT custody.
Pre-import failure returns the original backing in `ImportFailure`. Every
16 KiB physical span must cover the ordinary Memory object exactly, without
holes, overlap, overflow, or out-of-range physical pages. The implementation
keeps the private chunk handles internal and exposes the ordinary composition.
New aliases mark possible visibility monotonically before any parent or leaf
publication; a second alias does not reset that mark.

`map_bo` maps a BO slice at an application VA using `GpuAccess`. The complete
scatter/repeated-page plan and empty target are checked before publication.
New child tables are initialized, cleaned, and ordered before a parent names
them. All children exist before the first data leaf. Leaf publication precedes
the fixed privileged global GPU translation invalidation. No map replaces a
nonzero leaf, and no reserved zero page is used as an allocator.

`allocate_owner(vm, bytes, alignment, role)` uses the VM's driver window:

| Role | UAT access | UAT attribute | Window |
| --- | --- | --- | --- |
| `GpuShared` | GPU read/write | Shared2 | first half |
| `GpuFirmwareCached` | GPU and firmware read/write | Cached | second half |

Alignment is a power of two of at least 32 KiB. BO physical pages remain 16 KiB;
32 KiB TVB alignment is a virtual allocation rule. Each allocation leaves a
16 KiB unmapped guard, and alignment can introduce additional unused space.
Owner and timestamp VA extents return to a checked same-realm/arena pool only
after complete leaf removal and translation invalidation. Adjacent free extents
coalesce; a stale reservation generation cannot free a newly reused address.
Allocation or publication failures retain their reservations instead of guessing
that they can be reused.

`allocate_firmware_owner` returns composed `OwnerBuffer`s from context0's
existing upper arenas:

| Role | UAT access | UAT attribute |
| --- | --- | --- |
| `FirmwarePrivate` | firmware read/write | Cached |
| `FirmwareShared` | firmware read/write | Shared2 |
| `FirmwareGpuReadOnly` | firmware read/write, GPU read | Cached |

These dynamic command/microsequence/metadata buffers use the same custody and
retirement ledger as BOs. Their ordinary CPU views are Normal WB. UAT Shared2
does not request a CPU noncacheable alias. `map_timestamp` maps a checked BO
slice only into the fixed timestamp arena, with firmware Shared read/write
permissions. There is no general upper-VA or raw-physical mapping API.

## Submission and retirement

Acquire `UseLease` for the entire VM before possible queue exposure. An arbitrary
shader may dereference any bound VA, so attachments alone are insufficient to
protect a map from removal. Acquire `OwnerUseLease` for every referenced dynamic
metadata or timestamp `MappingId` before exposure. Dropping either token does
nothing. Only the trusted native completion path may call `owner_complete_use`
or `owner_complete_metadata_use`, after checking real event/stamp completion and
retiring all containing firmware references. A client boolean is not a proof.

`begin_unmap` accepts an application range and can split normal or repeated-page
bindings across composed physical spans. `begin_owner_unmap` retires one typed
owner or timestamp alias. Starting a ticket blocks new use of its realm before
waiting for existing leases. Context0 metadata/timestamp retirement conservatively
waits for all application VM uses. Other VMs can continue during a lower VM's
retirement. No AP lock or `RefCell<Uat>` borrow may be held while the caller
services RTKit or waits for firmware.

`advance_unmap` performs bounded steps:

1. Wait for all relevant actual-completion leases.
2. Check every target nonzero leaf against the recorded physical address and
   permissions. Empty subtrees are skipped; foreign words are preserved.
3. For Cached mappings, reprotect the same physical leaves as Shared, publish,
   and invalidate translations. This invalidate is explicit even though the
   pinned source's reprotection helper omits the invalidate required by its
   teardown comment.
4. For a bound lower VM, inspect the exact ledger under the AP lock. The flush
   can be elided only when firmware has already switched away from this stable
   slot. For context0 Cached mappings, always use global flush slot 64.
5. Arm the exact handoff range with state 1 and return
   `NeedsFirmwareFlush(FlushRequest)`. The owner sends its exact 20-byte packet,
   records the actual ring target with `firmware_flush_queued`, then supplies
   real consumer samples to `observe_firmware_flush_consumer`.
6. Require both matching ring consumption and the exact handoff address, size,
   and state 2. Only then acknowledge state 0. Ranges over 65,535 pages are split
   into complete requests; a 1 GiB range is 65,535 pages plus one page.
7. Remove only the exact owned leaves, publish, and invalidate again. Commit the
   split alias ledger only after this succeeds.

The initial FWCtl transport is serialized through target observation and handoff
acknowledgment. It must not queue a later flush before observing the current
request's exact consumer target; otherwise conservative equality checks can miss
that target and require recovery rather than inventing a wrap-progress proof.

Shared GPU/firmware mappings skip the firmware data-cache flush, while still
requiring leases, leaf removal, and translation invalidation. Firmware data-cache
flush, CPU cache maintenance, and GPU translation invalidation are separate
operations; none substitutes for the others.

`release_backing` refuses any remaining or uncertain alias. After proven removal
of every alias it releases the owner CPU view and invokes the existing explicit
private-pin reclaim protocol. A partial reclaim retains its proof and remaining
handles for retry. Ordinary Memory references held by clients remain subject to
the kernel's ordinary frame lifetime rules.

Before `retire_vm`, the Backend must invalidate every GPU context referencing
that VM and retire its persistent resources. `retire_vm` refuses remaining lower
maps, uses, transactions, and the firmware's current ASC slot. It clears only
its own TTBAT pair and invalidates under the AP lock.
Owned page tables/dummy pages remain pinned even after a successful close; this
implementation does not yet recycle their physical backing.

## Failure and integration limits

The owner supplies a common deadline around transport progress. Timeout or
uncertain enqueue calls `quarantine_unmap`; it must not clear a handoff record,
pretend a ring was consumed, cancel a use, or reclaim backing. Partial PTE/clean/
TLBI failures quarantine their realm and all implicated backing. An uncertain
root publication blocks further root mutations. Drop never implies stop, drain,
flush, quiescence, or reclaim. Full reset remains the recovery boundary.

New context0 metadata retirement requires the explicit metadata-use lease;
existing bootstrap buffers and the legacy proof VM do not acquire these leases
automatically. The initial owner backend must serialize them and stop issuing
legacy proof jobs before using the application lifetime API.

The pinned `workqueue.rs:673-685` explicitly retains persistent QueueInfo until
its GPU context is invalidated, even when all work has completed. Queue info and
its containing notifier/context resources need persistent metadata leases until
that source-qualified invalidation or reset. The last command stamp or an empty
queue is not enough to release those resources.

Private table/dummy pages remain pinned after VM close. VA holes and BO backing
can be reused after successful retirement, while private table-page reclamation
is still a resource-growth limit that the backend must account for.
Software rows recycle only after their actual terminal state: released backing,
empty unleased binding with no reservation or pending retirement reference,
completed retirement, or fully retired VM with a fresh replacement generation.
Live, uncertain, leased, or flushing rows remain retained. Replacing a software
VM row never frees its private root/table/dummy backing.
Per-client memory accounting, service IDs/rights, batching, fence scheduling,
reference graphs, and recovery policy belong to the owner Backend.

The authenticated capsule must supply `cpu-data-cache-line-min`, the minimum
CTR.DminLine byte size across all admitted CPUs. UAT validates a power of two
from 4 through 4096 that does not exceed the creating CPU's local value. The
4 KiB ceiling keeps align-down maintenance operands inside each CPU view. All
clean loops retain that system minimum, so heterogeneous migration cannot skip
cache lines. Missing metadata fails initialization; there is no local fallback.
This follows the system-minimum rule in pinned `pgtable.rs:54-69` and adds no
CPU NC aliases.

Offline qualification and source hashes are recorded in
`results/apple-m2/20261110-preflight/agx-uat-ownership/` in the primary checkout.
Those tests do not claim native execution, firmware flush acceptance, cross-VM
isolation, or full-driver fault recovery.

## Desired application bind sets

The Backend authenticates its complete desired set into `DesiredBind` values
using retained per-client BO resources. `prepare_bind_set(vm, desired)` validates
every requested slice/window/access/overlap and every installed application leaf
before returning an owned `BindSet`. No table, root, ticket, lease, or backing is
changed. The ticket retains the complete target, current mapping snapshot, and
VM mapping revision.

`preserved()` contains exact unchanged fragments and their original MappingIds.
An old mapping can therefore retain its head/tail after a partial unbind.
Physical address, permissions, BO identity, and page-repeat semantics determine
which pages can remain. `removals()` coalesces exact changed ranges; `additions()`
contains sliced desired requests with corrected BO offsets. Repeated-page
requests keep a constant offset in every added slice.

The Backend holds its global serial-operation gate and retained resources across
the following transaction. CPU synchronization and replies can progress, while
other device mutations and submission publication remain excluded:

1. Call `validate_bind_set(&plan)` immediately before the first mutation. It
   checks the VM is idle, the captured revision and complete installed ledger
   still match, the exact tracked PTEs match, and no untracked nonzero application
   leaf exists. A foreign word is preserved and refused.
2. Drive only the planned removal ranges through `begin_unmap` and the existing
   staged `advance_unmap` protocol, retaining each actual completion receipt.
3. Apply only the planned additions with `map_bo`. Each call rechecks its BO
   slice and empty target before publication. Unchanged MappingIds remain.
4. Call `verify_bind_set(&plan)` before returning public completion. It proves
   the entire requested application target and absence of extra application
   leaves, not just the last changed region.

The first validation intentionally becomes stale after the owner's own first
successful mutation; it is not called again between stages. The final verifier
checks the full target instead. Mapping revisions are monotonic and refuse
overflow before a new map/unmap admission. A partial failure retains the ticket
and all implicated resources as Unknown; it does not roll back already executed
hardware mutations or pretend the old set is still installed.

The parent independently qualified the pre-batch `988d4d8c` core on hallow in
`results/apple-m2/20261110-preflight/agx-client-vm-native-2/`: two distinct composed
BOs at equal VAs, timestamp alias custody, ordinary client-view lifetime after
private-pin release, actual slot64 FWCtl consumption plus handoff state2 and final
removal, VM retirement, and the operation-vote transition. That was an idle
mapping/retirement probe with no GPU job; it does not establish shader or cross-VM
isolation, and it does not qualify this subsequent batch API on hardware.

## Bounded software history

Opaque token types and the nonwrapping monotonic nonce remain unchanged. A reused
row receives a fresh token; an old token cannot name its replacement. Backing
release and retirement completion each keep 256 fixed recent positive receipts.
Retries covered by a receipt return the already-proven terminal result without
touching the replacement row or hardware. Repeating a receipt does not evict
another receipt. A missing or evicted token returns `NotFound`; absence is never
inferred to mean success. An older terminal row that has not been replaced can
still answer its own terminal result. The Backend retains its public completion
state instead of treating these bounded receipts as an unlimited service history.

`ledger_counts()` reports internal row/active counts and the fixed receipt
capacity for native repeated-frame qualification. Healthy row storage follows
peak concurrent live/retained state, rather than the number of completed jobs.
Failed or uncertain state is deliberately not bounded by forced reclamation: the
driver must stop admission or reset before its resource limit is exhausted.

`backing_bytes` conservatively sums all unreleased/partial/uncertain registered
dynamic backing plus declared orphan request sizes. `owner_backing_bytes` is its
owner-only subset, including owner allocation orphans; it is not an additional
allocation to add again. Orphan count/bytes are explicit. `Uat::owned_bytes()`
continues to describe legacy static graph/data and owned table/dummy blocks.
These counters never authorize reclaim. They describe tracked private custody;
borrowed firmware reservations, externally retained allocation failures, and RAM
kept only by ordinary client Memory references are separate categories.

Offline stress includes 4,096 BO release/import cycles at one backing row and
1,024 actual RAM-table edits with injected maintenance at one binding, retirement,
and VA extent row. It checks recent retry, eviction, stale tokens, active and
uncertain exclusions, partial reclaim retry, fresh VM generations, and preserved
private table/dummy pages. This is software/ordering qualification; actual native
repeated-frame allocation and hardware completion remain a separate gate.

## Retained allocation ceiling

`NativeMemory::allocate` limits its complete append-only custody to 64 MiB per
UAT owner/reset epoch. This includes bootstrap buffers, all table/dummy pages,
and acquired blocks whose validation or CPU mapping failed. The check uses
rounded allocation bytes and checked addition before metadata reservation or DMA
allocation. Failed acquisition consumes no budget. VM retirement and software
row recycling never refund it. The existing 1 GiB kernel scope cap and BO quota
remain independent enforcement layers.

This fixed policy contains the growth of unreclaimed tables before they consume
the entire shared private pool. The supplied native lifecycle baseline retains
1,541 tables and about 28.5 MB in this allocator; 64 MiB allows headroom above
that baseline and leaves most of the Backend's 256 MiB owner headroom available
for dynamic work. It is a resource limit, not a measured long-session capacity
or performance improvement. Exhaustion returns `NoMemory`; an operation already
partially published follows its existing quarantine/custody path. Existing
mappings, leases, roots and pins remain untouched. Admission can exhaust before
the byte ceiling if uncertain realms occupy all slots.

This does not make arbitrary-length sessions sustainable. Safe physical-table
reuse still needs exact table-walker/firmware retirement proof, in addition to
per-realm context invalidation and the current ASC-slot refusal. Whole-owner
stop must also retire RTKit/ASC, the firmware graph, PPL/handoff and all UAT
references before reclaim. None is inferred from empty dynamic ledgers. An
explicit terminal retained-custody reset remains distinct from sleep or owner
stop and must never resume ordinary service after destructive preparation.
Desktop power admission and init's early AGX shutdown refusal are unchanged.
CPU boundary/failure qualification and remaining hardware gates are recorded in
`results/apple-m2/20261110-preflight/agx-lifecycle-next/`.
