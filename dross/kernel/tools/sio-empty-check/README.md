# Retain-only SIO empty-domain proposal

The original policy milestone requested after native63 remains inert:
`kernel/src/platform/aarch64/sio_empty_policy.rs` is included only by this
standalone check crate. ABI118, bootstrap grants, PMGR, pinctrl and native clients
are unchanged. The kernel-private RAM-only RootPin skeleton described below is
separate from that model; it has no native caller or MMIO/publication adapter.
`Audit`, `PinRecord` and `Intent` remain modeled data, not witnesses or authority.
The standalone model retains scalar records; only the separate kernel fixture
allocates and pins real kernel RAM.

Native63 accepted muted power/RO observations only. Native59's Guard refusal
has an unknown cause; it was not demonstrated fixed. Neither receipt proves
DMA inactivity, drain, fault delivery, transport, playback or permission for
High. Evidence and failures remain under
`results/apple-m2/20261110-preflight/audio/`; current source/CPU qualification is
`sio-empty-next-260069705d/`. The previous diagnostic packet was retired after Root confirmed consumed-input
cleanup; its manifest and all logs remain in primary evidence.

## Actual register families

The pinned [Linux driver](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/iommu/apple-dart.c),
[T8103 DTS](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8103.dtsi)
and [T8112 DTS](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi)
identify **different SIO IP at the same physical address** `0x235004000`.
The retained J413 DTB requires `apple,t8110-dart`; it is not a T8103 register
profile. This conclusion comes from the SIO node, not the PCIe implementation.
The pinned [m1n1 old](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/dart8020.py)
and [new](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/dart8110.py)
register descriptions independently agree.

| Field | T8103 SIO | T8112/J413 SIO, T8110 IP |
| --- | --- | --- |
| SID2 TCR | `0x108`, translate `0x80`, bypass `0x1100` | `0x1008`, translate `1`, bypass `6`, remap enable bit7 and four-level bit3 separate |
| SID2 TTBR | four at `0x220..0x22c`; valid bit31, physical >>12 | one at `0x1408`; valid bit0, `(physical >>14)<<2` |
| SID2 flush | select `0x34=4`, command `0x20=0x100000`, busy bit2 | `0x80=0x102`, busy bit31, no stream-select store |

J413 PARAMS_8 `0x24200101` reports PA36/VA32; PARAMS_C `0x40010`
reports16 SIDs. The proposal fixes the accepted four parameter words and16-SID
geometry. One complete aligned16KiB all-zero root suffices to leave every
translation invalid without lower tables; TCR=1 does not set bypass, remap or
four-level bits. TTBR encoding rejects truncation, zero, misalignment and any
extent beyond36 bits. The T8103 layout is recorded and checked but never
admitted by this J413 model. Supporting T8103 needs its own board/inventory,
owner and multi-root policy review.

## Exact missing interfaces and proposed bridge

1. `sio_admac_deny::{control,core,native}` owns SIO and its IRQ reservation.
   Its `DenyRetained` state is terminal; its per-access native guard requires
   ADMAC **off**. Its deadline belongs to the original deny operation. Calling
   ADVANCE again after wake cannot authorize a new translated-domain phase.
   Keep ABI118 unchanged. A future kernel-private empty control must be created
   inside this existing controller, using the same Gate, held exact Process Arc,
   resource identity, slot, epoch and permanent close/death/fault latches. It is
   single-use per boot, not a domain constructor or a caller-selected SID.
2. The sole PMGR service holds the deny resource and actual power-retention
   responsibility. Its private trusted-native requester handoff must bind an
   empty-session nonce, original deny epoch, PMGR power session and compiled
   source ID to the exact private route. The kernel must establish this binding
   from its held owner/resource and trusted service context. Public request
   bytes, cached snapshots and Boolean flags cannot establish power, freshness
   or authority. Apps receive neither the new control nor PrivateDma. No new raw
   PMGR writer is introduced. PMGR retains parents and ADMAC on every failure;
   pinctrl keeps AP88 Low. Session/source correlation is not attestation.
3. `physical_dma::allocate_private` returns writable/transferable Memory and its
   unpublished allocation Drop can reclaim. DMA_BUFFER with PrivateDma WRITE
   also supports RECLAIM/RECLAIM_DOMAIN. `dart::Table` frees on Drop and legacy
   domain construction affects complete groups. None is the required allocator.
   Add a kernel-private `RootPin` with a **fixed preallocated one-slot custody
   registry**, permanent backing/account reference and a dedicated16KiB budget.
   Record ownership before zero/publication or observing cancellation. No
   physical address, Memory object, map/query-address or reclaim handle leaves
   this owner. No account refund or unpin on error, output failure, close,
   death, timeout or terminal success. An uncertain allocation consumes its
   reservation; no retry. Allocation must not occur while holding the Gate.
   Recheck the permanent closing tombstone after allocation under the Gate.
