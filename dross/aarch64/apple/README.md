# M2 Air development setup

See the [hardware checklist](HARDWARE.md) for priorities, remaining acceptance and
recorded architecture decisions and remaining engineering work.

## Native progress

Current acceptance includes native wgpu/GL/GLES execution, the repeated
80-device GPU fixture, battery/lid reads, complete Wi-Fi topology/OTP, exact
firmware-asset coverage and a read-only PCIe DART inventory. The combined kernel
also passes the full desktop/GPU/power regression. Wi-Fi DMA/firmware startup
and association remain open. The fixed already-low audio timer and partial
read-only transport inventory pass; ADMAC/MCA require further power/ownership
work. Protected playback, system sleep and internal storage remain open. The paragraphs below record
successive bring-up tests; the checklist gives current acceptance boundaries.

On hallow, the EL1 kernel with 4 KiB CPU pages passes `rv-smoke` on one and
all eight physical cores, including user faults, timers, IPC and cross-cluster
IPIs. Oscar uses the inherited 2560×1600 framebuffer at scale 2. All eleven
packaged app entries have launched in native batches: Terminal, Notepad, Six,
Scrawl, Controls, Chat, Webb3, Lichess, Python, Doom and Quake. Quake was then
QuakeSpasm on Mesa softpipe, since retired for the native vkQuake on the AGX. Logged-out services
have not been authenticated.

USB1 hosts the attached Anker hub through DWC3/xHCI and translated 16 KiB DART
mappings. RTL8153 CDC-ECM passes ARP and exact ICMP payload echoes from 60 through
1514 bytes. Netstack3 supports key-authenticated SSH and hash-checked downloads
of 4 KiB, 64 KiB and 441,376 bytes. A native DNS lookup and HTTP download from
`example.com` also passed. No throughput claim follows from these checks.

The existing Cruzer partition 2 mounts as ext4. A scoped 16 KiB write, readback,
rename, fsync and removal passed, followed by a fresh read-only mount confirming
that the test directory was gone. The writable app profile pins filesystem UUID
`5427c868-97ce-40d8-8ada-0cab94b35735`; native app capabilities are confined to the
new `/home` directory. Existing Deck files remain in place. A 64 KiB
persistence fixture passed an independent boot/readback with its exact SHA-256,
then its temporary file and directory were removed. Port 1 now runs at SuperSpeed; replugging and port 0 are untested (see the hardware checklist).

MTP negotiates RTKit and reports keyboard, STM and multi-touch ready. J413
trackpad firmware is extracted locally from Apple's 13.5 restore archive and
checked against its BuildManifest digest and the expected output hash. Physical
input was exercised by the owner, who reported “felt great, well done”; the
physical capture also shows an interactively launched Quake window. Keyboard
layout, repeat, special keys, scrolling and haptics still need focused acceptance. The device-tree subset
is pinned in `j413-input.dtsi`. USB and MTP use separate DART domains. A deliberately
read-only trackpad upload caused a contained MTP DART fault while USB/SSH kept
working; the corrected read/write upload succeeds. Complete negative DMA tests
and recoverable driver restart remain open.

The native runner defaults to the loader's 60-second watchdog. Full desktop
bundles also support `--runtime SECONDS`: a narrowly scoped service feeds that
same watchdog, then asks init to stop applications, release the display and
unmount filesystems. Native captures prove this clean shutdown sequence; the
T8112 watchdog resets the machine without PSCI. Extended operation and SSH past
one minute have been demonstrated. Read-only SMC discovery found 112 temperature
sensors; the highest reported value during the two-minute mixed app/input run
ranged from 50.17 to 52.49. These are sensor observations, not an idle-power or
thermal-soak acceptance. DFU restore and suspend remain untested.

A 30-minute native desktop session completed and returned to m1n1. The QuakeGL
shutdown retest now captures checked application/display drain, clean unmount
and successful shutdown. Launcher asks applications to close normally; init
requires both acknowledgment and normal supervisor exit. A VM regression keeps
a renderer alive after launcher failure and verifies that shutdown is withheld.

