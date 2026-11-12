# Native muted ADMAC qualification path

This implementation prepares Root's hardware qualification. No hardware was
accessed during development. No protected-high, codec, I2C, MCA, NCO, ADMAC
queue/start/map/capture/reclaim operation is added by the private muted path.
Asahi I/V,1850mB gain/ordering and the independent cutoff requirement remain.
Silence or zero data is not safety proof.

## Ownership and composition

The existing kernel remains the sole DART writer. `apple-pmgr` remains the sole
PMGR writer, including the new SIO_ADMA word. No generic public domain selector
or application endpoint is added. The v2 shared inventory adds SPI_P208,
AUDIO_P218 and SIO_ADMA2a8 with exact legacy parents; old I2C/PCIe/GPIO selectors
and authority stay unchanged. Kernel inventory validation must succeed before
the single page grant. Kernel and PMGR must be rebuilt together for v2.

A claimed deny handle cannot move to another process or slot. On a fresh boot,
route the initial unclaimed descriptor to PMGR instead of launching the old
deny-probe. PMGR performs the already accepted bounded deny transaction itself,
claims that exact slot permanently, and does no further kernel ADVANCE after
DenyRetained. The kernel retains its mappings, IRQ containment, fault latch,
owner tombstone and translation roots. QUERY remains the existing cached
snapshot: it supplies exact process/slot/epoch/closure status, not freshness.
There is no kernel ABI change or weakening of the original ADMAC-off guard.

