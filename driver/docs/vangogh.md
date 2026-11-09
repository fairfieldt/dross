# Van Gogh GPU bring-up

The Steam Deck LCD GPU is `1002:163f`. Its register BAR is BAR5; BAR2 is a
doorbell aperture. The Tahiti engine entry points reject it before mapping BARs
or issuing SI register sequences. `gpud probe --read-only ADDRESS` supports
identity, VBIOS, region/capability inspection and the absolute discovery
bootstrap register `RCC_CONFIG_MEMSIZE` at dword `0xde3`. This is the UMA
carveout size, not all system RAM. The native device path now supports PSP, GMC, GFX/compute, SDMA and IH, plus
a guarded DCN current-mode handoff. RADV and physical GPU desktop checks
passed; the accepted milestones and limitations are recorded below.

The initial source map used local Linux commit
`5619b098e2fbf3a23bf13d91897056a1fe238c6d`. Imported hardware blocks come
from Linux 7.3-rc7 commit `24a19b953e2a`, with exact hashes in
[PROVENANCE.md](../linux/PROVENANCE.md). The source map is:

| Requirement | Linux source |
|---|---|
| Firmware IP versions and register segment bases | `drivers/gpu/drm/amd/include/discovery.h`, `amdgpu/amdgpu_discovery.c`, `include/soc15_hw_ip.h` |
| Common register access, PCI and doorbells | `amdgpu/nv.c`, `amdgpu/soc15_common.h`, `amdgpu/nbio_v7_2.c` (NBIO 7.2.0) |
| GPU address translation and APU memory | `amdgpu/gmc_v10_0.c`, `amdgpu/gfxhub_v2_1.c`, `amdgpu/mmhub_v2_3.c`, `amdgpu/mmhub_v2_0.c` (select by MMHUB version) |
| Graphics/compute | `amdgpu/gfx_v10_0.c` (GC 10.3.1) |
| DMA | `amdgpu/sdma_v5_2.c` (SDMA 5.2.1) |
| Interrupts | `amdgpu/navi10_ih.c` (select from discovered OSSSYS version) |
| Firmware/security processor | `amdgpu/psp_v11_0.c`, `amdgpu/amdgpu_psp.c` (MP0 11.5.0) |
| APU power/firmware messages | `pm/swsmu/smu11/vangogh_ppt.c`, `pm/swsmu/smu11/smu_v11_0.c` (MP1 11.5.0) |
| Internal panel and current scanout | `display/dc/resource/dcn301/`, `display/dc/hubp/dcn20/`, `display/dc/hubp/dcn30/` |

Paths in this table are relative to `drivers/gpu/drm/amd/` unless complete.
The product/IP versions are recorded in Linux's
`Documentation/gpu/amdgpu/apu-asic-info-table.csv`. This is a source map, not a
claim that these blocks have been imported or initialized. In particular,
modern PSP firmware loading and APU address translation cannot use the SI
initialization sequence. DCN 3.0.1 also needs a separate current-mode handoff;
the existing DCE6 plane adapter is specific to the D700.

## Discovery intake

`gpud-platform::discovery` now parses binary/IP checksums, absolute die offsets,
variable register segment lists and IP table versions 1 through 4. It retains
raw 64-bit addresses and resolves direct BAR offsets using the same low-30-bit
rule as Linux. It rejects truncated records, overlapping dies, duplicate IP
instances and direct accesses beyond the supplied BAR length. Parsing does not
mutate the blob, enable engines or apply harvest tables.

Capture on SteamOS while amdgpu still owns the device:

```
ssh -o HostKeyAlias=192.168.0.94 deck@192.168.0.206 'sudo python3 -' < dross/deck/collect-hardware.py > hardware.json
```

The capture reads sysfs and cached debugfs descriptions; it does not detach the
GPU, access register files, change USB configurations or touch disks. It
includes raw USB configuration descriptors for checking the Anker's ECM
availability, CPU flags, ACPI tables, the firmware discovery blob and Linux's
decoded IP attributes. A missing debugfs mount/file is reported in the JSON.
Compare the raw parser output to Linux's decoded attributes before engine work.

Extract the `gpu.discovery.base64` field as a binary file, then from `driver/`:

