# Initial PCIe mapping boundary

This proposal owns J413 PCIe0 bus1 as one Wi-Fi/Bluetooth group, SID0 on
DART0. It uses existing SocDma, DMA_DOMAIN_CREATE and DMA_MAP operations. The
initial grant is one use per boot, bound to an exact Process allocation and
internal epoch1. It does not authorize a restart, unmap or reclaim.

The authorized m1n1/native boot chain is trusted to provide initial DMA
quiescence. This is an explicit initial-boot assumption, not an observation or
a runtime stop receipt. cf379 m1n1 kboot does not itself provide a complete
function/DART inventory or runtime drain proof. Physical45's inactive context
snapshot supplies the fixed geometry: page14, PA36, VA32,16 SIDs/clients and
one port. PARAMS are exactly 9ed83020/30110002/24200101/00100010. No counters,
BME0, PERST or all-zero enabled masks are treated as a later stop proof.
Sources and original observations: results/apple-m2/20261110-preflight/
wifi-dma-authority/{kernel-design-1,kernel-proposal-1} and
wifi-dart-native/native-1. Pinned register definitions are Linux fc0a0695
apple-dart.c, io-pgtable-dart.c, pcie-apple.c and pci_regs.h.

DT admission registers kernel custody without reading DART and masks
781/782/793..824. Generic BDF attachment/config ownership covers the entire
bus1; generic IRQ/MSI binding and raw DART mappings are denied. Profile6
exports only the six original cold-link windows, plus a separate restricted
SocDma capsule. Profile5/AWDO consumers are incompatible after registration.
The trusted six-window reporter still has full raw pages; its fixed code is
part of the TCB. Physical scope cannot enforce per-register restrictions.

CREATE checks fresh power/link/clock guards around every register operation,
all256 function slots, exact root/Wi-Fi/Bluetooth headers, conventional and
extended capabilities, all advertised SID enable/TCR/TTBR banks, protection,
fault and MSI/RID state before installing a new empty root. The only allowed
absent ID is guarded ffffffff. Zero, unknown IDs, unreadable extended space,
cycles/overlapping known capabilities, ARI forwarding, virtualization or
message-enabled state reject before publication. Every unused SID remains
TCR1/TTBR0; invalid RID low bits and stale invalid error residues are preserved.
The complete config inventory is rechecked byte-for-byte, not hashed.

MAP accepts only charged, unleased owned contiguous RAM. Offset/length/IOVA
are16KiB aligned; all physical bytes must fit PA36 and the42-bit PTE format.
IOVA0 and the complete MSI16KiB granule ffffc000..100000000 are excluded.
The fixed aperture is [4000,ffffc000), at most16MiB and256 maps. Metadata has
a fixed256KiB charge; table frames and Memory backing retain their own Charge.
All fallible reservation and retained records precede visibility. Root/leaf
installation followed by a bounded flush is table-install qualification;
there is no endpoint DMA or cache-coherency claim.

Kernel CREATE/MAP each start an intrinsic fixed2s budget. The ABI carries no
userspace cold-link epoch deadline. The caller can reject late syscall success
and park, but cannot claim no DART stores occurred after its earlier epoch.
No deadline is extended or supplied by an untrusted caller.

Close/death/fault closes a permanent lease bit, best-effort blocks the owned
SID only while fresh fixed guards admit I/O, and retains all possibly visible
maps/tables/charges until reset. A reentrant callback never spins on its own
Gate; post-unlock repair covers the tail race. Close is not a DMA-stop receipt.
Early events permanently refuse admission without DART reads. Even fault782
stays masked in this mapping-only proposal. Mandatory before any firmware/BME
integration: actual782 delivery/poison and late-ACK qualification, endpoint DMA
and cache synchronization, reserved MSI delivery, and a separately proved
runtime stop/restart/reclaim protocol. No USB/ASC halted predicate is reused.

CPU backends model returned read/store errors and actual source custody.
Synchronous native MMIO aborts or stalled loads are not converted into those
Results; they may prevent a normal return. No native high/sleep admission,
firmware, BME, MSI, endpoint IRQ, RF, GPIO, PMGR or codec write is added here.