The first native AGX probe validates read-only Memory grants for UAT root pairs,
inherited tables, handoff and m1n1's three calibrated firmware blobs. Firmware
ABI is 13.5.0; payload sizes are `0x421c`, `0x1884` and `0x12394`. All 64 root
pairs and the handoff region were zero. The probe checks denied write mappings
and records payload SHA-256 values; it neither starts firmware nor modifies GPU
state. That first probe establishes read-only access only.

The private allocation and maintenance path also passes on hallow: complete
16 KiB backing above 4 GiB is zeroed, survives loss of a child owner's handles,
and is reclaimed only by an authorized quiescent scope. Translation invalidation
has a separate capability and a fixed EL1 operation; allocation custody alone
does not authorize it. The identified M2 scope now has a fixed 1 GiB budget.
Native 64/128/256 MiB BO composition, full zero/pattern checks, exact trailing
16 KiB boundaries, rights intersection and explicit release pass on hallow.

A later bounded probe starts ASC and completes PPL handoff. Firmware creates
root entries 0 and 1 after startup; index 2 remains free. Five inherited table
pages and 333 leaves validate inside the granted reservation. The probe never
writes roots or starts RTKit, retains its views and returns through full watchdog
reset. This establishes a live adoption contract, not command completion or
rendering. Firmware I/O mappings belong to the trusted AGX owner's fixed board
policy; kernel interrupt controls must not be delegated as CPU MMIO to provide
those firmware mappings.

A subsequent native epoch publishes the owned context-0 tree and calibrated
bootstrap graph while preserving those inherited entries. Actual read-only GPU
queries report one cluster and ten enabled cores. RTKit v12 boots, and the two
DeviceControl consumers advance to 1 and 2 after Initialize and UpdateIdleTS.
Nine owned table pages and all backing remain pinned until full reset. Three
SSH captures complete, USB/input services remain ready, and m1n1 returns after
67.3 seconds. That run proves firmware control progress and submits no GPU job.
The first attempt faulted on an early GPU-core status read before any UAT
publication. That early access was removed. A separate read-only fault page now passes
when queried after an actual job event while the submission vote remains held.

The first native compute job also passes: owned VM1 has upper root zero, and
Mesa's compiled fill shader writes all 32 expected values while preserving both
16-byte guards. A firmware event and exact completion stamp agree. The owner
retains all backing and its submission vote until full watchdog reset. This is
real GPU execution, not yet Vulkan/wgpu/GL applications or rendered pixels.
The first paired unmapped guard probes were inconclusive because they expected
a hard fault. The copied firmware input actually enables shader soft faults
(`fault_control=0xb`): unmapped stores are silently discarded. A repeat validates
that input, the zero guard PTE, completion event/exact stamp and all 160 original
bytes unchanged; the valid control still writes its expected values. This is a
bounded shader-store check, not independent-VM or general firmware isolation.

Actual calibrated tables agree on a 1,398,000 kHz maximum and ten enabled cores.
The owner encodes the pinned 592-byte Mesa parameters with an independent C byte
comparison. A separate read-only capability returns physical-counter nanoseconds
from EL1; hallow samples pass a 10 ms elapsed-time check without changing EL0
counter controls. The full render and compute codecs pass source/layout checks,
and native Oscar wgpu binaries link through one guarded Honeykrisp provider.
The admission guard has executed in a CPU VM and rejects missing GPU authority,
including direct HAL enumeration.

The next native metadata gate passes two application VMs at an equal VA with
distinct 16 MiB + 16 KiB composed buffers. Idle unmap, timestamp-alias retention
and ordinary client Memory lifetime after owner release all pass. A real cached
owner buffer retires only after the FWCtl consumer and exact handoff state 2;
both VMs retire and the pending vote returns to zero. This run submits no GPU
job. Private page-table/dummy pages remain retained. Bounded software-row reuse
now passes CPU stress. UAT cache maintenance uses the kernel's actual
minimum CPU cache-line size, 64 bytes on hallow.

The restricted protocol now runs through the real hardware backend. Its native
client checks composed Memory, partial binds, timestamp aliases, unused
queue-context invalidation and idle VM close; dynamic backing, mappings, records
and client quota return to zero. An ordinary client mapping keeps its bytes
after owner release and a subsequent allocation.