```
cargo run -p gpud -- discovery discovery.bin
cargo test -p gpud-platform -p gpud --bin gpud --lib
cargo check -p gpud-platform --no-default-features
sh gpud/build-musl.sh
```

Tests use synthetic discovery layouts, the captured Deck table and mocked PCI/BAR mappings.
They cover checksum, truncation, version/width and register bounds, plus D700
probe regression and rejection of SI writes on Van Gogh. The x86-64 Linux musl
build succeeds. All 36 IP instances in the actual Deck discovery table match
Linux's independently decoded sysfs versions and register bases. The captured
table identifies GC 10.3.1, SDMA 5.2.1, OSSSYS 5.2.0, MMHUB 2.3.0, NBIO 7.2.0,
MP0/MP1 11.5.0 and DMU 3.0.1. Physical boot 20 passed the BAR5 probe on dross
through its Linux ABI: `gpud probe --read-only 0000:04:00.0` selected the matching
VFCT VBIOS, read `RCC_CONFIG_MEMSIZE=0x400` (1024 MiB UMA), and exited 0. BAR0
is a 256 MiB CPU aperture, BAR2 the 2 MiB doorbell aperture, and BAR5 512 KiB of
registers. Native init rebooted cleanly afterward. The exact source, image and
camera log are in `results/deck-20261103/boot20`; frame 25 includes the result.
Boot 21 also accepted the imported, unmodified Linux NBIO 7.2 block through
`gpud probe --read-only --discovery /discovery.bin 0000:04:00.0`. The explicitly
supplied capture provides NBIF instance 0's segment bases. Its function table
read 1024 MiB and revision 0, and returned HDP `0xe26/0xe27`, PCIe `0xe/0xf`
and port `0x14/0x15` dword offsets. This bridge performs two bounded direct
reads and offset queries, rejects unsupported versions/ranges and fails any
unexpected write without issuing it. A Linux musl mock test checked the real
capture, unchanged register memory and invalid ranges; host parser/probe
regressions also passed. The cache/import hashes are in
[PROVENANCE.md](../linux/PROVENANCE.md). Hardware discovery intake and the
engine lifecycle remain separate work; the current probe uses captured data.
Those initial read-only checks did not enable an engine or render pixels.

The unchanged Linux GFXHUB 2.1 and MMHUB 2.3 blocks now compile too. Boot 23
ran their CPU-side register-table initialization and the GFXHUB framebuffer
getters without writes, then exited 0 and rebooted with watchdog bootstatus 0.
The GPU framebuffer base is `0xf400000000`; the physical-base getter is kept
separate for page-table translation. It also returned the expected GFX/MMHUB
page-table, invalidation and fault-register offsets. Linux mock checks verify
distinct MC/physical addresses, unchanged register memory and invalid ranges.
The fixed-BO bridge now routes modern host page tables through their IOVA with
system/snoop flags and modern VRAM page tables through GMC's PDE callback;
legacy SI addresses are unchanged. A standalone CPU test covers both domains
and the MC-to-physical formula. No GART programming or modern ring is enabled
by this probe. Evidence is in `results/deck-20261103/boot23`.

## Current-mode display intake

`gpud probe --read-only --discovery FILE` also reads the four DCN 3.0.1 HUBP
surfaces through the captured DMU segment bases. Register/field definitions
come from `dcn_3_0_1_offset.h` / `dcn_3_0_1_sh_mask.h`; pitch programming,
rotation, surface-address ordering and in-use reads follow Linux's DCN20/30
HUBP code. The reader validates version/instance and each BAR offset, performs
bounded high/low/high address reads, and never writes display registers.

Boot 22 found HUBP0 with an 800×1280 viewport, format 8 (32-bit ARGB), rotation
0, no mirroring, linear swizzle, no DCC, and VMID 0. The primary and in-use
addresses both read `0xf400000000`; other HUBPs had zero-sized viewports.
The raw PITCH field is 832, matching the GOP stride. The first diagnostic
added one based on Linux's pitch-minus-one programmer and printed 833; the
reader now retains the raw field explicitly. Its readback/programming bias
needs resolution before changing pitch. Current-mode handoff can preserve
the exact register value. That read-only boot did not attempt acquire, flip or restoration. Host checks use the actual DMU bases and cover decode, unchanged register
memory and out-of-range rejection. Images/source/camera evidence are in
`results/deck-20261103/boot22`.