The refusal diagnostic retains one fixed first-refusal record: stage, snapshot
number, rule and cached register/expected/mask/observed values. It separately
counts attempted stores at first refusal and total attempts including seal.
Native CREATE/MAP print one bounded line after the Engine lock is released.
There are no diagnostic register rereads or ISR log calls. Root primary and
secondary PCI status remain compared in full. An injected status-half change
during absent-RID probes still returns Busy before any DART store; this CPU
case is a hypothesis control and does not describe an observed hardware cause.
Actual48 supplied no kernel-scan register values. Side-by-side immutable365
source controls preserve exact reads/stores, acceptance and memory custody.

Diagnostic copying uses try_lock. A rejected owner never waits for another or
its own Engine Gate just to print. Contended evidence is Owner/Unavailable
with values=0; a normally returned CREATE failure still copies the exact
first-refusal record when its released Gate is available.


Actual49's first full config inventory captured secondary-status0 and the
repeat captured0x20000000 at root dword0x1c, with no DART store attempted.
PCI_SEC_STATUS is the upper half at0x1e and REC_MASTER_ABORT is0x2000. The
interval is observed; which configuration access caused the flag is inferred.

A fixed read-only256-ID discovery sweep now runs once before the initial
Snapshot in the same Access and original2s deadline. It allows a probe's own
sticky status to exist before either complete baseline manifest. Every existing
root-first raw manifest, mask, guard and comparison remains unchanged. No
status clear/ack or per-manifest priming is used; later status clears/toggles
must still produce exact raw mismatch evidence before any later reassertion.
There are no new grants, selectors, firmware/BME/MSI/RID or power writes.
The next isolated fault proposal reserves PCIe sources in the preallocated AIC
binding table and arms782 only after full CREATE qualification and a final
safe-MMIO check. DT-only registration has no DART read. An early event seals
without MMIO. AIC poison and ACK identity/epoch checks share BINDINGS ordering;
generic/raw acquisition/unmask of reserved sources is denied. Internal793
binding remains masked-only with no grant or activation method in this profile.

All BINDINGS critical sections save/mask IRQ+FIQ and restore exact caller DAIF
after unlock, preventing same-CPU preemption into the shared Gate. Legacy
notification/ACK/drop ordering is preserved; per-binding tickets reject stale
handles. This is source/typecheck and host-model qualification, not native
DAIF/timer-overlap or worst-case latency evidence.

A distinct IRQ-save short commit Gate serializes each normal DART control
store against first fault capture and containment. Its ordinary body has six
fixed guard loads and one store; no allocation, Process lookup, table scan,
logging, flush or Engine lock. The successful fault body has at most142 fixed
MMIO loads and two containment stores, plus AIC masking and counter timestamps.
Those are source operation bounds, not bounds on native MMIO/lock latency.
IRQ poison linearizes under BINDINGS, then DART poison under the short Gate.
A store already inside the short Gate may finish before containment; no normal
root/enable store can follow the DART poison point. Partial PTE writes may still
finish with their table/backing already retained. No DMA-stop receipt is issued.

The permanent first record has event/sample/completion timestamps and a valid
prefix mask for10 raw error/stream/FAR/SID0/protection/TLB words. It is not an
atomic hardware image and does not claim the first physical fault in time.
Off-clock or early events retain explicit unavailable evidence. ERROR is never
acknowledged/cleared; repeated closed-epoch callbacks do no extra I/O. A returned
model read/store error is distinct from a synchronous native abort/stalled load.

Owner close/death first tombstones its exact lease, masks/poisons the scope and
attempts guarded SID0 disable without waiting for the Engine Gate. Reentrant
callbacks and the post-unlock repair preserve custody. Once any control store
may have been attempted, loss attempts containment even before782 arm. Every
possibly visible table, backing Arc and Charge remains retained until reset.
Existing Engine refusal counters describe Engine attempts; the dedicated fault
controller's containment attempts are separate and are not included there.

Mandatory future gates remain actual782 delivery/poison and native critical
latency, owner notification/public guarded data binding, payload cache/DMA and
MSI793 endpoint exercises, and a separately proven stop/restart/reclaim protocol.
No firmware/BME/MSI/RID, data-IRQ unmask, RF or power/reset write is added.

