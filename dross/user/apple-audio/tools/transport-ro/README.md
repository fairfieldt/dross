# J413 read-only audio transport inventory

This separate capsule/reporter proposal reads fixed hardware observations while
AP88 remains output-low. It performs no power/clock transition, IRQ
acknowledgment, codec transaction, FIFO read/write, DMA allocation/map/start or
reclaim, or cutoff/high operation. The seven-path finite-period proposal remains
separate in `proposal/apple-m2-audio-transport-20261111`; this tool does not depend
on it. Primary qualification: `results/apple-m2/20261110-preflight/audio/transport-ro-1/`.

The new kernel descriptor is `hardware/apple-audio-transport-ro`, profile
`j413-audio-transport-ro-067c-v1`. Existing audio/PCIe/PMGR profiles, wire enums,
ABI and init/FSD code are unchanged. Only the new module declaration and new
resource call are appended to the platform. All validation and RAM-overlap
checks precede all twenty grants; a failure publishes no partial capsule.

## Exact legacy topology, conservative read guards

The retained DTB is based on Linux `067c5c24cef23d913b67eaaf71ae67e7169a6620`.
Its SIO_CPU `0x1c0` parent is **SIO only**, and MCA power nodes lack the newer
`apple,externally-clocked` marker. DPA0 exists but need not have a phandle because
this tree never references it. The gate validates that exact old topology,
including DPA0's exact label/register/AUDIO_P parent; it does not accept an
arbitrary missing identity elsewhere. The newer four-parent SIO_CPU topology
and MCA markers fail this profile. There is no caller-selected alternate path.

The exact old PMGR build input has SHA256
`c5b1b0e75c72dcf56260a9bb25892be06a8d2942788554181161be5add4f6069`.
The original vendor input, DTB and old profiles are not modified. See the
[old primary PMGR source](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-pmgr.dtsi)
and `legacy-pmgr-reference.json` for the retained identity.

Runtime observations conservatively require the newer known SIO_CPU power
superset: SIO_BUSIF/SIO, SPI_P, UART_P, AUDIO_P, DPA0 and SIO_CPU. ADMAC needs
SPI_P/AUDIO_P/SIO_ADMA and their parents. MCA needs that audio closure, its
cluster domain and a stable enabled nominal NCO. These are **extra read
restrictions**, not proof that the legacy tree expresses the newer shared-resource
graph and not permission to power anything. Missing extra power/clock means
skip. The NCO input is the DT's nominal/fabricated 900 MHz reference, not a
measurement. A clock-consuming MCA cluster may be conservatively skipped when
its own NCO is off even if another cluster supplies its active clock; this
first pass does not invent a route-aware clock admission.

The gate also checks exact board/SoC, old codec/PMGR inventory, SOC translation,
all relevant register extents, unique identities, AIC references, ADMAC24
channels/IRQ output1/DART SID2/power/reset, T8110 DART power/IRQ, all six MCA
power/clock/DMA/routing names and NCO reference. It requires no invented codec
DT nodes: the retained bootstrap deliberately has none. No codec access follows
from this transport inventory.

## Grants and trusted boundary

Twenty exact 4 KiB **Memory** objects carry READ|MAP|TRANSFER only. They are not
Physical resources; they confer no IRQ, DMA, power or writable derivation.
Direct and derived writable mappings are tested to fail. The outer descriptor
channel uses the existing ALL envelope convention because init routes it with
`HANDLE_DUP(ALL)`; that channel permission cannot increase the inner Memory
ceilings. No init change or new generic source of hardware authority is needed.

| Pages | Scope |
| --- | --- |
| PMGR `0x23b700000` | Twelve fixed source-defined power state words. Read-only observer; the existing trusted PMGR owner remains the only writer. |
| AP GPIO `0x23c100000` | AP88 shutdown and AP11 shared codec-fault raw words. |
| ADMAC `0x238200000`, `0x238208000..0x23820a000` | Global registers and24 channel control/status/ring-state blocks. **No descriptor/report FIFO page** is granted. |
| SIO DART `0x235004000..0x235005000` | Parameters/error/protection/enable and bounded raw SID TCR/TTBR. Never follow physical roots. |
| NCO `0x23b044000`, `0x23b048000`, `0x23b04c000` | Five configuration words for channels0/1/2. |
| MCA `0x238400000`, `0x238404000`, `0x238408000` | Fixed cluster0/1/2 configuration/status and TXA/RXB words. |
| MCA switch `0x238300000`, `0x238304000`, `0x238308000`, `0x23830c000`, `0x238310000`, `0x238314000` | One adapter configuration word per page. |

The whole MCA pages still contain **INTSTATE `0x700` and INTMASK `0x704`**.
The pinned m1n1 description names read-sensitive interrupt bits11/15 there.
These addresses are excluded by the shared load whitelist and its actual
volatile boundary; the ARM64 fixture verifies rejection. Page-granular RO
cannot itself forbid reads within that page. The reporter is trusted code,
not an untrusted driver isolated from every read side effect. Other unused
registers in each whole page remain readable too; do not add a broad dump.