Boot 24 accepted the firmware-mode handoff on the physical panel. The bounded
`gpud deck-display-test --discovery /discovery.bin 0000:04:00.0` test filled
two separate BAR0 buffers at 16/24 MiB, latched MC addresses `0xf401000000`
and `0xf401800000`, displayed blue/orange/blue checkerboards and restored the
original console surface. Each flip required the matching in-use address and
cleared pending bit within 250 ms. Pitch/timing/format/tiling were preserved;
the clear checkerboards confirm a raw stride of 832 for this firmware mode.
The physical framebuffer-base getter returned `0x440000000` (17 GiB), distinct
from both the MC base and the CPU BAR aperture. The test exits 0 and the native
image reboots; it does not enable a GPU rendering engine. The acquisition guard
rejects other modes, multiple surfaces, encryption, locked/pending updates and
unsupported layouts before writes. All 11 Linux gpud checks passed, including
these rejection cases. Build with `python3 deck/build-gpu-probe.py --display`.
Camera, image and exact source are in `results/deck-20261103/boot24`.

## GMC initialization

Boot 25 accepted the unmodified Linux GMC 10 lifecycle with NBIO 7.2, HDP 5,
GFXHUB 2.1 and MMHUB 2.3. `deck-memory-test` is a bounded native acceptance
command, separate from the guarded SI init/serve path. It selects only the
captured Van Gogh IP versions, validates firmware-mode scanout below the
allocator's 16 MiB boundary and uses BAR0 for CPU VRAM access. The GC info 1.1
table has an independent checksum and supplies 1 SE, 1 SH/SE and 8 CU/SH.
The VBIOS's integrated system table supplies 128-bit LPDDR5; its GFX info table
is unavailable, so geometry comes from discovery instead.

The physical test initialized a 1 GiB GART, checked both hubs' page-table base
and context-enable readback, allocated a host page at IOVA `0x101000`, verified
its PTE's DMA address and ASIC flags, and checked invalidation acknowledgements
on both hubs. It then disabled both contexts and exited 0. The console stayed
readable and SteamOS returned with watchdog bootstatus 0. GART page tables use
the physical VRAM address `0x441000001` including the valid bit, rather than the
MC allocation address `0xf401000000`. This verifies programming and readback;
an engine still needs to prove actual GPU memory transactions.

GART writes now retain the ASIC's PTE flags/address mask and invalidate every
active modern hub. Legacy SI keeps its existing single-hub path. Modern buffer
address and translate-further PDE checks run against the imported GMC function
table. Eleven Linux gpud checks, seventeen platform checks and the captured
VBIOS CPU check pass. Build the physical image with `python3
deck/build-gpu-probe.py --memory`. Evidence is in
`results/deck-20261103/boot25`.

This path has no SVM demand paging, KIQ scheduling, MES, RAS or graphics rings.
Unsupported retry faults report errors; KIQ must remain unready, and unsupported
RAS blocks are rejected. The unsupported UMC 8.7 RAS symbols are weak/unlinked;
the native entry requires Van Gogh's UMC 10.0 before GMC early init. No GPU
composition or measured bandwidth is claimed.

## SDMA ring

Boot 27 accepted the unchanged SDMA 5.2 block's direct firmware loader and
ring test on the Deck. The captured SteamOS `vangogh_sdma.bin` is 135,424 bytes,
SHA-256 `7e81b24cb357e3373bf0d7b94bff53c8b0225fd87d07d6940d98241d9ec572fd`,
firmware version 70 / feature 52. The adapter validates its v1.0 header, IP
version and payload bounds before writes. A CPU check accepts this image and
rejects six malformed layouts. Firmware stays outside the branch.