A separate trusted harness runs five real compute jobs on two restricted
connections. Equal virtual addresses resolve to distinct backing; an unmapped
store aimed at the other VM's mapped page is discarded, its valid control
writes, and foreign BO-ID operations are denied. Both connections remain usable,
full 16 KiB guards pass and real output fences complete after command metadata
retirement. The harness parks with queues/VMs retained until watchdog reset.
This establishes bounded GPU-VM store protection, not read confidentiality,
general firmware isolation or post-job VM close.

A second harness repeats the five jobs and explicitly closes both queues,
application mappings, syncs, VMs and BOs, then checks and releases the ordinary
Memory aliases. Both owner realms retire independently; dynamic backing,
mappings, records, jobs and client quota reach zero. The current-slot guard is
unchanged. Static firmware and 29 table pages remain pinned until reset;
whole-owner shutdown and graphics-after-render close remain separate gates.

Hardware wgpu now passes 96 pixel-checked frames, 12 target-size cycles and three
device lifetimes on Apple M2. Texture, depth, BGRA, row-pitch and completion
checks pass; both renderer realms retire independently and dynamic accounting
reaches zero. The native wgpudraw app also animates in an Oscar window through
the existing CPU compositor/inherited scanout. Its repeat passes all three
bounded SSH captures while rendering. Earlier network startup/log-transfer
anomalies remain recorded; longer mixed use is still needed.

The shared GL/Zink/Honeykrisp path also passes actual hardware GL/GLES shaders,
framebuffers, resize and threaded-context tests, plus Surfman completed
snapshots, pack/PBO state and cross-thread transfer. Normal child exit and
independent dynamic resource retirement pass. This is bounded API acceptance,
not full GL/Vulkan conformance or a Servo workload claim.

Native accelerated Quake also renders its start world and HUD inside Oscar.
The real local protocol15 server and renderer use matching assets from a
read-only RAM ext4 service; all three timed SSH captures pass. The client logs
local packet sequence gaps, whose processing/queue cause remains open. This
run leaves the app and assets live until watchdog reset; orderly close, input
and sustained performance are separate checks.

Two native compatibility defects were corrected: ioctl output now maps READ
with WRITE under the existing permission ceiling, and device-ID lookup resolves
only the current delegated connection. Native CPU permission tests and actual
foreign-ID rejection pass. The private per-open adapter now completes 80 device
lifetimes and four pixel checks on one live connection. Dynamic state reaches
zero before process exit; that connection remains usable after a six-second
post-close observation interval.
Private page-table/dummy pages and the static firmware epoch remain pinned;
init refuses whole-owner shutdown until its stop proof is implemented.

The shared power service now reads hallow's actual battery/charger data through
the sole SMC owner, with two fresh generations and all eleven fields valid.
Its restricted multi-client provider and bounded observation watches now pass
two physical epochs, including independent queries and connection reuse after
a consumed timeout. Real charger transitions remain open; the shared coordinator
is CPU-qualified and Apple suspend remains unsupported. The scoped shared PMGR owner has real
I2C1/I2C3 force-on/readback evidence. GPIO-bank power is observation only.
The additive current-lid query also passes on hallow: one-byte MSLD metadata,
two independent open-lid samples, timeout reuse, four SSH captures and recovery.
The latest combined desktop also passes keyboard/trackpad startup and both
lid queries with69 local handles. Physical input recheck, lid transitions,
notifications and suspend/resume remain open.
Wi-Fi has a shared control/profile foundation, source-qualified Broadcom
firmware codecs. An initial read-only PCIe probe reports link down, and a
separate SMC query finds `gP0d` configured as an output with a low latch and
four-byte `ui32` metadata. The subsequent bounded cold-link carrier completes
the reset, power and clock sequence on hallow and observes link UP after398.79ms.
The first run correctly stops at the root bridge's unassigned bus numbers.
A subsequent version2 run assigns only tuple0/1/1, then reads actual
Wi-Fi`14e4:4433` and Bluetooth`14e4:5f71`, both PCI revision7 with BME off.
COMMAND/BAR/MSI/requester-route audits pass, as do three SSH captures and
installed-m1n1 recovery after67.15s. A version3 gate measures Wi-Fi BAR0 as64KiB
and BAR2 as16MiB, restores the exact inherited values with all COMMANDs0, and
passes whole-group audits, four SSH captures and watchdog recovery. Version4
assigns the measured BARs/windows with BME off, then reads raw ChipCommon
`0x10074387` (chip4387, backplane revision7) through a fixed RO page. Bluetooth,
MSI and requester routes remain unchanged; recovery passes. Three SSH captures
pass and one times out during key exchange. Core topology/OTP, PCIe/DART
transport, firmware and radio operation remain separate gates.
Asahi's J413 speaker thermal model and the native owner interlock run together
in a CPU guest. Actual audio inventory confirms the I2C pin/controller state
and asserted amplifier shutdown, including MCNT0/SADDR0 on both controllers;
it refuses controller initialization and codec transactions. The Apple audio transport, actual mute/timer and DSP paths are
still required before enabling speakers. See the [hardware checklist](HARDWARE.md).
Passive NCO clock math also passes40,983 comparisons with pinned Linux. The
[protection design](../../user/apple-audio/PROTECTION.md) explains the remaining
native feedback and independently enforced physical mute boundary.
A separate [controller-only gate](../../user/apple-audio/CONTROLLER.md) now
passes on hallow: four IMASK/reset stores,82 fresh power/pin admissions and
both controls`0x904`→`0x90f`, with shutdown/status/counts unchanged. Four SSH
captures and recovery pass; no codec transaction or speaker protection is claimed.

