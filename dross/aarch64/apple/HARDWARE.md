# M2 Air hardware checklist

Target: hallow, 13-inch MacBook Air M2, J413/T8112, 24 GiB. Reviewed 2026-11-10
through `b6957cc3` on `port/apple-m2-20261110`. Status below describes native dross on
this machine. The [runbook](README.md) records evidence; the [bring-up plan](../APPLE-M2-PLAN.md)
records implementation phases. A checked item covers the stated test, not every
feature of that subsystem.

The next priority is accelerated rendering, including our wgpu API and shared
OpenGL/GLES support. Power management, audio, internal storage and Wi-Fi follow
in that order. Minimal GPU power and memory-protection work belongs in the GPU
track rather than waiting for complete laptop power management. The first
acceleration gate retains inherited panel scanout; full DCP control follows
separately.

## Working baseline

- [x] Tethered iBoot → m1n1 → native dross at EL1, preserving macOS. Native CPU
  paging remains 4 KiB.
- [x] AICv2, timer/FIQ, all eight CPU cores and cross-cluster IPIs. Native kernel
  checks cover user faults, scheduling, IPC and reclamation.
- [x] Oscar on the inherited 2560×1600 panel at scale 2, with 10-bit scanout
  conversion. All eleven packaged application entries have launched.
- [x] Built-in keyboard and trackpad initialization and owner interaction. The
  owner reported that the input test felt good; a camera capture shows an
  interactively launched Quake window.
- [x] Attached USB2 hub, RTL8153 Ethernet and SanDisk Cruzer through DWC3/xHCI
  with translated DART mappings.
- [x] USB ext4 write/read/rename/sync/removal, followed by an independent boot
  and exact 64 KiB readback. Temporary fixtures were removed. The delegated
  native file service uses `/dross-m2/home`; existing Deck files remain.
- [x] Wired ARP/ICMP, authenticated SSH, exact binary transfers, DNS and an
  internet HTTP download.
- [x] Scoped SMC reset operations for input, read-only temperature discovery,
  watchdog recovery, and bounded desktop sessions. The mixed two-minute run
  reported 112 temperature sensors, with the highest values 50.17–52.49.
- [x] Normal application close, checked launcher/session exit and clean external
  filesystem unmount with software QuakeGL running. A VM regression also proves
  that a departed launcher with a live renderer blocks the shutdown claim.
- [x] A bounded 30-minute desktop session and automatic return to m1n1. This does
  not establish a sustained file/network workload or resource-growth limits.

Remaining baseline acceptance:

- [ ] Complete the key/layout, modifier, repeat, two-finger scroll, click/drag
  and external USB HID matrix. Haptics and keyboard backlight are separate below.
- [ ] Exercise save/open and restart persistence from real applications.
- [ ] Test repeated cold/warm boots and longer mixed application, file and
  network sessions; measure resource growth, latency, idle power and temperatures.
- [ ] Complete unmapped/neighbor/cross-domain DMA fault tests. One denied MTP
  firmware write was contained while USB/SSH continued; that is a partial gate.
- [ ] Prove driver restart after quiescence. Current DART teardown quarantines
  mappings until reboot.

## Accelerated rendering

- [x] Identify T8112/G14G and firmware ABI 13.5.0; validate the six personalized
  reserved-memory regions through read-only native Memory handles. All 64 UAT
  context pairs and the handoff region were zero; calibration sizes match the
  pinned reference. Those inventory views deny write mappings.
- [x] Private zeroed 16 KiB allocations above 4 GiB, pins surviving a native
  child's exit and explicit quiescent reclamation. A separate capability gates
  fixed outer-shareable translation invalidation; allocation authority alone is
  denied. The early 64 MiB pin pool is not yet large enough for normal wgpu BOs.
- [x] Start ASC through its scoped control page and complete bounded PPL handoff.
  Post-start WB reads validate five inherited table pages and 333 leaves inside
  the grant. Root entries 0/1 are firmware-owned and index 2 is empty. No roots
  were published or RTKit endpoints started; mappings remained until full reset.
- [x] Compile the pinned native AArch64 Honeykrisp archive closure and verify the
  numeric C runtime in an ARM VM. The static link still lacks the AGX transport;
  these checks establish no native rendering.
- [ ] Add mailbox/RTKit service, owned UAT mappings and calibrated bootstrap graph;
  then scoped interrupts, GPU register queries and coordinated power controls.
- [ ] Implement the AGX hardware owner: firmware transport, initialization,
  command queues, events, fences, faults and bounded reset/drain.
- [ ] Enforce GPU address spaces and native Memory ownership through UAT, the
  GPU translation mechanism. Do not assume the existing USB/MTP DART authority
  alone protects AGX. See architecture questions 1 and 3.
