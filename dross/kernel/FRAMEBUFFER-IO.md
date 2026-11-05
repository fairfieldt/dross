# Kernel framebuffer I/O exclusion

SYSTEM_FRAMEBUFFER_IO60 is independent of SYSTEM_SUSPEND59. It requires a
System resource with WRITE and the same0/1 coverage as privileged suspend.
The32-byte v1 request is version:u32,operation:u32,token:u64,reserved:[u64;2].
Hold0 requires token0; Release1 requires a nonzero token; reserved fields and
unused syscall arguments must be0. No caller-provided BDF or proof flags exist.

Hold takes the existing PM busy latch, then SERIAL via an IRQ-disabled
try-lock. Busy fails without a partial hold. Under SERIAL it records the
owner/generation, closes an independent atomic I/O predicate and executes
SFENCE before acknowledgement. Existing writers have completed; later normal,
emergency, clear and last-Display-Claim paths cannot touch pixels. The central
pixel primitive also checks the predicate. Kmsg/UART remain available.
This is software-writer exclusion/store ordering, not a device DMA drain.

The owner is its Process allocation identity, kept nonreusable by a retained
Weak, plus a nonzero monotonic generation. A PID is not used. Same-owner Hold
replays the token; another owner isBusy. Death, dropped handles, SDK Drop and
lost tokens never reopen I/O. Old generations cannot release a newer hold.
Completed Release replay is a no-op until the next hold.

Release requires the same owner/token and the PM latch, so it cannot race an
S3 CPU checkpoint. It checks a boot-retained, read-only PCI binding before
opening the predicate. Binding uses the existing PM ECAM/identity inventory:
unique display-class function,64-bit prefetchable BAR0 exactly equal to the
GOP base, checked GOP surface span and covering ancestor prefetch windows.
GOP size is not a BAR aperture size; no sizing probe is done. Retained identity,
raw header, capability chain/PMC/PM offset, BAR0 and bridge routes/windows must
match. Capability payload intervals cannot overlap headers or each other;
known PM/MSI/MSI-X/PCIe/vendor/VPD/SSVID layouts have bounded lengths and
immutable layout metadata, and unsupported IDs refuse. PCIe version/type/slot
shapes are checked. GPU and ancestors must beD0 with memory decode enabled. Missing,
ambiguous, malformed,FFFF, changed or decode-gap state leaves the hold intact.
Ancestor checks occur before downstream reads. No GPU aperture read/write or
PCI configuration write is used for validation.

The kernel cannot see the userspace display protocol. SystemWRITE's trusted
coordinator must possess positive final firmware-plane restoration proof for
this epoch before Release. Token possession, PCI D0/BAR checks, GPU Resume ACK
or a successful native window frame alone do not prove that firmware plane.
The SDK method is named release_after_firmware_restore and returns the held
token on error. If proof is unavailable, retain through reset.

On successful release, a deferred clear occurs only when unclaimed. Otherwise
application pixels remain owned and clear is deferred to the existing last
Claim path. Normal boot defaults to I/O allowed. There is no permanent-disable
option, force override, arbitrary Display-cap authority or automatic release.
Kernel exclusion does not freeze user mappings of VRAM/BARs; driver/client
quiescence remains the system coordinator's responsibility.

CPU tests run with `python3 deck/test-framebuffer-io-host.py`: ABI layout,
owner/stale epochs and the actual read-only binding core, including D3/decode/
BAR/layout/routing loss. The captured boot70 GPU+bridge config additionally
passes an external read-only replay; evidence is in results/deck-20261104/
framebuffer-io-1. Synthetic binding tests do not prove a firmware display ACK.

`python3 deck/test-framebuffer-io.py --cpu amd --smp 8`
runs selector60 in QEMU with the explicitly test-only framebuffer-io-test
kernel feature. It rejects real hardware, poisons the held aperture and checks
normal/emergency/clear/last-Claim exclusion plus busy-lock behavior, capability
rights, replay, owner death and other-owner release refusal. Std-VGA lacks the
supported production release binding, so its real Release is refused. Positive
binding verification is CPU/captured-config tested; successful hardware Release
and native GPU display restoration require separate acceptance. No production
build contains the poison hook.

Existing AMD8 NoWrite PM and actual S3 QEMU regressions pass with the new
busy-latch reservation. The S3 wire request/return authority remain unchanged.
Native validation held the predicate through planned reset and stayed D0 with
NoWrite. Positive native Release, a D3 lifecycle, real S3 and FACS wake remain
unaccepted. The following results are archived outside the source branch.

Native115 accepted boot GOP binding and the SystemWRITE Hold/helper rights,
replay and final-mapping-drop checks. GPU suspend then refused at its bounded
GFX-stop poll with -110, before USB/PCI/ACPI/kernel PM boundaries. This was
partial Hold evidence; the full graph did not pass. Source and logs are in
results/deck-20261104/boot115 and framebuffer-io-image-115-1.

Native117 removed only the helper init invocation from the115 bundle, retaining
the same new kernel/helper module and all other component bytes. Its default
allowed predicate completed the D0 NoWrite graph, flags1 and distinct
NoSleepRestored acknowledgement, the same retained Vulkan client, fresh window
checks and exact1MiB wired transfer. This NoHold control does not establish a
cause for115's GFX refusal. Evidence: results/deck-20261104/boot117 and
framebuffer-io-control-117-1.

Native119 accepted the held D0 NoWrite graph: helper Hold at50.479388s, actual
ENTER returning NoSleep/flags1 at52.661639s after the checked kernel restore,
distinct NoSleepRestored gate at60.637063s, retained-client exact pixels at
90.135639s, fresh window checks at106.512283s and exact1MiB wired transfer.
The kernel and helper remain the frozen11dd8562/97d84e23 artifacts; GPUD is the
separately built cleanfa120f3e3 control, unlike115/117's79ea75f5 build context.
This establishes useful native exclusion across the graph, without causal
attribution between those GPU builds or either earlier outcome.

The119 reboot request raced completion of USB staging. Acceptance was withheld
until staging exit0/sync/unmount and a fresh Stock read-only USB verification
confirmed EFI SHA256d14dd1c9a3d7fa2bb6d36d1f0c5116607f1d604faf053656966fd205fe63e94d.
The full receipt, checks and staging-order note are in
results/deck-20261104/boot119/{native-full-proof-log.txt,acceptance.json,
staging-order-note.json}; matched source/image provenance is in
gpu-idle-refusal-pair-119-120-1. No native Release was attempted.

All functional source in this checkpoint matches the235-file freeze manifest
in results/deck-20261104/framebuffer-io-1; only these acceptance notes were
added after native119. The frozen overlay archive SHA256 is
3828c2b2599a391e73ca5a3615e97874e6567cb83b1c0ba94dd84767aae083a6.