T8112 bootstrap now sends device grants through one bounded platform collection.
Init expands the collection without changing any child rights. A native CPU
fixture passes49 outer/32 inner transfers, yielding80 local handles while each
message retains the64-handle limit. The current grouped kernel/init also boots
on hallow with working USB Ethernet/SSH. The full desktop now boots with67 local
handles and passes standalone wgpu/GL/Surfman checks. Two independent boots also
pass concurrent animated3D plus File80, four pixel-checked frames, device close
and a six-second same-connection check. All14SSHcaptures and both recoveries pass.
Shared cleanup budgeting and exact retained-physical/table indexing reduce the
80-cycle phase from83.15s to15.18–15.20s, with maximum observed service polls19.1ms
instead of2.54s. Scalar validation, memory custody and original deadlines remain.
This is end-to-end fixture timing; sustained GPU clocks/throughput are unmeasured.
Failed unbounded and budget-only epochs remain archived, including the latter's
original500ms VmDestroy timeout. Static tables and the whole GPU epoch stay pinned.

The [desktop preparation helper](prepare-desktop-regression.py) now requires an
explicit qualified `--owner-build` record. `--power-lid-handoff` composes the
qualified sole SMC/power provider/reporter for a combined input/power regression.
That integrated69-handle boot passes MTP startup, lid queries and the full GPU
fixture with the latest platform kernel. Six SSH captures complete; the final
log transfer exceeds its8s observation bound after remote execution/kmsg finish.
The device returns to installed m1n1. This retains the open network-latency gate.

These are intermediate results. The owner's first milestone is the full desktop
with applications, USB and wired Ethernet; its core functions now have hardware
evidence, while longer mixed-use and recovery acceptance remain open. The second
is Wi-Fi and accelerated graphics; Wi-Fi, broader applications and the remaining
graphics lifetime/recovery gates are open. Keep the active checkout and required
integration inputs; remove consumed disposable builds while preserving evidence.