4. A future fixed BEGIN/STEP/QUERY service is private to that same trusted PMGR
   owner. BEGIN carries correlation/session/deadline only; kernel source/profile
   and owner identities are derived internally, never accepted as caller proof.
   STEP has no SID/address/length/flags operands and QUERY grants no mutation.
   BEGIN may leave DenyRetained only after validating cached deny metadata as
   owner/epoch/fault history AND independently acquiring fresh hardware state.
   It uses a new typed post-deny deadline of at most100ms, never changes the old
   off-state predicate or treats the expired deny deadline as a live lease.
   This proposal assigns no syscall number, resource kind, grant or native
   activation route. Those concrete additions require review of this bridge.

The concrete RAM-only skeleton now lives in `sio_admac_deny/empty.rs` and
`empty_bridge.rs`. It is compiled in the kernel, with no native caller. A single
static registry owns a permanent `RootPin`: held actual Process/resource/slot/
epoch, private PMGR session/route, original deadline/floor, account reference,
charge and raw four-frame pmm allocation. Reservation publishes that durable
custody before account/frame/zero attempts. Failed account admission consumes
the registry without allocating; failed or uncertain frame admission retains
the full16KiB charge. There is no Drop/free, Memory object, address export,
root handle, lower table, DMA backing, leaf or reclaim operation. The raw frame
address is recorded in the permanent slot before validation/zero or cancellation
checks, and the slot is never cleared. Native session enrollment remains absent.

The same actual deny Controller authenticates its held Arc identities and slot
before using this registry. Allocation and zero run outside its existing Gate;
exact admission/closure/death/IRQ/session/clock checks run under that Gate before
and after them. Final `RootRetainedAwaitingFreshGuard` publication occurs under
the Gate too, with session liveness/clock checked again afterward. The IRQ check
uses the existing retained latch only; it performs no fresh AIC/DART observation
and cannot prove current hardware fault quietness. That remains part of the
unavailable fresh sampler. Existing close/death/fault latches remain authoritative even after
the RAM-only call returns; retained status confers no operation permission.
Zero is a fixed16KiB ordinary RAM operation. A fatal allocator/RAM abort cannot
be turned into a recoverable Rust error; already recorded registry/account/frame
custody is not unwound or reclaimed. No finite wall-clock completion is claimed
for an allocator, lock, memory fault or stalled hardware access.

`empty_guard.rs` implements the separate post-deny predicate and original bounded
session clock/floor rules. A sample slice can satisfy this predicate without
proving a new hardware read occurred. There is deliberately **no fresh hardware
witness constructor or translated-domain publisher**. The only `PmgrSession`
constructor is compiled for CPU audit fixtures. The missing native contract is
exact boot/service enrollment of the trusted PMGR route and its compiled source/
nonce/power-session/deadline correlation, followed by an owner-held bounded fresh
sampler under the same Gate. No caller Boolean or scalar can substitute for
those unavailable producers. ABI118 and its off-only guard remain unchanged.

With `audit-test` only, the opt-in boot argument `dross.sio-empty-fixture` invokes
actual kernel CPU fixtures before user threads/APs start, and refuses every tree
except QEMU `linux,dummy-virt`. These use real Process/handles/Account/Charge,
pmm allocation and direct-map zeroing, with the existing deny Controller over
ordinary RAM. Isolated test registries are leaked permanently. They exercise
wrong identities, all four close/death/IRQ/timeout checkpoints, Gate release,
account exhaustion, allocator None, channel closure and dropping transient owners.
No physical resource, grant, MMIO adapter or native audio client is involved.

## Fixed post-deny sequence

Admission compares a fresh54-word audit with the immutable cached deny image;
only the previously reviewed ADMAC power wake may differ. All nine power words
must be active, AP88 output-Low/unlocked, parameters exact, ERROR_FLAG clear,
ERROR_MASK zero, TCR/TTBR protection clear, SID2 enable4, SID2 TCR0/TTBR0.
The other streams and inherited error/address/protection fields remain exact.

The model reserves one16KiB root; backing budget0, lower-table/leaf budget0.
It requests fresh root allocation, checks all2048 root words zero, and describes
root publication before installing TTBR2. The native publication implementation
must establish the kernel RAM mapping/coherency contract and actual architecture
ordering: pinned Linux declares coherent page-table walks; existing DART code
uses `dsb oshst` before flush and `dsb sy` after completion. The model's Done
completion is not proof those operations occurred. No cache policy is inferred
from the word contents alone.