The test uses upstream's register-WPTR path and no doorbells, KIQ, GFXOFF or
queue reset/replay. Linux's ring test changed a host writeback word from
`0xcafedead` to `0xdeadbeef` via the GPU. This proves SDMA command fetch, GART
translation and the IOMMU-backed host write, beyond the GMC readback checks.
It then halted SDMA, checked idle, disabled both GMC contexts and exited 0;
SteamOS returned with watchdog bootstatus 0. Boot 26 passed the same ring test
but aborted during cleanup: Linux's `wait_for_idle` reads four engines
unconditionally. The adapter now bounds a wait around its instance-aware
`is_idle` method, preserving the direct-register range guard. Imported sources
remain unchanged. Hardware evidence is in `results/deck-20261103/boot26` and
`boot27`; Linux gpud regression checks pass.

Build with `python3 deck/build-gpu-probe.py --sdma-firmware PATH/vangogh_sdma.bin`.
The image includes the explicitly provided firmware under `/lib/firmware` and
runs `gpud deck-sdma-test --discovery /discovery.bin 0000:04:00.0`. Interrupts,
indirect-buffer tests, bulk copying, graphics rendering and GPU composition
remain pending.

Boot 28 extended this test with the unchanged Navi10 IH block, using the
captured OSSSYS 5.2.0 register bases. The adapter uses Linux's APU GTT-backed
interrupt ring and register-RPTR path. dross routed MSI to a bounded-wait IRQ
worker. The upstream SDMA indirect-buffer test passed its host write and
fence; one MSI notification reached the worker and decoded to the registered
SDMA trap handler. The worker joined before ring backing was released, both
GMC contexts disabled and the process exited 0. SteamOS returned with watchdog
bootstatus 0. The same `deck-sdma-test` command now includes IH and the IB test;
the earlier paragraph describes boot 27's narrower acceptance. Exact source,
image and camera evidence are in `results/deck-20261103/boot28`. Graphics-engine
initialization, bulk copying and GPU composition remain pending.

The previously captured Deck VFCT does pass the existing VBIOS parser: exact
`0000:04:00.0`/`1002:163f` selection returns a 45,056-byte ATOM image, header
`0x18c`, part `113-AMDAerithJ-005`. This is an offline check of the actual
firmware table; the ROM remains in the private results archive.

## Graphics and PSP acceptance

Boot 35 accepted Linux's unchanged GFX10 and PSP11 hardware blocks, the
unchanged RLC firmware decoder, and selected upstream queue/MQD helpers.
The native test initializes two graphics queues, eight compute queues, KIQ
and SDMA. All twelve indirect-buffer write/fence tests passed, including
doorbell-driven graphics and compute submission. The IRQ worker received
16 MSI notifications. GFX and SDMA stopped, PSP released its TMR and ring,
both GMC contexts disabled, and gpud exited 0. Exact source, firmware
manifest, image, camera evidence and CPU regression logs are in
`results/deck-20261103/boot35`.

The compatibility layer now supplies Navi10 doorbell assignments, an actual
BAR2 doorbell mapping, Linux queue ownership and MQD construction, and a
bounded KIQ register-write/wait operation. DPM, GFXOFF and MES remain
disabled. The PSP runner follows Linux's ring, TOC, TMR and firmware-load
order, checks completion/status, and limits each command to 500 ms. Firmware
payloads are copied into the private buffer only after the previous command
completes. The TMR stays allocated until the engines stop and PSP releases it.

Direct GFX firmware loading failed at PFP instruction-cache invalidation in
boots 29/31/32. A GFXOFF-disallow request in boot 30 also timed out; neither
that request nor the unsuccessful clock-ungating experiment remains in the
path. The cold-start direct-loader test in boot 33 failed earlier at SDMA.
PSP loading is therefore the accepted full-engine path. Boot 34 was staged
but never selected: a CPU check rejected the padded PSP header, corrected
before boot 35.

CPU checks cover the Deck's queue geometry and 128-bit queue bitmaps, the
captured CP/RLC firmware plus 42 invalid layouts, the ASD/TOC firmware plus
14 invalid layouts, and the actual RLC decoder's restore-list offsets.
Existing memory-address, SDMA-firmware and eleven Linux gpud regressions
also pass. Imported hardware sources remain byte-identical to the pinned
Linux baseline; hashes are in `linux/PROVENANCE.md`.

