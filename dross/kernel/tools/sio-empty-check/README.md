# Retained SIO root and private post-wake guard

The standalone `sio_empty_policy.rs` remains an inert model, never imported by
production. Its records and intents grant no hardware authority. The concrete
kernel now implements permanent RAM-only RootPin custody, trusted PMGR enrollment
and exactly two fixed post-wake read-only captures. DART publication, translation,
DMA backing/leaves, map/reclaim and start interfaces remain unavailable.

Native63 accepted muted power/RO observations only. Native59's Guard refusal
still has an unknown cause. Neither receipt proves DMA inactivity, drain, fault
delivery, transport, playback or permission for High. Existing evidence is under
`results/apple-m2/20261110-preflight/audio/`; this milestone's source/CPU and packet
records are in `sio-enrollment-next-260069705d/`. Root alone executes native hardware.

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

## Concrete custody and native enrollment

`pmgr_owner.rs` records the one bootstrap-issued PMGR Resource Arc before grant
publication. The first exact page derivation retains the actual Process Arc,
source Resource Arc/slot and Device Memory forever. It consumes the one mapping
attempt and removes source transfer/duplicate rights. The resulting Memory has
READ/WRITE/MAP only. Broad/root Physical resources and repeated derivations cannot
create writable aliases. Existing read-only Memory/Physical observations keep
their rights ceiling. VM_MAP, PROCESS_MAP and PROCESS_MAP_EXT check writable targets against
the held owner; VM_MEMORY/PROCESS_LOOKUP preserve mapping rights. Device slicing
and address-space copying already reject device memory. This does not replace
the trusted native owner with an adversarial-code attestation mechanism. The
kernel, init graph and native PMGR implementation remain trusted.

ABI123 `SIO_ADMAC_GUARD` accepts only operation, exact deny/PMGR/route handles,
deny epoch, original deadline and guard epoch. It derives the owner from the
held objects; no source string, Boolean, address, SID, length, flags or DMA
operands establish authority. ENROLL must be called by that writer while the
existing kernel deny controller is DenyRetained. It binds the actual private
ChannelEnd Arc/slot and the controller's held Process/resource/slot/epoch. Its
kernel-minted floor and request deadline (at most100ms) are retained unchanged.
The source/AMW ID and private route correlate the compiled service/packet; they
are not freshness or cryptographic attestation. Apps get none of these grants.

One static RootPin slot retains Process/account/resource/session/route custody
before account or frame allocation. Exactly16KiB is permanently charged and
allocated outside the controller Gate, recorded before zeroing, and never
exposed as a Memory object or address. Allocation uncertainty, error, timeout,
close, death and failed usercopy retain the slot/account/frames without retry or
refund. Revalidation under the original Gate surrounds allocation and zeroing;
final bookkeeping also stays within the original session deadline.

The sole shared PMGR service enrolls before its existing bounded ADMAC wake.
After its normal muted probe it requests exactly two captures. CAPTURE uses the
same controller Gate, original deadline/floor, sticky fault/closure history and
masked AIC769 observation. Its `ReadIo` has no store/barrier/publication method.
Each frame performs944 fixed loads: a ten-word PMGR/AP88 header; each of44 DART
words bracketed by full headers; and a final header. Every load has live owner,
channel, fault and clock checks on both sides. Clock checks follow the final
liveness check; the actual native adapter rechecks floor/deadline after masked
AIC observation and the Device fence, immediately before the selected load. Each DART word must match the
immutable deny image. The separate ADMAC-on predicate permits only the reviewed
power transition and preserves AP88 Low, SID2 denial and all inherited state.
Generations1/2 and previous-end/start/end watermarks are bidirectional, monotonic
and bounded; no load follows observed closure or a retained failure. The old
ABI118 ADVANCE/off predicate remains byte-for-byte unchanged. QUERY is cached
status only and cannot prove a fresh hardware observation.

The exact `admac-guard` recipe adds `%sio-guard=v1` only to the existing private
PMGR actor in the unchanged muted graph. The flag selects code, never authority.
Mandatory Low117 precedes the requester, runtime watchdog0/external60s and the
same RO UUID/wired recovery are retained. Failure poisons PMGR mutations and
retains parents/power and observers; there is no automatic shutdown/reclaim.
The kernel guard itself issues zero device stores; the packet still contains
the previously accepted bounded muted PMGR power-on operation.

No native publication producer exists. The next boundary needs an exact
kernel RAM mapping/coherency and ordering contract before TTBR/TCR stores, plus
its own typed guarded phase. Neither these fresh reads nor a zero root prove
fault delivery, DMA drain or audio safety. A bus stall/abort or allocator fault
cannot be turned into a bounded recoverable Rust result by these checks.

The opt-in `audit-test` QEMU fixture uses actual Process/handles/account/pmm and
Gate code with volatile ordinary-RAM samples, never Apple MMIO. It covers actual
writer provenance/alias restrictions, enrollment, two frames, wrong identities,
clock/IRQ/route/writer failures, allocation uncertainty and permanent custody.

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
separate opt-in kernel CPU fixture qualifies kernel custody and the guarded RAM adapter;
it does not qualify any native hardware mapping or audio operation.

The actual kernel fixture build uses production `init` compacted by
`dross/rv64/module.py` into an owned target. Set `DROSS_A64_INIT` to that compact
module and build `dross` for `aarch64-unknown-none-softfloat` with `audit-test`.
Convert its ELF using `dross/aarch64/image.py`. Pack only `init` and a source
`init.conf` containing `reboot` using `dross/rv64/pack.py`. Run local QEMU virt/HVF
with `-smp 1` and `-smp 4`, `-m 512M`, `-append dross.sio-empty-fixture`,
`-nographic -monitor none -no-reboot -nic none`, and the owned Image/initrd paths.
Require both `sio-enroll:` and all five `sio-empty:` fixture markers, no panic, exit0 and
`aarch64: shutdown (success)`. This `reboot` directive terminates the QEMU test;
these inputs are never a native Apple packet. A run without the opt-in must
complete without any custody-fixture marker. Preserve failures and delete the
owned images/build output after testing. Full source/CPU commands and results
are recorded in `results/apple-m2/20261110-preflight/audio/sio-enrollment-next-260069705d/`.