First-event timestamps and each successfully read word/prefix bit are written
into the preallocated state before the next MMIO operation. Partial/in-progress
evidence is explicit. A native abort or stalled load may still prevent normal
completion/export, and no persistence across reset is promised. The separate
pending-error clear bitmap is not read; stream identity comes from legacy ERR.

## Native cold deny-only transaction

`ColdDenyOnlyV1` is separate from MAP-capable View. The exact `PcieColdDeny`
factory enters syscall122 through its own Process/resource/slot-bound
controller and the same one-use Group as legacy CREATE/MAP. No operation
converts it into a Domain or grants endpoint/RAM/reset/radio authority.
The explicit prepared-link command calls it immediately after the same user
Engine's chip identification, with the unchanged original <=2s deadline;
legacy CREATE/MAP and hardware50 acceptance remain separate.
See [COLD_NATIVE.md](COLD_NATIVE.md) for the ABI, lifetime, cached evidence,
static-init route, factory-only negative probe and physical limits.

Only the exact J413 profile (16 SIDs, one port) is supported. Complete inherited
configuration, power/routing, geometry, protection, error-mask, inactive TCR1 /
invalid TTBR0 and disabled-stream guards precede mutation. Foreign roots,
enables, bypass/remap contexts and other profiles refuse. Metadata and baseline
custody precede the first attempted store and remain retained on failure/drop.
There is no root allocation: the source defines blocked-domain isolation by
TCR0, with translation, bypass and remap bits all clear. An empty translated root
would implement a different policy and is unnecessary here. TTBRs stay invalid;
zero table/mapping counts are required, and MAP refuses DenyOnly.

The closed write whitelist consists of TCR0 at 0x1000..0x103c, FLUSH_SID commands
0x100..0x10f at0x80 and enable-mask0xffff at0xc00. Each SID receives TCR0,
readback and a bounded flush before any stream is enabled. A complete blocked
snapshot precedes the all-stream enable/readback, then every SID is flushed
again and a complete final snapshot verifies all16 TCR0/TTBR0 and enable bits.
No arbitrary address/value or caller-selected stream exists. Each store repeats
power/config/protection/error guards. Every read/poll uses the original absolute
deadline, accepted only if future and within LIMIT_NS at entry; it is never
rebased. Polling also has a fixed1024-iteration bound if the clock stops.

Closure is deliberately store-free: neither a successful nor an uncertain cold
operation ever writes a translating/bypass/remap TCR, root or leaf. After
DenyOnly, software close/fault preserves enabled blocked streams. Before full
qualification, errors permanently seal without claiming deny was established.
No stream-disable-only guarantee, reclaim, retry, reset or physical-stop receipt
is issued. Exact-owner loss, external fault and clock regression/expiry close
the lease permanently; retained charges are never released. The old SID0 fault
controller is not reused or widened for this transaction.

Source qualification: Aurora commit fc0a069587a6588426d9d9a87b6ad45389ef629d,
`drivers/iommu/apple-dart.c`, Git blob c34aa47b9833f9f363922615b2ed89ccf431628c,
SHA256 7e5a1267c7866c9f064fb83a91189b30f78bf9213c8b329246ad549317b491d6.
The raw URL and GitHub contents API returned identical bytes. In these fetched
bytes the relevant symbols are at lines237..248 (TCR/TTBR bits),841..851
(disable DMA),2352..2384 (reset initialization),3175..3204 (blocked domain),
5580..5605 (T8110 disabled TCR0). These offsets differ from the handoff's line
numbers. Evidence/provenance is archived in
results/apple-m2/20261110-preflight/wifi-cold-deny-only/.

CPU models qualify register semantics and retained software custody only.
Physical upstream/reset coverage and every possible requester path remain
unproved. Source code does not authorize hardware execution. A future executor
needs independent physical topology/coverage qualification and a serialized
all-stream fault boundary; this patch supplies neither physical approval nor a
enabled native hardware entry. The closed native bridge below adds source
coupling without opting native callers in.

## Closed native cold bridge

See [COLD_NATIVE.md](COLD_NATIVE.md). The dedicated all-stream commit/closure
controller and native backend hooks are now compiled, with current-process,
unchanged deadline and permanent exclusive-registry checks. Native admission
still returns NotSupported before the shared owner CAS. There is no new ABI,
capability, MAP object, RW BAR grant, fault arm, or Broadcom register operation.