- [ ] Build native AArch64 Mesa/Honeykrisp and prove a hardware-rendered target
  with checked pixels before exposing the backend to general applications.
- [ ] Run the existing native wgpu device/output API and its texture, depth,
  resize, synchronization and close fixtures; then real wgpu applications.
- [ ] Extend the shared native GL/Surfman path for M2 and run GL/GLES shader,
  framebuffer, threaded-context, resize and drain fixtures, then Servo workloads.
- [ ] Accelerate Oscar composition and presentation. Measure the complete
  render-to-display path before retaining performance options or extra backends.
- [ ] Test rejected work, client death, GPU faults and recovery without releasing
  memory that hardware may still reference.

The current Servo shell reference is `port/servo-browser-shell-20261110` at
`0da6d452`. Its `toolchain/native-gl`, `toolchain/gl` and Surfman adapter are
shared infrastructure. The D700 candidate uses Zink over RADV; those commits are
not integrated into this M2 branch. The first M2 candidate is the same context
boundary over Honeykrisp. Direct Asahi Gallium GL remains an alternative to
evaluate if needed, rather than an additional unproven supported backend.
[Zink](https://docs.mesa3d.org/drivers/zink.html) supplies GL over Vulkan;
[Mesa Asahi](https://docs.mesa3d.org/drivers/asahi.html) documents the GPU driver.

## Power management

- [ ] Battery capacity, state of charge, charging status, AC/MagSafe/USB-C power
  source and charge/discharge reporting through a restricted service.
- [ ] CPU frequency and idle states, P/E-core policy, and GPU clocks/power domains.
- [ ] Thermal sensor interpretation and policy, with measured idle and load behavior.
- [ ] Lid state, power-button events, wake sources and user-visible power policy.
- [ ] Coordinated suspend/resume across cores, timers, interrupts, memory
  translation, firmware services and all active device owners.
- [ ] Real shutdown/power-off and normal restart. The current watchdog reset
  is a development recovery path, not power-off support.
- [ ] RTC-backed UTC and time continuity across sleep and independent boot.
  Tethered loading currently supplies UTC from pinkerton.

## Audio

- [ ] Apple audio transport/DMA, clocking and codec control, adapted to native
  audio services rather than the existing Intel HDA hardware backend.
- [ ] Headphone output, jack detection/routing and volume.
- [ ] Internal speaker feedback, protection and DSP, including a fail-closed
  amplifier path when protection stops responding.
- [ ] Internal microphone capture and the AOP/processing path.
- [ ] Continuous playback/capture, mixing, cancellation, latency and application
  integration. Current native audio has a finite-clip bring-up protocol.

Speaker protection is part of the hardware contract. Asahi's
[audio documentation](https://asahilinux.org/docs/sw/audio-userspace/)
describes amplifier feedback, thermal protection and interlocks. A low-volume
test alone does not establish the protection path.

## Internal storage

- [ ] Native ANS owner with RTKit, NVMMU/SART controls and bounded queues/reset.
  The internal SSD is not an ordinary PCI NVMe device for driver integration.
- [ ] Read-only device/partition identification and hash verification.
- [ ] Partition-bounded block authority and an agreed dross data layout that
  preserves macOS, boot policy and Recovery.
- [ ] Writes, flush, reboot readback, independent filesystem checks and controlled
  interruption recovery on designated dross storage.
- [ ] Provide the dedicated dross data filesystem selected for initial internal
  storage. APFS file access is deferred; storage encryption remains a separate
  policy and implementation question.

## Wi-Fi

- [ ] Apple PCIe host, interrupt and DMA isolation support for the actual adapter.
- [ ] Chip/board firmware, calibration and regulatory configuration.
- [ ] Scan, join, authentication, credentials and radio control; verify supported
  security modes rather than infer them from another machine's driver.
- [ ] Existing OETH/Netstack3 data path, DNS/TCP/TLS and exact transfers.
- [ ] Reconnect, radio disable, power management and Bluetooth coexistence.

The [Deck Wi-Fi driver](../../../driver/wifi/README.md) targets Realtek RTL8822CE.
Its native services and network integration are references; it is not the M2
Broadcom hardware implementation.

## Other hardware and deployment

| Item | Current position and remaining work |
| --- | --- |
| Panel and DCP | Inherited scanout works. Add owned display control, brightness, blanking, mode/scale changes and recovery. GPU rendering and display ownership are separate tracks. |
| External displays | USB-C DisplayPort, detection, routing, modes and audio; define the initial monitor/dock combination. |
| USB3 and hotplug | Only the attached USB2 path has acceptance. Add PHY/ATC/role handling, hotplug/removal and both-port tests. |
| USB-C power and USB4/Thunderbolt | Power negotiation, roles, controllers and tunneled-device isolation need separate work. Preserve the development cable's role during tests. |
| Bluetooth | Confirm transport/firmware and provide pairing, reconnect and a capability-based service. HID and audio profiles have separate acceptance. |
| Webcam | Native ISP/firmware and camera service, capture formats and permissions. Pinkerton's C922 observes the screen; it does not exercise hallow's camera. |
| Video codecs | Decoder, encoder and ProRes are separate hardware/API tracks. Encoding is not implied by decoding. |
| Input refinements | Keyboard backlight, function/media keys, trackpad haptics, gestures, palm rejection and accessibility behavior. |
| Sensors | Ambient light, lid and other board sensors; inventory each before choosing interfaces. |
| Shared SoC buses | Reusable owners for clocks/PMGR, GPIO, I²C, SPI and SPMI as consumers require them. Avoid multiple drivers independently controlling shared register banks. |
| Independent boot and updates | Boot without pinkerton; versioned kernel/modules/firmware, update rollback and recovery. Keep macOS available. |
| Additional compute | ANE and AMX are later candidates if a supported workload needs them; not prerequisites for graphics or the desktop. |
| Touch ID and SEP | Separate security/firmware investigation. No biometric support is implied by the working power button or macOS installation. |
| Other M-series machines | Board-specific trees, firmware and physical acceptance. J413 results do not establish J415 or other SoCs. |

The [Asahi M2 feature inventory](https://asahilinux.org/docs/platform/feature-support/m2/)
is a reference for hardware blocks, not dross acceptance or a promise that every
listed feature has a reusable implementation.

## Architecture baseline and engineering work

The owner has confirmed the baseline in items 1, 2, 4, 5, 6, 7, 8 and 9.
Item 3 and the remaining implementation details are engineering work; concrete
hardware constraints or application ABI changes will come back for review.

### 1 GPU trust and enforcement

**Confirmed by the owner, 2026-11-10: “Trusted AGX owner; isolate applications.”**
The AGX hardware owner is a trusted native userspace service, following the D700
model. It owns firmware, UAT policy, queues and reset/drain. Applications receive
restricted GPU connections and buffer/queue operations; the service validates
requests and maps only authorized memory into each application's GPU address
space. Applications receive no GPU registers or arbitrary physical addresses.

The kernel retains capability checks, memory accounting and the protection and
lifetime mechanisms it can enforce independently. The AGX owner is part of the
trusted computing base; full isolation of that owner is not a prerequisite for
the first port. The remaining engineering work is to identify the exact
UAT/firmware boundary, minimize the owner's grants and prove application isolation
before accepting untrusted GPU workloads.

### 2 Vulkan and shared OpenGL

**Confirmed by the owner, 2026-11-10: “Accelerate apps first; retain current
scanout.”** The first acceleration milestone runs hardware-rendered wgpu and
OpenGL/GLES applications through the inherited panel path. Full DCP ownership,
brightness/modes and optimized presentation are follow-up work.

Reuse the existing wgpu API and the shared native GL/Surfman boundary. Port the
hardware backend and native ARM dependency closure; do not introduce a
Servo-specific graphics service or expose AMD/DRM details as a new application
ABI. A private Mesa compatibility adapter can differ from the public native API.
Acceptance still requires real GPU work, checked output, synchronization and
safe resize/close; retaining inherited scanout does not relax those gates.

### 3 GPU memory and presentation

**Engineering work; no additional owner decision is needed for the baseline.**
Preserve the native Memory/window and wgpu interfaces, with 4 KiB CPU pages.
The AGX backend must safely accommodate the GPU's translation granules, account
for padding and keep buffers alive until hardware finishes. Prove Honeykrisp's
import requirements rather than assuming the D700 import path works unchanged.

The accepted initial display path permits checked output and copies. Promote
import or direct presentation only after correctness and end-to-end benefit are
shown. A concrete application ABI change or an unexpected hardware constraint
would come back for review. The later DCP work also needs a portable display
boundary in place of the D700-specific private CRTC protocol.

### 4 System sleep and shared power ownership

The existing [PM request](../../abi/src/pm.rs) is a privileged x86 S3 boundary
carrying ACPI PM1 values, not a public application power API. The
[FDT backend](../../kernel/src/platform/fdt/pm.rs) rejects suspend. The Deck's
[private coordinator](../../user/system-pmcheck/POWER.md) already orders driver
pause/restore and models failures, but it is a hardware acceptance fixture with
fixed participants and ACPI stages.

**Confirmed by the owner, 2026-11-10: “Shared power service with platform
backends.”** One userspace service owns common policy and coordinates driver
quiesce/resume; platform backends implement ACPI or Apple entry/wake details.
Reuse the existing retention and failure rules. Add a
portable participant/dependency contract for quiesce, retained resources,
restore and thaw. Keep ACPI register values private to the x86 path and add an
Apple mechanism without changing the accepted x86 contract opportunistically.
The kernel remains responsible for CPU, interrupt and translation transitions;
device owners resume only after checked platform restoration. An uncertain
transition retains backing and capabilities until proven recovery or reset.

Keep raw SMC/PMGR ownership singular; battery readers and performance-policy
clients receive restricted operations. Lid, docked operation and idle policy sit
above that mechanism. Exact Apple wake sources and sleep-entry mechanics still
require hardware experiments.

### 5 Audio service and protection

**Confirmed by the owner: speaker protection is required.** It needs authority
to silence the amplifiers independently of an application's behavior, and must
participate in suspend and recovery.

The remaining point is engineering work, not another safety-policy decision.
The current [audio API](../../user/audiod/README.md) handles finite clips and an
HDA backend. Extend shared native audio toward continuous playback, capture,
mixing, cancellation and bounded buffer ownership, with hardware-specific
backends. Apple audio should use that common client contract. Concrete format,
latency and routing requirements can be established with the application and
hardware fixtures; they do not require choosing a separate Apple audio API.

### 6 Internal storage authority and data layout

**Confirmed by the owner, 2026-11-10: “Dedicated dross filesystem first.”** Initial
internal-SSD support targets a dedicated dross data filesystem, with APFS file
access deferred. Preserve macOS, boot policy and Recovery. Review the actual
partition sizes and concrete layout separately before allocation; this decision
selects no partition or size.

ANS/NVMMU/SART ownership may require a trusted controller component; expose only
approved block ranges to filesystems. Determine the enforceable register/reset
boundaries before calling that owner untrusted. Reuse the existing native
`fsd`/ext4 path as the initial implementation; a new filesystem is not required
for this hardware port. Storage encryption remains a separate policy and
implementation question.

### 7 Wireless control and credentials

**Confirmed by the owner: a common Wi-Fi control API across supported radios.**
Settings uses the common API for scan, join, disconnect and radio enable/disable,
including on the Deck and M2. A shared control service owns policy and restricted
credential access; each hardware backend implements the chip/firmware-specific
operations and authentication split required by its hardware. Ordinary
applications continue using the existing network service, without receiving
Wi-Fi credentials or raw radio controls. Reuse OETH for packet data.

### 8 Firmware and device recovery

**Confirmed by the owner: attempt safe local recovery after a driver failure,
leave a noncritical device offline if recovery fails, and reboot when a critical
device cannot be safely recovered.** Critical dependencies must be defined in
the platform graph. Ordinary peripheral failures do not automatically reboot
the whole machine.

Memory safety and retained ownership are engineering requirements. The current
[DART backend](../../kernel/src/platform/aarch64/dart.rs) retains backing until
reboot after teardown. Local restart needs a proven device stop/reset, revoked
old capabilities and a fresh ownership generation. Shared buses and coprocessors
need explicit dependency ownership. Uncertain DMA backing stays pinned even
when the affected device is left offline. The initial M2 implementation may
still need reboot recovery where local reset has not been proven.

The session watchdog currently proves that its feeder is alive, not that every
desktop service is healthy. Driver-health policy and escalation from local
recovery to machine reset remain part of this lifecycle work.

### 9 Independent boot and platform services

**Confirmed by the owner: normal installed boot must work without pinkerton or
the USB development cable.** Keep macOS available. Start with an external data
disk; internal installation is a later target. Tethered m1n1 remains a
development/debugging route.

Packaging, boot protocols and platform services are engineering work: provide
the kernel, native services, pinned firmware, trusted time, entropy, persistent
settings and update rollback. Keep firmware cohorts, extraction hashes and
compatibility in deployment metadata. Device discovery currently includes
J413-specific resource extraction in the kernel. Extend scoped device/bus
providers as consumers arrive. The permission to integrate useful Servo work is
recorded in the plan; integrate committed source with a matching tested build.

## Evidence and review

Primary evidence is `results/apple-m2/20261110-preflight/`: `apps-native-1/`
through `apps-native-3/`, `usb-write-native-1/`, `watchdog-native-3/`,
`persistent-native-1/` and `persistent-native-2/`. Source, firmware and artifact
hashes accompany individual runs. The owner input response is recorded in
`RUN.json`; it does not establish a complete key or gesture matrix.