Optional private init routes (adapt names to Root's existing packet):

```text
channel admac-muted
native apple-pmgr @hardware/apple-pmgr=hardware @audio-power=audio @power-observe=observe @!hardware/apple-sio-admac-deny=deny @hardware/apple-audio-transport-ro=transport @admac-muted=muted %cpu=0
# Existing pinctrl/cutoff Low readiness and independent watchdog recovery first.
# Do not also launch another PMGR writer or the old deny-probe.
native apple-admac-muted-probe @admac-muted=owner %cpu=0
```

Keep the existing PMGR readiness endpoint if Root's Low sequence waits on it.
PMGR publishes normal readiness and serves existing clients before the new
request; it lazily consumes the deny/RO capsules on that request. This avoids a
Low/pinctrl/PMGR startup cycle. The new probe parks after success or failure;
use `native`, not exit-waiting `native-check`. PMGR never exits on a muted
initialization error. Keep apps isolated from both private endpoints and all
hardware descriptors. The source route is the authentication boundary; a Rust
constructor or public bool is not hardware evidence.

## Request, phases and guards

One32-byte AMW1 request binds nonzero boot epoch, single-use private session and
absolute deadline no more than100ms away. There are no attached capabilities,
resource operands or caller-selected addresses. The service consumes every
attempt, including malformed requests. A peer-closure/readable subscription
refuses disconnects or extra queued messages at the final native guard before
the actual store. Request setup/descriptor reads and deny execution use that
same caller deadline; a late setup cannot proceed to wake.

The same policy core used in model tests executes inside the serialized shared
PMGR loop. It checks the active parent closure in order. Since the accepted
deny preimage already requires those parents active, a changed parent fails;
this stage does not introduce parent-recovery writes. The only new power store
is SIO_ADMA force-on state15, with auto-gating disabled, W1C history flags not
acknowledged and other controls preserved. The actual writer repeats the fresh
guard before writing, then checks the effective10ms wake deadline again after
that audit immediately before MMIO. Transition polling has both10ms and4096-iteration bounds.

Fresh guard code is shared by native execution and host fault fixtures. Before
and after every DART word it freshly rereads the eight parent/power words,
ADMAC leaf and AP88, checks Low/output/unlocked and exact inherited parent
words, and compares the two guards. It loads the actual54-word RO image using
the production whitelist/volatile boundary. Before and after the entire capture
it checks kernel owner status and peer closure. A cached query with good SID2
but changed live TCR2 is explicitly tested to fail. All53 nonleaf words remain
bound to the accepted post-deny image; Waking and PoweredReadOnly separately
handle leaf state. Every raw load checks the monotonic caller deadline before
and after. Native synchronous bus aborts/stalls remain outside userspace's
ability to catch or bound; Root's independent watchdog/recovery remains needed.

The only ADMAC reads beyond these guards are SRAM sizes94/98. FIFO ports,
report/descriptor consumption, reset, interrupt acknowledgement, queue controls
and start/stop registers are absent. Parent gating/reset and AP88 High remain
excluded by retained trusted owner policy. Observations are sequential rather
than atomic; timestamps do not prevent an unobserved concurrent TCB write.
The serialized PMGR writer and isolated pinctrl/kernel owners are the baseline,
not an adversarial-owner attestation scheme.

All errors are terminal for this private request. A potentially effective store
sets the attempted latch before entry, even if the final guard or write fails.
The shared engine then poisons further writes. No retry, rollback, off/reset,
unmap, close or reclaim follows. On setup failure the private attempt is consumed, all PMGR mutations are
poisoned, and a failure reply is attempted. The same bounded event loop continues
servicing Audio/Wifi/Observe read/error replies. Private endpoints, handle table
and mappings remain retained; native handle wrapper drops do not close sys handles.
The kernel still observes later process death/slot loss and retains denial.

## Snapshot and source binding

The560-byte reply carries boot/session/deny epoch/deadline, completion time,
build-source ID, typed outcome/fault, conservative store latch, two raw sizes,
and the first/final fresh54-word images with capture times/sequence/phase.
The native probe validates the private reply shape/source/time binding and logs
all54 before/after pairs. Those are diagnostics from the trusted native owner;
they supply no public readiness/High authority or DMA drain/fault-visibility
proof. The requester retains its endpoint even after timeout or invalid reply.

The build-source ID is the full20-byte Git HEAD plus AMW1 revision padding,
compiled into both PMGR and probe. The kernel owner is bound by the exact
claimed resource/slot/process and boot/deny epoch; it does not attest its Git
hash. Root must pack kernel/PMGR/probe from the same clean committed source,
record their actual hashes plus DTB/private snapshot/log inputs and compare the
source ID. This is explicit deployment source binding, not timestamp or kernel
source attestation. Rebuild after integration so the ID names Root's final tree.

Acceptance was read at primary `results/apple-m2/20261110-preflight/audio/
deny-native-2/acceptance.json`: source feaf0aa1,54 words, only14/21/24 changed,
AP88 Low, ADMAC off and phase11/error0. This is the prerequisite, not acceptance
of the new wake. Sources also include the existing transport-ro register plan,
[m1n1 ADMAC cf37927d](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/admac.py),
[Linux ADMAC067c](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/dma/apple-admac.c),
and the shared PMGR masks/inventory already pinned in README.md.

## CPU qualification and Root handoff

Use a task-owned target directory with:

```text
cargo test --manifest-path dross/Cargo.toml -p apple-pmgr --no-default-features --target-dir target/admac-native
cargo test --manifest-path dross/Cargo.toml -p admac-muted-plan -p apple-sio-admac-deny-probe --target-dir target/admac-native
cargo test --manifest-path dross/Cargo.toml -p apple-audio-transport-ro --lib --target-dir target/admac-native -- --skip actual_retained_boot_dtb_admits_only_exact_fixed_pages
cargo build --manifest-path dross/Cargo.toml -p apple-pmgr --target aarch64-unknown-none --target-dir target/admac-native
```

Tests exercise production fresh guards, shared engine/write adapter, ambiguous
store failure, peer closure at the final guard, exact kernel metadata, each
raw word, every guard-operation failure/late/reversed clock, finite polling and
packet bindings. The kernel validator's synthetic negative DTBs exercise the
new12-node inventory. The transport fixture-dependent lib/grant tests also require AUDIO_TRANSPORT_DTB.
The retained J413 DTB was manually copied from Root's canonical cache into the
task's cache and checked against SHA256
`b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577`.
DROSS_PMGR_TEST_DTB and AUDIO_TRANSPORT_DTB qualification pass, including the
actual kernel grant bridge/negative mutations. No script reads Root's target.

The actual4CPU A64 HVF guest runs the same shared writer and private session
code. Its final-audit fixture crosses only the10ms wake deadline and observes
zero stores. It also runs actual NativeBackend missing-transport and bounded
empty-descriptor timeout initialization failures, verifies retained channel
capabilities, receives failure replies, and repeatedly exercises live
Audio/Wifi/Observe read/error replies with zero additional stores. Host mutation
controls reject removal of the final deadline check and failure poisoning.
The guest uses only synthetic registers and ordinary RAM; it supplies no M2
power-transition evidence. Build its kernel with the repository-prescribed
`aarch64-unknown-none-softfloat` target and `audit-test`, and pack only init,
pmgr-cpu-check and init.conf. Root alone reviews and executes the physical packet.
Hardware qualification remains held pending the narrow source recheck; no drain,
playback, capture, High or protection-timing proof is claimed.

## Bounded private failure diagnostics

Root's `admac-muted-native-1` logs at packet58b359ad/runtime aaecbdc8 show
`store=false fault=6` at2736036us, after Low117 passed. The PMGR runtime files
match2f13733d. That response alone does not identify whether the Guard fault
came from Native::open/deny setup, cached status validation, a fresh hardware
guard, or the policy core. It establishes no ADMAC power-store attempt and no
wake acceptance; it does not establish that the kernel deny made no stores.
No predicate is relaxed in this successor.

The existing560-byte snapshot is wrapped in a fixed152-byte AMD1 trailer
(total712 bytes), delivered on the same private endpoint. PMGR and the probe
must be rebuilt together. The original deadline/source/session/epoch checks
and snapshot predicates remain; an old or malformed envelope is rejected.
The trailer contains a typed failure site, policy step, availability bits,
returned syscall/cache-query errors (logged as signed ABI status values),
cached kernel deny epoch/phase/error,
irq_seen/irq_at/irq_duplicate/irq_source/attempted_store, attempted ADVANCE count
and last returned phase, and an optional first mismatched54-word index with
reference/raw values. `word_index` in the log is zero-based; -1 means absent.
Raw values are present only when `raw_available` is true. Availability is
explicit; unavailable kernel fields are not printed as a successful zero state.
The cached fields are correlation/diagnostics, never fresh hardware attestation.

Sites distinguish capsule/descriptor/metadata/RO admission, CLAIM and exact
slot info, ADVANCE/query/audit, arm admission, peer/clock/status guards, header
loads/comparisons, leaf guard, DART load, changed pre/post header, fresh audit,
store preparation and SRAM load. For a fault returned by the kernel ADVANCE,
the last returned phase and attempt count identify progress; the kernel's
cached error and IRQ fields provide its reason where available. Policy steps
1..13 distinguish admission, first guard, parents, leaf, final guard, store,
poll pre/read/post, size pre/read/post and completion.

The tracer reuses observations already made by the original path. Only a
failed deny setup with a successfully claimed exact slot/epoch may attempt
one additional cached QUERY, and only while the original caller deadline is
open and no snapshot is already available. Failed QUERY is never retried.
CLAIM/ADVANCE/guards/stores are never retried. No userspace diagnostic DART/ADMAC read plan, power action, map, High or
codec/DMA operation is introduced. The optional cached QUERY still runs the
kernel's existing masked-IRQ observation. Trace updates
are fixed-size memory writes. At most two diagnostic log lines are emitted by
the probe after receipt, outside the guarded transaction. Failure still consumes
the attempt, retains custody, poisons writes, and preserves observer servicing.

CPU checks exercise the production factored deny loop, exact syscall-failure
sites, cached kernel fault/IRQ preservation, unavailable/failed/expired cached
queries, no retries, first raw mismatch locations, fixed codec bounds and
private-envelope rejection. The existing full failure-prefix, closure and
wake-deadline tests remain. Next physical execution belongs to Root after
source review; the original physical Guard failure remains unlocalized until
such a diagnostic capture is available.