ADMAC `REPORT_READ` and `DESC_WRITE` ports are outside all grants. There is no
store method in the observation engine. PMGR and AP GPIO whole-page RW owners
remain in the trusted computing base; their force-on/no-off/no-reset and AP88-low
policy must hold during this pass. The new observer neither establishes a
power-retention lease nor replaces those owners. Mapping a device page alone
proves no power condition. The production adapter rejects RAM, pager-backed,
writable or wrongly sized/kinded/permissioned objects before any device load.

## Read and file contract

The finite plan produces at most1009 records, never more than1024. A maximal
capture performs32009 whitelisted hardware loads, including repeated guards.
SIO DART count is validated as3..256 before at most8 enable bitmap words and
512 TCR/TTBR reads. Unknown/larger counts stop without a translation-page read.
No hardware register controls a loop without this fixed cap.

Capture has one fixed1s monotonic deadline. Every load checks the clock before
and after. Required power is checked twice, AP88 is verified output-low/unlocked,
and MCA's nominal NCO configuration is checked before and after each observed
word. A source-known unavailable domain/clock skips its block before touching
it. An error returned through ReadIo, reversed/expired clock, changed postcheck
or other returned uncertainty ends the capture without retry; already recorded
samples can be exported as diagnostics. A postcheck failure does not become a
valid powered observation. The returned-I/O-error prefix tests use CPU fixtures.
Native direct volatile loads cannot catch a synchronous MMIO abort or enforce
the deadline while a load stalls. Such a failure may prevent encoding/export
entirely, so no partial-file prefix is promised for native bus aborts/stalls.

This is a timestamped sequence of raw observations, not an atomic/coherent
hardware image. It does not infer idle DMA from enable0/empty rings, qualify
report flags, calibrate a sample clock, establish valid I/V or grant reclaim.
Ring/counter values may naturally change while inherited firmware is active.
No receipt can feed protected renewal or native high admission.

Before hardware reads, an independent hosted exporter verifies `/tmp` is RAM
backed, creates the fixed fresh0700 directory `/tmp/dross-audio-transport` and
exclusive0600 `audio-transport.snapshot`, then sends READY. It has only a private
snapshot channel and no hardware capability. There is no caller-supplied path.
The native reporter sends one bounded `AATR` frame and waits for one16-byte
saved ACK. The exporter compares every readback byte before ACK, including
partial/fault frames; unexpected attachments withhold ACK. No retransmit or
hardware retry follows a peer failure. Only compact summary lines use kmsg.

Frame version1 records fixed legacy profile ID `0x067c0001`, logical boot epoch,
RAM-only flag, times,13 block statuses, bounded typed raw records and CRC32.
CRC/ACK establish byte consistency, not hardware provenance or readiness.
Descriptors are read with bounded strict line/tag/count validation instead of
the legacy parser's permissive/unbounded convenience method.

Example integration after independent review/application/build:

```text
channel audio-snapshot
start apple-audio-transport-export @audio-snapshot=snapshot
native-check apple-audio-transport-ro 0 @hardware/apple-audio-transport-ro=descriptor @audio-snapshot=snapshot %cpu=0
```

Use the existing PMGR/pinctrl readiness sequence first; retain recovery/watchdog
and trusted owner policies. No camera is used. Root controls actual packing and
hardware execution. Hardware acceptance must bind kernel/reporter/exporter,
DTB and private file hashes, flags/profile, observed/skipped/fault statuses,
AP88/GPIO pre/post words, deadline and watchdog recovery. Skips are findings,
not transport readiness. Kernel/driver pages, roots and reset state remain
unchanged by this code; inherited changing values require interpretation.

## CPU qualification

Run `check.py --repo REPO --kernel-handoff BUILD7_JSON --unixd QUALIFIED_UNIXD
--dtb RETAINED_DTB --work NEW_TARGET_DIRECTORY --evidence NEW_RESULTS_DIRECTORY`.
The isolated proposal uses a symlink source projection for unmodified inputs;
after adoption it works directly from the repository. It uses a separate Cargo
target, never edits production source and never accesses hardware/camera.

Host tests exercise actual kernel `resources()` with RAM-only object stubs:
valid DTB gives exactly20 RO Memory grants;30 geometry/identity/power/route/status
mutations and each of20 RAM-overlap positions give no grant or mapping
registration. Additional tests exercise all guards, unsafe offsets, partial
faults, bounds, file exclusivity and exact save/readback rules. The new kernel
module is independently type-checked for the real A64 target.

The4CPU HVF fixture allocates only fresh ordinary RAM, uses the identical native
volatile load/guard routine and tests direct/derived write and Physical-conversion
denials. The production device admission explicitly rejects that RAM. It also
exercises ALL-envelope routing with exact inner RO rights, malformed descriptor
rejection, and the real static Linux exporter/RAM-file/readback/ACK. This does
not test actual J413 MMIO access, FDT boot publication, live power behavior,
read-side effects, native worst-case latency, speaker mute or250ms protection.
All native high/codec/feedback timing gates remain unavailable.