Evidence is in the primary checkout's `results/apple-m2/20261110-preflight/`.
`apps-native-1/` through `apps-native-3/` record the app batches;
`usb-write-native-1/` records the scoped USB write; `watchdog-native-3/` shows
application drain, clean unmount and reset; `appdata-native-1/` records the new
app-data directory; and `persistent-native-1/` records the writable desktop,
initial persistence fixture and internet check. `persistent-native-2/` records
cold readback/removal, extended SSH, SMC telemetry and owner input acceptance. Each run records source and
artifact hashes independently of acceptance.
`interactive-native-1/` records the 30-minute session;
`gpu-native-inventory-1/` records the native GPU-input check and QuakeGL shutdown
retest. `shutdown-audit/` records the positive and negative VM lifecycle checks;
`agx-protocol/` records boundary tests and 494 passive encoding comparisons.
`agx-memory-native-2/` records real private-memory and maintenance checks;
`agx-firmware-native-1/` records ASC/PPL handoff and preserved live tables.
`agx-protocol-bootstrap/` records versioned wire/layout checks, and
`c-numbers-vm-1/` records native ARM numeric-runtime execution. The RV smoke's
64-byte IPC heap-accounting failure also reproduces on the committed baseline;
its controlled comparison is in `private-dma-audit/`. Its cause remains open.
`agx-firmware-init-native-2/` records actual identity, owned UAT and RTKit control
progress; attempt 1 retains the early-read failure. `agx-service/` records the
restricted codec/lifetime/sync checks, and `native-agx-adapter/` records actual
C marshalling and the complete Honeykrisp CPU/static link. Neither is GPU-job
or application-isolation acceptance.
`agx-bo-native-1/` records large composed backing; `agx-compute-native-1/`
records the actual guarded GPU fill, and `agx-compute-deny-native-1/` preserves
the inconclusive first guard probe. `native-zink/` records the coherent GL/HK
CPU/link checks; `agx-native-rpc/` records real native envelope acceptance.
`agx-runtime-inputs-native-1/` records actual calibration and physical time;
`agx-client-vm-native-2/` records the idle VM/cache-retirement gate. Its first
attempt stopped on a fixture handle-name mismatch before creating a client VM.
`cache-minimum/final-2/` records the four-core cache-line/kernel smoke;
`agx-admission-guard-vm/` records the real native admission rejection.
`agx-native-broker/`, `agx-async-mutation/` and `agx-submission-plan/` contain
the CPU/native-kernel service gates. `native-gl/` contains actual software
GL/GLES/Surfman checks; `agx-full-compute/` contains full compute source vectors.
`agx-client-service-native-1/` records the real backend's metadata/lifetime gate;
`agx-quake-native-1/` records the actual accelerated Quake world and local server;
`agx-isolation-native-1/` records the five compute/store-isolation checks;
`agx-close-native-1/` records explicit post-compute client teardown;
`agx-wgpu-native-1/` preserves the adapter-discovery failure and
`agx-discovery-native-1/` narrows it to the DRM version query. The hardware returns
to installed m1n1 after each bounded run. `agx-service-fifo/` contains the
same-queue dependency-ordering regressions; `agx-uat-ownership/` contains bounded
software-ledger stress and complete desired-bind-set checks.
`power-integration/` records the restricted multi-client OPWR service;
`power-events/` qualifies bounded watches and their independent review.
`pmgr/` records the shared fixed-domain mechanism and native channel fixtures.
`audio-hw/native-3/` records actual pin/controller inventory and shutdown refusal;
`wifi-hw/native-1/` records the actual down link. `pinctrl/` and `wifi-link/`
contain source/CPU qualification for the reset/link owners. `platform-collection/`
and `platform-probes/build-3/` qualify the grouped bootstrap and combined kernel;
`radio-smc/native-1/` records real SMC metadata/state and watchdog recovery.
`wifi-link/bus-native-1/` records actual bridge assignment and both PCI functions;
`platform-probes/build-4/` qualifies its matching kernel. Audio clock/design
qualification and review are under `audio/protection-path-1/`.
`telemetry/native-1/` records the combined power-watch/audio inventory and its
late SSH timeout; `power-watch-report/native-1/` records the controlled power
repeat. `wifi-transport/native-1/` records exact BAR sizes and restoration;
`platform-probes/build-5/` qualifies its kernel. `desktop-grouped-regression/`
preserves the combined desktop failure and subsequent diagnostic work.
Its `native-index-1/`, `native-index-repeat-1/` and
`index-performance-acceptance.json` record the retained fix and repeated full pass.
`wifi-registers/native-1/` records actual chip access and its partial network
gate; `platform-probes/build-6/` qualifies the matching six-page profile.
`power-lid/native-1/` records actual current-lid queries.
`audio/controller-only/native-1/` records controller reset/configuration and its
matching source/CPU review under `audio/controller-configure-source-2/`.
`desktop-power/native-1/` records the combined69-handle desktop/power acceptance.

