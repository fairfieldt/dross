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
guard before writing. Transition polling has both10ms and4096-iteration bounds.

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
unmap, close or reclaim follows. On setup failure the process parks with its
handle table and mappings; native handle wrapper drops do not close sys handles.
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
Real legacy-DTB validation must be rerun with Root's
retained DTB via DROSS_PMGR_TEST_DTB; no other checkout's target was consumed.
The local Linux repository lacked the pinned067c objects, so no substitute DTB
was presented as the retained one. A64 binaries are linked; no CPU guest or M2
native execution is claimed. Root alone composes, reviews and executes the new
packet with existing Low readiness, watchdog and recovery capture. Hardware
qualification must separately record actual wake/RO observations and recovery;
there is still no drain, playback, capture, High or protection-timing proof.