Build with `python3 deck/build-gpu-probe.py --graphics-firmware DIRECTORY`,
where the directory contains the nine captured `vangogh_*.bin` files for
SDMA, PFP, ME, CE, MEC, MEC2, RLC, ASD and TOC. This runs
`gpud deck-sdma-test --graphics --discovery /discovery.bin 0000:04:00.0`.
The test still has a process-scoped lifecycle. Persistent driver service,
four-level client address spaces, RADV initialization and GPU composition
remain pending; the display flip acceptance used CPU-filled pixels.

Boot 36 repeated all twelve PSP-backed engine/IB tests after a full SteamOS
shutdown and AC detach/attach. The cold start exited 0, received 16 MSI
notifications and returned to SteamOS with watchdog bootstatus 0. The direct
SDMA loader's boot 33 cold-start failure does not reproduce on the PSP path.

Boot 37 added client VMID 1 with sparse four-level page tables. PDEs use the
real GMC address/flag callback; VRAM leaves use the APU's physical VRAM base,
host leaves retain their IOMMU addresses, and executable flags are preserved
on Van Gogh. SI clears executable/PRT bits as its upstream GMC does. SDMA,
graphics and compute fetched IBs above 512 GiB and wrote to both host and
VRAM targets. Replacing a VRAM leaf with a host leaf then submitting again
wrote only to the new target. KIQ-backed GART invalidation was exercised by
allocating/retiring host buffers while KIQ was ready. The run received 20 MSI
notifications, disabled the engines/contexts and exited 0. Source and camera
evidence are in `results/deck-20261103/boot37`.

Clients have the high address range, as on Linux (`amdgpu_kms.c`, and
`amdgpu_gem_va_ioctl`). `AMDGPU_INFO_DEV_INFO` reports it, `Client::va` refuses
the hole and takes the top 16 bits off for the page tables, and IBs and packets
keep each address as the client wrote it. RADV's ray traversal needs this: it
rebuilds a node's address by setting those top bits. The startup test above
runs again at the start of the high range, where RADV keeps its 32-bit buffers.
Southern Islands translates 40 bits and has no high range.

The CPU table check independently walks high/last-page addresses, cross-leaf
mappings, physical and system entries, fragments, unmap and replacement. A
limited VRAM carve-out forces allocation failure and verifies existing
mappings survive without a partially mapped new range. It also checks SI's
two-level directory and VRAM-offset leaf format. Eleven Linux gpud regression
tests pass. That boot tested bounded bring-up; persistent serving and rendering were accepted later below.

## Persistent device lifecycle

Boot 39 accepted `gpud init --discovery /discovery.bin 0000:04:00.0`
through the normal Device interface. Van Gogh requires dross and an explicit
discovery capture; other IDs still pass the Tahiti guard. The retained device
owns every BAR, firmware, VBIOS, DMA and IRQ callback allocation until close.
The IRQ context is heap-stable, and close stops all queues and joins its worker
before releasing backing. Shutdown also checks GFX and the single SDMA engine
for idle with bounded waits.

The VBIOS clock table supplies the 100,000 kHz timestamp reference. Device
queries report eight active CUs, two RBs, APU memory, discovery IP versions and
the cached GB_ADDR_CONFIG register. The client allocator starts above the
64 MiB kernel reservation. This establishes the lifecycle and query adapter;
it does not establish RADV rendering or GPU composition. Eleven Linux musl
regressions and the real-VBIOS clock parser check passed. Boot 39 reran all
12 ready rings, observed 37 MSI notifications during its complete lifetime,
closed with result 0 and returned to SteamOS. Its exact image, source and camera
frames are in `results/deck-20261103/boot39` (console frame 65). Boot 38 used
the same image but its camera window missed the native boot, so acceptance is
based on the repeated cold power-cycle capture.

## RADV offscreen rendering

Boot 42 passed `oscar-vkcheck --bus 4` through `gpud serve`, the musl DRM
preload and Alpine 3.24 Mesa 26.1.6-r0 / Vulkan loader 1.4.347-r0. Actual
graphics submissions produced exact solid, clipped texture and desktop-pattern
pixels; overlapping-window, focus, drag, text and disconnect scenes matched
the software renderer within its one-code-value glyph blend tolerance. The
client exited 0 and its VM was retired. This is rendering correctness, not
physical desktop presentation or a throughput measurement.