Target: `hallow`, J413/T8112 (`Mac14,2`), 24 GiB RAM, 1 TB SSD. Host: `pinkerton`
(`ms.tdf.sh`). On 2026-11-10, the online SSH node was
`hallow-1.camel-vibes.ts.net`; `hallow.tdf.sh` resolved to an offline identity.
Recheck the online node and machine model before using it.

Dross on hallow takes its wired and Wi-Fi addresses by DHCP. Reach it by name: `hallow-dross-1` on the tailnet once
tailscaled is up, or the router's DHCP name `hallow` (ask 192.168.0.1; pinkerton's own resolver sends a bare `hallow`
to MagicDNS). Scripts use `hallow_host.py`; run it to see what answers, or `hallow_host.py host|wired|wifi` for one
name or address. `HALLOW_HOST` overrides it.

The [plan](../APPLE-M2-PLAN.md) and [companion](../APPLE-M2-QUESTIONS.md) describe
the acceptance gates. The initial two probes stopped at the then-unsupported
AIC diagnostic; the platform, desktop and peripheral work above supersedes that
early checkpoint.

## Reserve and inspect

`hallow` is registered in gpuq as a whole-device controller resource on
`ms.tdf.sh`. Reserve it before native boot, disk changes or screen capture.
Release it after the device is safe. Build locally between hardware runs.

```sh
gpuq rules
gpuq --on hallow request 'M2 bootstrap' --est 30 --owner apple-m2-bringup
gpuq --on hallow wait TICKET
python3 dross/aarch64/apple/preflight.py \
  --host hallow-1.camel-vibes.ts.net --ticket TICKET \
  --out /Users/fairfieldt/dev/dross/results/apple-m2/RUN/inventory.json
```

The inventory helper checks `Mac14,2`, follows the mounted system volume to its
actual APFS physical store, and records resize limits, local snapshots, backup
state and selected USB properties. It does not modify disks or snapshots.

## Prepare pinkerton

The host needs Python, Git, Make, Homebrew LLVM, ImageMagick and dtc, and Rust with
`aarch64-unknown-none-softfloat`. The builder uses Rust's ELF linker so a separate
Homebrew `lld` installation is unnecessary.

```sh
python3 dross/aarch64/apple/host-setup.py
```

The default output is `dross/target/apple-m2/`; `--out` selects a task-owned build
directory. The script pins m1n1, its Python requirements and the upstream Linux
J413 device-tree sources, builds m1n1 and the DTB, compiles a proxy assembly stub,
checks the loader command, and writes `host-tools.json` with hashes. Source
`host-tools.env` from that output directory before running proxy tools; it sets
`LLDDIR` to Rust's bundled ELF linker. The DTB must still be personalized by
m1n1 on the target. Its source, venv and
binaries are disposable build output. Retain the manifest and build logs in the
primary checkout's `results/` before cleanup.

## Build the desktop

One command from `dross/` builds hallow's desktop: the AArch64 software desktop, J413's
drivers, powerd and the network settings, with Mesa built and the trackpad firmware
fetched once per tree.

```sh
cargo xtask image hallow --out DIR --quake-data DIR_WITH_PAK0
```

`DIR` gets `kernel.Image`, `desktop.bundle` and `image.json`; `init.conf` is in
`dross/target/hallow-image/desktop/`. `capture-network.py --inputs` takes a
directory under the checkout's top-level `target/` holding those three files. The
build uses the SSH test keys in `~/.config/dross/apple-m2-20261110/aarch64/` when
present, so the runners' `known_hosts` matches.

The desktop and qualification builders select J413 audio and AOP grants through
the typed boot profile member. [Profiles and native qualification](BOOT-PROFILES.md)

## Bootstrap hallow