The only planned device stores are TTBR2, SID2 flush, TCR2=1, SID2 flush. Each
register write has a fixed readback; each flush has at most4096 polls and10ms,
inside the original empty request deadline. Explicit pre/post barrier intents
remain inside that same shorter flush bound. There is no global enable/flush,
error clear/mask, IRQ unmask, other SID change, reset or power store. Success is
`EmptyRetained`, never a buffer/map/IOVA authority. Failure is permanently
`FaultRetained`, preserving the first observed fault, pin record and reservation.
An operation error terminates before any additional hardware postcheck; a fault
already observed before completion keeps precedence over that operation error.
No rollback, retry, automatic root destruction, inherited-root following or
cleanup store is permitted.

For **every** future real read, barrier and store, the native adapter must sample
live closing/fault latches, masked IRQ level, monotonic clock and bounded fresh
power/AP88/DART guards under the existing Gate before and after. Generations
must increase, binding must match, and the shorter flush deadline applies
through the final audit. After that audit the actual writer rechecks
closure/fault/deadline immediately before its fixed volatile store. The model
checks supplied observations; it cannot establish that a hardware read happened
or serialize a race. An intent is not a store permit. No new store can follow
observed closure, including failure during allocation/publication/readback.
A bus stall or abort is not converted into a bounded Rust error by these limits.

Zero leaves establish no audio safety proof. Codec/MCA/NCO/I2C, clocks, queue
setup/start, feedback, capture/playback and High remain excluded. The Asahi I/V,
1850mB gain and startup/shutdown ordering contract and independent cutoff
requirement remain mandatory before any later speaker-output phase. Silence
and zero data do not discharge them.

## Source and CPU checks

Run in an owned worktree with its branch assertion and owned target directory:

```sh
cargo test --offline --locked --manifest-path dross/kernel/tools/sio-empty-check/Cargo.toml --target-dir target/sio-empty/cargo
cargo build --offline --locked --manifest-path dross/kernel/tools/sio-empty-check/Cargo.toml --bin layout --target-dir target/sio-empty/cargo
python3 -B dross/kernel/tools/sio-empty-check/check-sources.py --repo . --sources target/sio-empty --layout-binary target/sio-empty/cargo/debug/layout --dtb target/sio-empty/t8112-j413.dtb
cargo build --offline --locked --release --lib --target aarch64-unknown-none --manifest-path dross/kernel/tools/sio-empty-check/Cargo.toml --target-dir target/sio-empty/cargo
```

The source checker never downloads files or reads another checkout's target.
Supply the five exact pinned primary inputs named in its SHA table, and a manual
hash-checked copy of retained DTB SHA
`b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577`.
It compares the compiled layouts with parsed Linux/m1n1 constants, checks both
SIO DTS nodes and the actual retained DTB, and rejects native imports of the
policy. Host fixtures exercise the sequence and each failure/timeout/closure,
wrong binding/epoch/session/source/deadline, stale generation, all54 raw words and bits,
all2048 root words, budgets, pin retention, readback and frozen-clock stuck flush.
`test-sources.py` takes the same arguments as the source checker and runs six
positive/negative controls for source hashes, IP constants, DTB and native imports. Cross
compilation is a type/code generation check, not actual A64 guest execution.
The standalone crate itself performs no physical execution or allocation. The
separate opt-in kernel CPU fixture qualifies ordinary kernel RAM custody only;
it does not qualify any native hardware mapping or audio operation.

The actual kernel fixture build uses production `init` compacted by
`dross/rv64/module.py` into an owned target. Set `DROSS_A64_INIT` to that compact
module and build `dross` for `aarch64-unknown-none-softfloat` with `audit-test`.
Convert its ELF using `dross/aarch64/image.py`. Pack only `init` and a source
`init.conf` containing `reboot` using `dross/rv64/pack.py`. Run local QEMU virt/HVF
with `-smp 1` and `-smp 4`, `-m 512M`, `-append dross.sio-empty-fixture`,
`-nographic -monitor none -no-reboot -nic none`, and the owned Image/initrd paths.
Require all five `sio-empty:` fixture markers, no panic, exit0 and
`aarch64: shutdown (success)`. This `reboot` directive terminates the QEMU test;
these inputs are never a native Apple packet. A run without the opt-in must
complete without any custody-fixture marker. Preserve failures and delete the
owned images/build output after testing. Full source/CPU commands and results
are recorded in `results/apple-m2/20261110-preflight/audio/sio-rootpin-next-260069705d/`.