The first image could query DRM but its loader could not open RADV: the RAM
filesystem had silently rejected RADV and LLVM above its writable-file quota.
Archive-backed file contents resolve that without increasing writable limits.
Boot 41's loader diagnostics, boot 42's exact image/source, package hashes and
camera frames 34–36 are in `results/deck-20261103/`.

## Physical GPU presentation

Boot 44 accepted the native private display channel. The existing Rust DCN
guard owns register access and bounded in-use/pending completion checks. The C
adapter shares staging, SDMA copy and alternating client VRAM allocation with
DCE6, but never calls DCE register sequences on Van Gogh. A failed upload or
restore retains backing. Successful firmware restore precedes buffer retirement.

`oscar-vkshare --bus 4` first passed 32 exact GPU frames in native Memory with
the original mapping and handle revoked (4096-byte import alignment). Then
`oscar-scanoutcheck` ran the actual GPU window server for eight seconds: 528
acknowledged application frames, 481 completed physical flips, trusted pointer
input delivered, both windows disconnected, and firmware restore acknowledged
by gpud and windowd. The LCD camera shows the two animated checkerboard windows.
The display is still in portrait firmware coordinates, rotated relative to
the Deck's usual landscape orientation.

The private protocol's final u32 is a completion identifier: DCE6 uses its
hardware frame counter; DCN uses a sequence incremented only after its bounded
flip proof succeeds. It is not a DCN hardware vblank counter or a frame-rate
measurement. Eleven Linux musl driver regressions passed. The exact image,
source, package manifest, camera frames and full SSH-retrieved kernel log are
in `results/deck-20261103/boot44`. Tahiti hardware was not retested.

## SMU clock policy and telemetry

`vangogh_pm.c` preserves the platform SMU firmware and queries its enabled
features. Van Gogh has no `EnableAllSmuFeatures` mailbox command. The adapter
requires the firmware's GFX DPM feature, transfers `TABLE_DPMCLOCKS` into a
pinned VRAM buffer, validates its bounds, and restores its GFX AUTO minimum
and maximum through the same messages as Linux's Van Gogh power policy.
The board still controls voltage, thermal protection, fan and power limits.
FCLK/SOC limits and active-display watermarks are preserved. GFXOFF, software
workload tuning profiles and platform S3 resume are not implemented. The
retained device lifecycle below is a separate hardware acceptance path.

Mailbox access and the shared transfer buffer are serialized by `pm.mutex`.
Each acknowledgement wait is bounded to 100 ms. An uncertain table transfer
retains its buffer until firmware acknowledges completion; shutdown refuses
to retire a buffer still owned by firmware. Metrics use the firmware-reported
interface version to select the unchanged legacy or v3 table layout. Sensor
queries expose actual GFX/memory clocks, temperature, load, APU socket power
and voltages. Device information reports the firmware's clock bounds.

Boot 50 accepted this path on firmware `0x063f0f00`, interface 3, enabled
feature mask `0x743693bf3ffedbd`: GFX AUTO was 200–1600 MHz, with a first
sample of 200 MHz and 54,500 mC. The graphics/compute IB tests, exact RADV
pixels and 32 native shared-memory GPU frames still passed. This proves
initialization and telemetry. Evidence is in `results/deck-20261104/boot50`.

Boot 51 accepted dynamic clock/voltage scaling with `oscar-dpmcheck --bus 4`
and concurrent `drminfo` sampling. The fixture owns no display surface: it
renders 32 overlapping 1280×800 solid draws per fenced submission for 15 s,
with 3 s of idle before and after. Every render has the renderer's 500 ms
fence timeout; the fixture stops if a completed frame takes 500 ms. Initial,
first loaded and final frames have complete exact-pixel checks, with nine
sample pixels checked on every intervening frame.

The fixture completed 8,794 loaded frames, with maximum full-frame time
4,757 µs and exact readback. Across 104 sensor samples, GFX rose from
200 MHz idle to 1040–1600 MHz under load, predominantly around 1380 MHz,
then returned to 200 MHz. Load rose from 0% to 79–100%; average APU socket
power rose from 2–3 W to 14–15 W and returned to 2 W. Memory clock samples
were 400/687 MHz, and the highest GPU temperature was 66,750 mC. This
confirms autonomous DPM while preserving firmware power/thermal policy;
it is not a before/after throughput measurement. Exact evidence is
`results/deck-20261104/boot51/dpm-load.txt` and
`results/deck-20261104/boot51/dpm-sensors-load.txt`, with source and image
archives in the same directory. Tahiti hardware was not retested.