Use the official [Asahi installer](https://alx.sh), selecting expert mode and
**Tethered boot (m1n1, for development)**. Name the new OS `Dross development`.
This allocates a 2.5 GB macOS stub; reserve 3 GB from the existing APFS container
to allow alignment and leave room for the initial bootstrap. Inspect the exact
size and resize limits before confirming. Keep the existing macOS installation,
data and system recovery partitions. Retain the installer's default supported
firmware choice for J413. See the [tethered boot guide](https://asahilinux.org/docs/sw/tethered-boot/).

The official v0.9.2 installer and production metadata were downloaded and hashed
for the first run. Its administrator prompt is handled locally on hallow.
Recovery authorization and the power-button sequence also require the owner.
The initial tethered-only choice avoids a separate backdoor-proxy configuration.
A source-tested [native m1n1 payload candidate](independent-boot.md) now avoids
a UEFI dependency; installed cold-boot qualification remains open.

At initial inspection, APFS reported that no shrink was possible despite about
189 GB free. Local snapshot `com.apple.TimeMachine.2026-11-07-105316.local` pinned
the container. The owner initially approved deleting that local restore point
after the backup, then instructed us to stop waiting for the backup and proceed.
Stop the active backup before clearing local Time Machine snapshots needed to
free the bootstrap space, and recheck the limits before resizing. Keep the backup
destination and macOS system snapshots.

The completed installation shrank the macOS physical store to 991,663,489,024
bytes, freeing 2,999,095,296 bytes. The APFS check passed. Three blocking local
Time Machine snapshots were removed; the backup destination and system snapshots
were retained. The new stub's volume-group UUID is
`9E9EFADF-6F2C-4202-AE43-7D91B8FAE3AD`; the original macOS volume group is
`EC920CB0-9E76-4A84-8FBC-2E361A771BA9`. Recovery owner authorization completed.
Installed m1n1 is v1.6.1, with the installer's macOS 13.5 firmware cohort.

## Native entry probe

Build the existing `rv-smoke` Image with `sh aarch64/build.sh rv-smoke` from
`dross/`. Start hallow's **Dross development** boot volume and identify the
m1n1 serial ports on pinkerton. The tested primary port was
`/dev/cu.usbmodemRP40JV9R5W1`, USB `1209:316d`; do not assume that path is stable.
Since 2026-11-13 hallow's stage 1 is dross's (`prepare_install.py`): it waits 5 s for a USB host, comes up as
`m1n1 uartproxy dross-gate` when the development cable is attached, and otherwise chainloads `dross/boot.bin`
from DROSSBOOT. Asahi's stage 1 identified as `m1n1 uartproxy v1.6.1`; `m1n1_installed.installed_proxy`
accepts both. To undo, run `restore-asahi.sh` from the install package in macOS and finish step 2 from
Startup Options (hold the power button from off without releasing; success ends "Installation complete!
Press enter to reboot.").

The following commands assume the host builder's default output directory and
an active hallow lease. Chainload the pinned m1n1 into RAM to match its Python
tools, then load the Image and upstream J413 DTB. m1n1 personalizes the DTB with
firmware memory reservations, entropy and framebuffer state before handoff.

```sh
export M1N1DEVICE=/dev/cu.usbmodemRP40JV9R5W1
source dross/target/apple-m2/host-tools.env
gpuq --on hallow run TICKET -- dross/target/apple-m2/venv/bin/python \
  dross/target/apple-m2/vendor/m1n1/proxyclient/tools/chainload.py -r \
  dross/target/apple-m2/vendor/m1n1/build/m1n1.bin
gpuq --on hallow run TICKET -- dross/target/apple-m2/venv/bin/python \
  dross/aarch64/apple/probe.py dross/target/dross-aarch64.Image
```

`probe.py` checks the Image header, local tool hashes, T8112 chip ID and watchdog
address. It arms the 24 MHz hardware watchdog for 60 seconds immediately before
handoff. Its exit means that m1n1 accepted the handoff; acceptance requires a
physical-screen capture and observed recovery. Ordinary m1n1 USB service ends
during native execution. The kernel-only Image runs `rv-smoke`; the initial
pre-AIC probe stopped at the missing GICv3 diagnostic. The original second run
returned to the installed v1.6.1 proxy 66.8 seconds after arming, including firmware
startup. Full desktop sessions use the same recovery watchdog and can request a
longer lifetime as described below.

Each new native run starts from a fresh installed proxy and RAM-chainloads the
pinned m1n1 again. Restart after a failed chainload or a proxy exception; do not
reuse partially modified boot-argument/ADT state. If software reset is trapped,
hold power to turn off, release it, wait five seconds, then press power normally.
This does not require repeating Recovery authorization.

To return to the existing OS, hold power from shutdown until Startup Options
appears and choose **Macintosh HD**. Holding Option changes **Continue** to
**Always Use**, which restores that volume as the default. See
[Apple's startup-volume instructions](https://support.apple.com/guide/mac-help/mchl82829c17/mac).
Keep the installed Dross development stub for later testing.

After the two probes, the owner booted Macintosh HD and LAN SSH verified macOS
26.5.1, the original volume group, Nix Store, the sealed system snapshot and
both Recovery containers. **Dross development remains the default** because
Always Use was not selected. The temporary `/tmp/dross-m2-bootstrap-20261110`
installer tree had already been removed by the reboot; installer logs were
retained in the primary checkout before shutdown.

## Attached devices and observation

The Anker A8380 hub exposes RTL8153 Ethernet (`0bda:8153`), currently configuration
2 on macOS, and the SanDisk Cruzer serial `4C530000270104204405`. Initial inventory
found a 128 GB Cruzer, an 8.6 GB `DROSSBOOT` EFI partition and a 119.4 GB Linux
partition. Identify it afresh before any future write; preserve the Deck files
and user data. A read-only mount attempt over SSH failed; `diskutil verifyVolume`
reported a macOS Files and Folders sandbox restriction. The later native read-only mount and directory listing succeeded; no repair
or formatting was performed. Port 1 now runs at SuperSpeed; replugging and port 0 are untested (see the hardware checklist).

The C922 on pinkerton provides physical-screen evidence:

```sh
gpuq --on hallow run TICKET -- sh scripts/deck-camera.sh \
  /Users/fairfieldt/dev/dross/results/apple-m2/RUN/screen.jpg
```

The cable carried the installed and RAM-chainloaded m1n1 USB proxies and two
native kernel transfers. DFU restore has not been exercised. Power and recovery
access must remain available during native iteration.

## Initial validation

Evidence: `results/apple-m2/20261110-preflight/` in the primary checkout.
The host builder completed on pinkerton, and the inventory helper confirmed
the model, physical store, snapshot limit and attached USB device configuration.
The existing native suite passed under HVF with one and eight CPUs, before and
after guarding `ICC_SRE_EL2` access by the architectural GIC feature field.
TCG boot tests passed with GICv3 at EL2 (four CPUs), and without GIC system
registers (one CPU reaching the expected unsupported-controller diagnostic).
The latter configuration hung before any diagnostic on the original kernel.

Both native runs used the same 770,464-byte Image at different physical addresses
(`0x80d200000` and `0x80ce00000`), with personalized FDTs at `0x805010000` and
`0x804bdc000`. The kernel's entry checks EL1 before enabling its 4 KiB page tables.
The screen showed 37 memory regions, about 23 GiB usable RAM, a 4 MiB initial heap
and the expected stop in interrupt initialization. The firmware surface uses
`x2r10g10b10`; the 10-bit console conversion is also covered by QEMU framebuffer
readback tests. Subsequent runs established AIC/FIQ, high MMIO, spin-table SMP and userspace
display, full application batches and owner-tested input, as recorded above.
The hardware checklist distinguishes those results from remaining acceptance.

## Standalone desktop storage

Hallow's normal desktop uses the internal `dross-data` partition (GPT GUID
`25F00017-230B-4A7B-8726-AF814DDFAA01`, ext4 UUID
`70bccb5d-3c54-44cf-b96e-ce82d70d6244`). One restartable fsd serves
`/disk/home`, `/disk/oscar`, and the private Wi-Fi, Bluetooth and settings stores.
The boot archive links `/system` to `/disk`, preserving existing machine state
and update staging paths. No existing filesystem is reformatted. macOS and
Recovery remain separate. USB storage is no longer a startup dependency.

The private direct Files endpoint for boot-update is rooted at `/`; the public
broker service remains confined to `/home`. Updates still use the existing
DROSSBOOT slots and rollback mechanism. Installed images have zero session
lifetime, so the RAM-test remote reach and silence resets do not apply.

Old USB UUID and formatting selectors are refused. Files left on the USB disk
are retained there; they are not silently moved or overwritten.
