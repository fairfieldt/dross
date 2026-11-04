# Deck LPC/eSPI owner provenance

This owner was tested on LCD Deck firmware F7A0131 and guards PCI 00:14.3,
1022:790e/rev51/class 060100/subsystem 1e44:1776, the checked firmware tables,
and the observed eSPI capability/layout. It does not exempt ISA bridges by
class. Native private suspend remains syscall 55 in this branch.

## Register and protocol sources

The AMD source is [PPR 55772-A1 rev3.08](https://docs.amd.com/v/u/en-US/55772-A1-PUB_3.08),
for Family 17h Model 20h A1. It is not a Van Gogh-specific public register manual.
The matching FCH identity/layout, checked readbacks and native acceptance bound
its use here. PDF SHA256:
`ecff8afbc22a3f7f5244c319b02e3f88f3e9067f716b038389c7bcd51e810175`.

| PPR location | Use in this owner |
| --- | --- |
| Printed 436–437, D14F3 command/BAR0 | BME is RO/reset1; BAR0 is a write-only IOAPIC base and is never probed/restored as an endpoint BAR. |
| Printed 438, config 0x40 bit2 | Close/read back LegacyDmaEnable, preserving ROM-sharing/semaphore controls. |
| Printed 442, config 0x78 bit2 | Close/read back the documented LDRQ0 gate; no invented LDRQ1 bit. |
| Printed 444, config 0xb8 bits1:0 | Read error/running only; bit0 is write-one-to-start and is never written. |
| PMx000.2 / PMx004.1 | Require existing legacy-DMA I/O and FCH MMIO decode; do not manufacture absent-controller idle through floating reads. |
| DMA0x0d/0xda, masks0x0f/0xde | Reset both unused 8237 controllers and leave all channels/cascade masked. |
| ESPIx2c / x34 | Verify master capability and reset inactive; host memory-posting permission alone is not an engine-busy flag. |
| ESPIx00/04/08/0c, x6c/x70 | Bounded GET_CONFIGURATION mailbox, command interrupt enable, completion and sticky error handling. |
| ESPIx10 | OOB/flash header validity only; never used as memory-DMA idle. |
| SMIx090.18 / x0c4[5:4] | Require eSPI SMI146 not pending and disabled; do not acknowledge/change SMI routing. |
| MADT + IOAPIC redirection | Require the command's IRQ23 masked; selector writes read routes but never unmask them. |

The [Intel eSPI base specification rev1.0](https://www.intel.com/content/dam/support/us/en/documents/software/chipset-software/327432-004_espi_base_specification_rev1.0.pdf)
defines target CFG0x10.BME0 as disabling target bus-master generation while the
peripheral channel may remain enabled/ready. Its GET_CONFIGURATION response
is the source of the live target values, not the host's channel-enable shadow.
The accepted profile is General 0x9b2c000f and Peripheral 0x1113. Both must match
on every fresh validation. All-zero/all-ones or changed fields refuse.
The rev1.0 PDF SHA256 is
`8a31d5d4fe6be162bee6fc0b14387bb220405a08b64f93cdaf7fe43492cc1b00`.

The same specification requires no outstanding non-posted completion before
clearing target BME; this implementation never clears or sets it. Its
HOST_RST_WARN/ACK protocol suppresses peripheral traffic and host-domain
SCI/SMI/IRQ until PLTRST# deassertion, so it is not used as a reversible sleep
drain. No eSPI controller reset, in-band reset, channel, clock, BME or virtual-wire
write is substituted for an unknown state.

The mailbox packet framing, returned data in DN_TXHDR1, and 100us polling bounds
are cross-checked against [coreboot's AMD eSPI implementation](https://github.com/coreboot/coreboot/blob/eab226a1c3f7ee496afbd88882f1e55f8f60ae6d/src/soc/amd/common/block/lpc/espi_util.c).
Our handoff acknowledges only the known completed firmware GET10's recorded
done/NO_RESPONSE and its own command completions. It does not copy coreboot's
global status clearing or reset/link setup. Subsequent Owned calls reject
unexpected errors/done rather than repeat that boot acknowledgement. Only a
real FACS wake selects the separate FirmwareWake handling.

The [AMD Aug2026 driver RFC](https://lkml.iu.edu/2608.0/05939.html) supplies
additional primary protocol evidence for polling GETs while preserving the
negotiated host clock/I/O mode. It is a proposed patch, not merged-Linux or
Deck firmware-sharing acceptance. Its generic target-count interpretation is
not used to broaden this PPR's slave0-only command layout.

## Legacy ownership and its limits

The [Intel 8237A datasheet 231466](https://www.cs.utexas.edu/~dahlin/Classes/UGOS/reading/8237A.pdf)
documents master-clear entering reset/Idle. Masks alone do not exclude software
requests or terminate arbitrary block service. The firmware's PNP0200 and FADT
legacy flags do not establish absence. This fresh OS instead has no ISA DMA
allocator/clients, closes request gates and resets the unused controllers.
Command/address/count/request/mask I/O remains reserved to the kernel; POST 80–83
is retained without permitting a transfer to start.

[Linux 24a19b953e2a i8237 syscore](https://github.com/torvalds/linux/blob/24a19b953e2a/arch/x86/kernel/i8237.c)
resets on resume without a suspend drain callback. PCI driverless PM does not
require immutable LPC BME to read back zero. These are supported-path
precedents for the unused-controller policy, not a generic integrated-fabric
posted-transfer acknowledgement. AMDVI Completion Wait is not an LPC idle
oracle. Firmware remains trusted across EBS and S3. Existing or newly active
unknown bus-master ownership refuses, rather than adding a bypass switch.

The eSPI configuration page is reserved against new MEM_PHYSICAL mappings as
soon as its owner is attempted. Reservations, LPC BDF ownership and retained
maps survive quarantine. Native validation after `_PTS` can issue bounded GET
transactions and temporarily mask/restore command interrupt bit 28; it does not
change sleep/channel/BME/legacy gates. On wake, captured masked IRQ routing
precedes fresh eSPI proof, and the requester BME inventory is checked again
before AMDVI resumes. Uncertain post-stop restoration fail-stops with backing
and driver gates retained.

## Evidence and pending acceptance

`results/deck-20261104/kernel-lpc-owner-1/` freezes native ELF
`b9d855b629e01819cb47f43505b4f76c94612ae00f0e7bccaab3a1ca3f4154b2`,
source, commands, 16 query-state tests, 8 policy tests, 3 ABI tests, and an actual
8-CPU AMD QEMU S3 result with QMP wake 1/exit 33. The same live DMA domain/frame and
CPU witnesses survive; teardown subsequently denies DMA. QEMU has no matching
FCH and does not prove the native eSPI path.

`boot91/native-early-log.txt` and `native91-acceptance.json` record the exact
native image, Boot plus two Owned fresh query pairs, control40=18,
control78=90, both masks 0xf and unchanged ROM 0x336d0004. Ownership 00:14.3 and pcid's
`[0002, 00a3]` follow the proof. Strict ACPI/EC/SCI, input, exact 131072-byte
wired transfer, parked storage and exact Vulkan/scanout/window checks remain
normal in the archived full proof log. No kernel PREFLIGHT or ENTER ran.

Native post-`_PTS` validation, FirmwareWake, full Deck S3 and a direct native
denied-MEM_PHYSICAL fixture remain untested. No general session-freezer or
public sleep API is advertised. Additional primary snapshots, exact URLs and
hashes are in `lpc-dma-reference/`, `lpc-architecture-review/` and
`espi-review/` alongside the result archive.