Read-only bounded sampling through the existing DRM client, from an init.conf line that gives it a gpud
channel as `@NAME=gpu`, is available as:

```
GPUD_CHANNEL=bootstrap LD_PRELOAD=/usr/lib/libgpud_drm.so drminfo gpud sensors 120 250
```

The columns identify MHz, millidegrees C, percent, whole watts and millivolts;
power is the APU socket value. Failed queries print `err` followed by errno
and make the command exit unsuccessfully. A real render-node path may replace
`gpud` when comparing with Linux.

## Retained GPU hardware lifecycle

`gpud_vangogh_suspend` and `gpud_vangogh_resume` retain client VMs, page
tables, BOs, firmware objects, queue/MQD allocations and fence sequence
counters. They require the caller to exclude all requests and retirement,
and to acknowledge firmware scanout restore first. Suspend drains every
ring under one 500 ms deadline, stops SDMA then GFX, notifies SMU before
stopping RLC, unloads ASD/TMR and stops the PSP ring, disables interrupt sources,
stops IH, and disables GMC contexts. The persistent IRQ worker acknowledges
park before the first IP stop and retains its thread/context through resume;
the [IRQ park contract and acceptance](vangogh-irq-park.md) describe this
CPU exclusion boundary. The PSP stop keeps its
backing; `ring_destroy` would free an allocation needed on resume.

Resume restores NBIO remapping, GMC/GART, IH, PSP/TMR and IP
firmware, interrupt sources, SMU table/AUTO limits, GFX and SDMA. `in_suspend`
selects the upstream backed-up MQD path. Drained queue pointers/shadows
restart at zero while completed fences and their sequences remain intact.
Client VM roots are rebound by the existing per-submission VM flush.
Before accepting requests again, every retained ring must be ready, every
500 ms IB test must pass, and the IRQ worker must service a fresh MSI batch
within 100 ms.

The server's private supervisor opcode 2 and root-controlled `SIGUSR2` run
a suspend/resume cycle while holding its exclusive request gate. Live
display ownership causes `EBUSY`; clients and cleanup block during a cycle.
A partial transition failure keeps that gate and all backing indefinitely
for reset recovery. There is no automatic cycle at startup. The isolated
`oscar-gpucyclecheck --bus 4` fixture checks exact pixels, holds the same
Vulkan device and client VM idle for 12 s, then checks rendering again. Its
coordinator must observe successful cycle logs during the pause.

Boot 56 accepted an actual root-triggered cycle while the offscreen Vulkan
client remained connected. Suspend began at 20.751975 s and acknowledged
stopped queues/PSP/IH/GMC at 20.803361 s. After the cycle's 100 ms hardware
pause, all twelve resumed rings passed their IB tests and fresh MSI service
was observed; resume was acknowledged at 21.285860 s. The complete cycle
took about 534 ms, including that deliberate pause. The same Vulkan device,
BOs and client VM produced exact pixels before and after its 12 s idle wait.
Eight subsequent sensor queries succeeded at 200 MHz, 0% load and 2 W
average APU power. Evidence is in
`results/deck-20261104/boot56/gpu-cycle-log.txt`, `gpu-cycle-result.txt` and
`sensors-after-cycle.txt`, with the exact image/source in that directory.
Linux musl builds and 25 host regressions passed; Tahiti hardware was not
retested.

The trusted display endpoint survives an acknowledged Release. Every new
Acquire captures the current firmware surface under the request gate; Release
waits for pending copies, restores that surface, retires its buffers and drops
the MMIO guard before clearing live ownership. A failed restore retains the
lease and backing, allowing a bounded Release retry while rejecting presents
and new acquisition. A GPU cycle remains excluded until restore succeeds.
Init must retain and duplicate the trusted endpoint for successive owners.

Boot 59 accepted display reacquisition across the retained GPU cycle. The
first 800×1280 lease started at 25.469634 s, completed 528 composed window
frames and acknowledged firmware restore at 33.534091 s. The cycle ran from
36.883932 s to 37.418364 s while the same offscreen Vulkan client retained its
BOs/VM and produced exact pixels before and after. A fresh lease started at
59.190638 s, completed 526 window frames and acknowledged restore at
67.248068 s. Both scanout fixtures exited successfully. Evidence is in
`results/deck-20261104/boot59/native-log-late.txt` and
`results/deck-20261104/boot59/gpu-cycle-result.txt`.

These cycles do not enter S3, change PCI power state, park CPUs or restore a
DCN power loss. Those platform/display operations require separate
implementation and physical suspend/resume proof.

Sustained load exposed a remaining retained-cycle power-management limitation
in boots 61/65: the same fixture rendered about 9,200 frames before the cycle
with GFX near 1,600 MHz, then about 1,340 frames with GFX fixed at 200 MHz afterward.
Exact pixels and client/VM retention still passed. Firmware acknowledged AUTO
bounds, but that does not prove dynamic clock recovery. RLC reset (boot 63),
default-workload notification (boot 65) and GFXOFF initialization/disallow
(boot 66) candidates did not recover the behavior and were removed. Evidence
is archived in `results/deck-20261104/boot61`, `boot63`, `boot65` and `boot66`.

The lifecycle now follows Linux's PSP-loaded IP order: suspend SDMA, GFX,
then SMU/RLC; resume PSP firmware, SMU, GFX, then SDMA. Linux's
`amdgpu_discovery.c` registers those blocks in that order and
`amdgpu_device.c` traverses them backward on suspend and forward on resume.
The correction changes no mailbox contents, clock limits, reset operation or
cold-start sequence.

Boot 83 measured a repeatable partial improvement with that ordering. The
same 15 s fixture completed 9,109 cold frames, 6,721 after private suspend/resume,
and 6,582 after a second cycle through `SIGUSR2`, versus about 1,340 after
the previous lifecycle. Maximum frame times were 3,387, 3,952 and 16,890 µs;
every run passed exact readback. Connected Vulkan clients produced exact pixels
across both cycles, and display pause/resume checks passed on both sides of
the first cycle. This is roughly five times the previous post-cycle throughput,
with a remaining 26–28% deficit against the same boot's cold run.

Power recovery remains incomplete. Cold steady load averaged about 1,586 MHz,
897 mV and 14 W; post-cycle firmware metrics reported 1,600 MHz but about
700 mV and 7–8 W. Settled idle remained around 1,040 MHz and 4 W, compared
with 200 MHz and 2 W before the cycle. The SCLK sensor reads firmware's
`Current.GfxclkFrequency`, not an independent effective-clock measurement;
the reported 1,600 MHz does not establish normal clock/voltage behavior.
Evidence and exact source/binaries are in
`results/deck-20261104/gpu-order-1/`; its `boot83-analysis.json` records the
sample windows and raw files under `results/deck-20261104/boot83/`.
The musl build and 10 gpud plus 17 platform host tests
passed. Neither this retained engine cycle nor its throughput improvement
proves platform S3 or DCN power-loss recovery.

The existing `SIGUSR1` debug dump also queries the Van Gogh SMU under its
mailbox mutex. It compares `GetGfxclkFrequency` with fresh current/average
metrics, records enabled features and raw throttle flags, and labels clock,
voltage and temperature units. Ambiguous power/activity/sample fields remain
raw. Its four telemetry requests use the existing 100 ms response waits and
stop at the first error. It adds no normal-loop polling or policy writes;
startup before PM initialization skips the helper.

Boot 85 accepted five dumps around the same retained-client/window checks.
The hot steady sample at 89.300 s reported 1,600 MHz from the direct query,
1,600/1,599 MHz from current/average metrics, 700 mV, unchanged enabled
features and zero throttle flags. This rules out a stale current-frequency
field alone, while leaving the effective-clock/voltage discrepancy unresolved.
The cold/hot fixtures passed exact readback at 9,119/6,474 frames. Evidence is
in `results/deck-20261104/boot85/` and `gpu-smu-diag-1/`. The diagnostic does
not establish the cause or justify changing firmware policy.
