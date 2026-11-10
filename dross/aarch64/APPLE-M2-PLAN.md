# Apple M2 Air bring-up plan

Review date: 2026-11-10. This is a source-based plan; subsequent native
hardware evidence is recorded in the [setup runbook](apple/README.md).
Both `origin/main` (GitHub) and `forgejo/main` were fetched and agreed at
`ab1e97ef338ec3eb32e7043712bcf6fe161d3b0c`. Work was prepared on
`plan/apple-m2-bringup-20261110` in a dedicated worktree. Implementation continues
on `port/apple-m2-20261110`; the original review preceded any kernel, firmware,
boot-policy or disk changes. See the [companion questions](APPLE-M2-QUESTIONS.md)
and the current [hardware checklist and architecture questions](apple/HARDWARE.md).

## Summary

Bring up the 13-inch MacBook Air M2 (`apple,j413`, T8112) as a new board backend
for dross's existing Rust, capability-based AArch64 kernel and Oscar userland.
Start with iBoot → m1n1 → dross's existing Linux-format Image plus a personalized
FDT and module bundle; use m1n1 for firmware initialization and development
loading, with U-Boot `booti` available for an installed boot path. Keep the kernel
at EL1 and retain 4 KiB CPU pages initially, subject to an early hardware probe.
First establish observable, recoverable single-core execution; then AICv2 IRQs,
timer/IPI FIQs and spin-table SMP; then capability-protected device access, DART
and ASC/RTKit. Run Oscar's software desktop on the inherited framebuffer and add
MTP/DockChannel keyboard and trackpad input before requiring accelerated graphics
or internal SSD storage. USB Ethernet and removable persistence can proceed in
parallel with input after the protection/power foundations; defer ANS2 storage
and Wi-Fi. A usable laptop additionally requires power, thermal and recovery
acceptance. Other M-series boards, AGX, suspend, audio,
camera, Thunderbolt/USB4 and SEP are subsequent milestones, each requiring its
own physical evidence.

## Current priorities and remaining work

Owner update, 2026-11-10: accelerated rendering is the next priority. The first
milestone now has physical evidence for the eight-core EL1 kernel, Oscar and all
eleven packaged app entries, built-in keyboard/trackpad interaction, USB storage
and wired Ethernet. USB data survives a reboot with its exact SHA-256; native
DNS/HTTP and authenticated SSH work. Longer stability, failure recovery and
application-specific acceptance remain open. See the runbook for exact evidence.

| Priority | Work | Acceptance |
| --- | --- | --- |
| 1 | AGX firmware/service, UAT/address-space protection, queues and synchronization; native AArch64 Mesa Vulkan; existing wgpu API; shared GL/GLES and accelerated composition | Hardware-checked rendering, textures/depth/compute as required by actual clients, imported native Memory lifetime, resize/close and fault containment; real wgpu apps and Servo GL fixtures. No software adapter may satisfy an acceleration gate. |
| 2 | Battery/charging, CPU/GPU clocks, idle, lid and sleep/wake, shutdown | Measured power/temperature behavior, correct battery state, repeated clean suspend/resume and recovery. Minimal GPU power prerequisites belong in priority 1; broad laptop PM does not block its first offscreen render. |
| 3 | Audio output/input, headphone routing and speaker protection | Checked audio service integration, playback/capture and recovery on each actual endpoint. Speaker drive requires the protection path. |
| 4 | Internal ANS storage with RTKit, NVMMU/SART and bounded block access | Read-only identity/hash first; designated test storage for write, flush, reboot readback and interruption recovery. Preserve macOS/APFS. |
| 5 | Wi-Fi PCIe/firmware/driver and Netstack3 integration | Association/authentication, DNS/TCP/TLS, reconnect and sustained transfers; coexistence/power tests follow. |

The graphics integration reference is the current Servo shell branch
`port/servo-browser-shell-20261110`, reviewed at `7c0644df`. Its shared native GL
and Surfman interfaces are separate from Servo. D700's candidate hardware path
uses Zink over RADV with explicitly delegated GPU authority and checked drain.
Investigate the same boundary over Mesa's Honeykrisp for M2; direct Asahi Gallium
GL is a separate candidate if that integration does not meet the workloads.
Retain only demonstrated paths. The D700 work is reference code, not M2 hardware
acceptance, and its ARM64 native GPU closure still needs porting.

Additional platform tracks: brightness/backlight and external displays; USB3,
hotplug and USB-C roles/power; Bluetooth; webcam; video decode/encode; keyboard
backlight/function keys and trackpad haptics; autonomous boot/update packaging;
and repeatable stability, DMA-fault and driver-recovery tests. GPU rendering and
DCP display control are distinct: use the inherited panel for the first checked
GPU output, then prove accelerated presentation separately. Internal ANS, Wi-Fi
and a complete DCP implementation are not prerequisites for that first render.

## Confirmed setup

The owner confirmed these choices on 2026-11-10:

- Target: `hallow`, the 13-inch M2 Air; development and recovery host: `pinkerton`.
- Start the kernel at EL1 with RAM-loaded apps. Loader-side EL2 setup remains
  necessary; a persistent EL2 monitor is not a product requirement.
- Initially no custom-OS boot environment was installed. A small internal bootstrap
  installation is authorized, while preserving the existing macOS installation
  and user data. Inspect the actual layout before choosing its allocation.
- Reuse the Deck's Anker A8380 USB/Ethernet hub and, if suitable after inspecting
  its contents and current use, its SanDisk Cruzer. Start with them attached at
  boot; target USB Ethernet and external persistence before Wi-Fi or ANS2.
- GPL code reuse is acceptable: the project will move to GPL before public
  release. Keep exact source, license and firmware provenance; this planning
  change does not itself relicense the repository.
- AGX uses a trusted native userspace hardware owner, following the D700 model.
  Applications receive restricted GPU connections and authorized buffer mappings;
  application isolation remains an acceptance requirement. Full isolation of the
  hardware owner is not a prerequisite for the initial GPU port.
- The first acceleration milestone targets hardware wgpu and OpenGL/GLES
  applications using inherited panel scanout. Full DCP ownership, brightness,
  mode control and optimized presentation follow separately.
- Initial internal-SSD support targets a dedicated dross filesystem. APFS file
  access is deferred. Preserve macOS and Recovery; review the concrete partition
  layout separately before any allocation.
- Use one shared userspace power service with platform-specific backends,
  retaining the existing Deck coordination/failure rules where applicable.
- Speaker protection is required for internal speaker support.
- Integrating useful committed Servo work into this branch is authorized.
- Wi-Fi scan/join/disconnect/radio control uses a common API across supported
  hardware, with restricted credential access and private hardware backends.
- Attempt safe local recovery after driver failure. Leave a noncritical device
  offline if that fails; reboot when a critical device cannot safely recover.
- Normal installed boot must work without pinkerton or the development cable,
  preserving macOS. Start with external data storage; internal installation is
  a later target.

The [Deck hardware notes](../deck/README.md#hardware-and-recovery) identify the
hub's RTL8153 (`0bda:8153`) and the Cruzer serial `4C530000270104204405`, FAT UUID
`1E41-5AEB`, label `DROSSBOOT`. Those are identification hints to recheck, not
permission to erase existing files. Coordinate the Deck handoff under its
[controller reservation rules](../stability/HARDWARE.md#controller-reservations-five-and-deck);
do not detach its hub during a running dross session.

## What the current code gives us

Paths below refer to the reviewed main SHA, not an older arm64 branch.

| Area | Existing implementation | M2-specific work |
| --- | --- | --- |
| Entry and memory | `kernel/src/platform/aarch64/mod.rs`, `map.rs`, `board.rs`; relocatable Linux Image, EL1/EL2 entry, FDT RAM/reservations, framebuffer console; `platform/fdt/{boot,memory}.rs` handle initrd modules and entropy | Separate Apple entry setup from the unconditional `ICC_SRE_EL2` GIC access. Audit EL2/VHE state and timer/FIQ routing before dropping to EL1. Consume m1n1's final FDT rather than a static DTS or raw ADT. |
| MMIO | `arch/aarch64/paging.rs::map_mmio` returns an alias only below 1 GiB | Add bounded mappings for the high Apple register ranges, explicit cache/device attributes and nonposted accesses where required. RAM begins around `0x800000000`; AIC is around `0x23b0c0000`, both described by the handoff. Do not blanket-map physical holes. |
| Interrupts | `platform/aarch64/irq.rs` requires GICv3; `devices.rs::interrupt_of` assumes GIC cells and adds 32; binding table has 1020 entries | Select GIC or AIC from compatible strings. Implement AIC event/mask/ACK and interrupt-controller-aware FDT decoding. Apple sources include numbers above 1020. Preserve `IRQ_BIND`/`IRQ_ACK` ownership semantics. |
| FIQ and scheduling | `arch/aarch64/trap.S` sends FIQ to fatal kind 2; `context.rs` masks/unmasks IRQ only; `generic_timer.rs` uses CNTV | Implement guarded FIQ entry for kernel and user, pending-source demultiplexing, timer routing, fast IPIs and consistent IRQ+FIQ masking in scheduler/idle/critical sections. This is more than adding an AIC MMIO driver. |
| SMP | Shared `platform/fdt/boot.rs` already has per-CPU stacks, MPIDR IDs, bounded startup and late-CPU handling; AArch64 `Hooks::start` calls PSCI | Add `enable-method = spin-table` and `cpu-release-addr`. Use a physical trampoline with MPIDR-to-start-context lookup: m1n1's release path supplies zero arguments, unlike PSCI's context argument. Reserve release/holding-pen memory; clean caches, publish with barriers and send SEV. |
| Protection | `platform/fdt/iommu.rs` returns unsupported; `syscall.rs::DMA_ATTACH` takes a PCI BDF; coherent physical DMA is delegated only for virtio | Add SoC device/stream authority and a DART backend. Do not disguise a DART stream as a PCI BDF or grant all Apple drivers unrestricted physical DMA. |
| Devices and display | `platform/aarch64/devices.rs` exports virtio resources and an allocated virtio framebuffer; `board.rs` recognizes only 8-bit RGB/BGR simplefb formats | Export the inherited firmware framebuffer to init/windowd with appropriate memory attributes and an exclusive owner. Support the actual format, including m1n1's possible `x2r10g10b10`, with conversion at scanout if needed. A kernel console is not yet an Oscar display capability. |
| Oscar | `aarch64/build-desktop.py` builds native apps, unixd/musl, fsd, broker and software compositor, but wires disk/network/seat/display to virtiod | Add a J413 profile that composes existing services with Apple drivers. Keep the OSCR, seat, block and OETH protocols. Start with RAM-loaded modules and a minimal desktop; add the full app closure after hardware works. |
| Boot/recovery | `boot/src/main.rs` builds x86 page tables; AArch64 power paths call PSCI; FDT suspend is unsupported | Do not treat the current UEFI loader as portable. Add an Apple watchdog/reset path and later SMC shutdown. Verify a recovery route before unattended iteration. |

`aarch64/README.md` has a stale paragraph claiming fixed placement and no EL2
entry; the earlier section, actual entry code and layout validation already
support relocation and EL2 entry. Correct that paragraph with the board split.
Existing ARM acceptance is QEMU/HVF/TCG evidence, including execution on an M2
host; it does not prove a bare-metal M2 boot. The existing `user/dwc3d` is an
unvalidated Qualcomm device-mode implementation, not a ready Apple USB driver.

## References and how to use them

Reference heads observed during this review:

| Source | Revision |
| --- | --- |
| AsahiLinux/m1n1 `main` | `cf37927d6bf47c502136e7d2c9e61f946b0b8745` |
| torvalds/linux `master` | `067c5c24cef23d913b67eaaf71ae67e7169a6620` |
| aurora-silicon/linux `integration/aurora` | `fc0a069587a6588426d9d9a87b6ad45389ef629d` |
| aurora-silicon/aura HEAD | `fb8e368c3df1622f029ffe5c5a1e49f56dee0485` |
| petitstrawberry/scarlet-project-applesilicon HEAD | `4af1d6c2b0152da6bed99f2364f169930aadba7f` |

These are research pins, not a tested bootloader/kernel/firmware combination.
Pin the actual combination and file hashes in every hardware run manifest.

| Reference | Purpose |
| --- | --- |
| [m1n1 Linux loader](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/tools/linux.py), [FDT preparation](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/kboot.c), [SMP](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/smp.c) | Real loader contract, memory carveouts, entropy, framebuffer and secondary release addresses. |
| [Linux arm64 boot ABI](https://docs.kernel.org/arch/arm64/booting.html), [m1n1 raw-image protocol](https://asahilinux.org/docs/sw/m1n1-dev-guide/) | Distinguish dross's Image entry (`x0 = FDT`) from m1n1's own raw entry at `+0x800` (`x0 = Apple boot_args`). |
| [OS interoperability](https://asahilinux.org/docs/platform/open-os-interop/), [m1n1 user guide](https://asahilinux.org/docs/sw/m1n1-user-guide/) | Boot policy, boot volumes, firmware provisioning and tethered iteration. |
| [J413 board DTS](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-j413.dts), [T8112 SoC](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi), [shared board description](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-jxxx.dtsi), [PMGR domains](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-pmgr.dtsi) | Address, interrupt and dependency baseline; loader-filled fields must not be treated as real machine values. |
| [Linux AIC](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/irqchip/irq-apple-aic.c), [SMP notes](https://asahilinux.org/docs/hw/cpu/smp/) | AICv2 IRQ/FIQ/IPI behavior and raw CPU startup. PMGR `+0x34000` is a lower-level reference, not the initial spin-table implementation. |
| [DART](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/iommu/apple-dart.c), [page-size discussion](https://asahilinux.org/docs/sw/broken-software/) | T8110-family DART, stream groups, translation granules and invalidation. Separate CPU pages from device translation granules. |
| [Mailbox](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/mailbox.c), [RTKit](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/rtkit.c), [SART](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/sart.c), [ANS NVMe](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/nvme/host/apple.c) | Firmware handshakes, shared-memory lifetime and storage-specific DMA controls. ANS needs NVMMU and SART, not simply the PCI NVMe driver plus DART. |
| [Aurora J413](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/arch/arm64/boot/dts/apple/t8112-j413.dts), [DockChannel HID](https://github.com/aurora-silicon/linux/tree/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/hid/dockchannel-hid), [Apple display](https://github.com/aurora-silicon/linux/tree/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpu/drm/apple) | Downstream MTP input/firmware and DCP details absent from the upstream baseline. Cross-check the actual firmware; do not import the entire integration tree. |
| [M2 input architecture](https://asahilinux.org/2022/07/july-2022-release/), [M2 feature status](https://asahilinux.org/docs/platform/feature-support/m2/), [subsystem documentation](https://asahilinux.org/docs/platform/subsystems/) | Hardware dependencies and distinction between upstream and downstream support. |
| [Scarlet](https://github.com/petitstrawberry/scarlet-project-applesilicon), [M2 bare-metal experiments](https://reflexive.space/apple-m2-bare-metal/), [Aura](https://github.com/aurora-silicon/aura) | Secondary references for Rust driver boundaries, small CPU experiments and alternative loader work. They are not dross acceptance evidence or required runtime dependencies. |

The reviewed repository is MIT licensed; the owner has approved GPL reuse and
a transition to GPL before public release. Retaining an MIT-only implementation
is therefore not a constraint on this port. Record exact file/revision licenses
when borrowing implementation: the inspected Linux DT/mailbox/RTKit/SART files
offer MIT alternatives, while AIC, DART, ANS and Scarlet carry GPL notices. Current
m1n1 source also has GPL-2.0-or-later notices; do not assume older descriptions
of the whole project as MIT still apply. Keep bootloader distribution provenance
separate from decisions about incorporating code into dross. The
[Asahi AI policy](https://asahilinux.org/llm-policy/) governs material
contributions to that project; it is not a substitute for a file-license audit.

## Development phases and acceptance

### 0. Establish the machine and boot contract

Inventory `hallow`'s J413 identity, RAM/SSD configuration, installed firmware and
current boot volumes. Verify `pinkerton`'s recovery prerequisites, the physical
data cable/port and the ownership/reservation method. Prepare a bounded
test/recovery runbook and a concrete minimal internal bootstrap layout that
preserves macOS and its data within the authorized scope. Capture the personalized
FDT, supported CPU registers, memory reservations, framebuffer format and
available console routes. Retain
private machine dumps with secrets redacted from reusable fixtures. Pin m1n1,
DT sources and firmware as one tested cohort.

Choose Linux Image entry and the existing `DROSSRV1` module bundle in the FDT
initrd range. For development, adapt m1n1's `linux.py --compression none` loader;
for autonomous boot, use its payload path or U-Boot `booti` while retaining the
same ABI. Do not add an arm64 UEFI port merely to get the first boot.
The loader may read payloads from external USB before handoff; dross still needs
its own USB driver for access after handoff. RAM-loaded execution is the first
milestone regardless of where the loader reads the bundle.

**Acceptance:** a known-good payload boots repeatedly, logs can be retrieved,
and an intentionally failed payload can be recovered to the existing OS. The
handoff manifest records entry EL, cache/MMU state, DTB and bundle ranges,
fresh entropy source and framebuffer details. No destructive storage test is
needed. QEMU native, Unix and controller checks are recorded on the exact
baseline before shared code changes.

### 1. Observable single-core execution

Split board-specific entry/IRQ/CPU-start/reset hooks while keeping shared arm64
mechanisms. Avoid GIC accesses on Apple. Add high-address MMIO mappings,
reservation validation, an Apple UART backend where a real output path exists,
and framebuffer logging with the actual pixel format. Keep a bounded in-memory
log as another diagnostic source; ordinary m1n1 USB proxy operation is not
assumed to survive a bare-metal handoff.

Probe EL1 execution, 4 KiB TTBR0/TTBR1 translations, data/instruction cache
maintenance, exception vectors and generic counter access. Audit HCR_EL2,
Apple VHE behavior, FIQ routing and timer controls instead of treating QEMU's
EL2 success as sufficient. If that probe fails, resolve the entry contract
before building peripheral drivers. Keep fresh entropy mandatory.

**Acceptance:** repeated cold/warm boots print the source ID and machine model,
reach the allocator and report deliberate synchronous faults; reserved memory,
framebuffer and holding-pen regions are never allocated or cached under a
conflicting alias. High MMIO mappings work without granting them to apps.
Missing/short entropy fails closed. Existing GIC/QEMU layouts still pass.

### 2. AICv2, timer FIQs and all eight CPUs

Implement separate external IRQ and FIQ dispatch, AICv2 acknowledgement/masking,
timer demultiplexing, fast IPI delivery and source range discovery. Teach FDT
interrupt parsing about controller bindings, inherited parents and multi-entry
properties. Check FIQ-safe scheduler masking, guarded stacks, idle wakeups and
unexpected-source handling. Reuse the generic timer's deadline policy.

Bring up one secondary first, then the enabled efficiency and performance
cores via m1n1's spin tables. Retain bounded startup/late-arrival handling from
the shared boot code. Keep scheduling policy simple; heterogeneous-core tuning
needs measurements later.

**Acceptance:** native capability/IPC/memory tests and Unix/controller suites
pass on one and eight physical cores. Every CPU receives timers and IPIs;
cross-cluster rescheduling, affinity, idle stealing, TLB coherence, copy-on-write,
process exit/reclamation and FP/SIMD context switching are stressed. Wired IRQs
remain masked until the owning driver ACKs; unauthorized binds fail. Timer/FIQ
storms and lost idle wakeups are absent in a recorded bounded soak. Kernel
bring-up is complete only after repeatable reboot/recovery, not a single log line.

### 3. Device capabilities, DMA protection and firmware services

Agree a narrow device-resource contract: translated MMIO windows, IRQ source
authority, controller/stream groups, DMA allocation/map/unmap and explicit
power dependencies. Keep AIC, CPU control and DMA enforcement privileged. Put
device policy and ASC/RTKit clients in userspace; grant a trusted platform/power
service only the PMGR/SMC ranges it needs. Shared controller instances have one
owner and mediate their clients.

Implement T8110-family DART for the actual J413 instances. Read hardware page
size/aperture parameters. Initially preserve 4 KiB CPU VM and allocate dedicated,
pinned, zeroed, aligned device buffers in complete DART granules (typically
16 KiB), with whole-granule ownership. Do not round arbitrary 4 KiB user
mappings outward into neighboring allocations. Validate coherency per device;
provide synchronization where necessary. Retain required firmware/display DMA
mappings until an explicit takeover; do not reset every DART indiscriminately.

Build a reusable bounded ASC mailbox/RTKit layer: version negotiation, endpoint
discovery, shared buffers, crash reporting, timeout, shutdown and restart.
Add minimum PMGR dependency sequencing and SMC support, including MTP reset
GPIO operations needed for the input phase. Define SART/NVMMU mediation for ANS
separately; ANS is not behind the same DART contract.

**Acceptance:** unmapped DMA faults, one device cannot access another's buffers,
partial-granule/unauthorized mappings fail, and driver termination quiesces DMA
before buffers are reused. Firmware handshakes time out cleanly and restart
without stale mappings. Adjacent 4 KiB allocations stay private during a 16 KiB
DMA test. Display scanout survives other devices' initialization. This is the
gate before enabling new bus masters or calling a userspace driver isolated.

### 4. Interactive Oscar on the internal display

The framebuffer path and minimal app bundle can be prepared during phases 2–3.
Pass the inherited framebuffer through the existing `display` bootstrap
interface; give its owner sole scanout responsibility and stop normal kernel
console writes once windowd owns it. Preserve Oscar's XRGB canvas format and
convert at presentation when the physical surface differs. Test native panel
geometry, stride, usable area and UI scale instead of carrying over QEMU's
1280×800 defaults. No DCP modesetting or AGX is required if inherited scanout is
stable.

After phase 3, implement MTP/ASC/RTKit/DockChannel HID and the J413 trackpad
firmware/reset sequence, publishing ordinary Oscar seat events. This is the
M2 input path, not M1 SPI or generic USB HID. A scripted input fixture may
exercise the compositor first, but does not satisfy physical-input acceptance.
If inherited scanout cannot remain stable, a minimal DCP takeover moves onto
the critical path and requires its own firmware-version contract.

**Acceptance:** physical keyboard typing, modifiers, pointer movement, click,
scroll and focus work in Terminal and Notepad; launch/close/relaunch exercises
the broker and window cleanup. Pixel patterns prove color/stride conversion,
and a photographed/video-recorded desktop remains correct under repeated
updates. A RAM-backed session is explicitly temporary; it is not persistence
acceptance. The first interactive Oscar milestone ends here.

### 5. USB development link and removable persistence

Begin this track alongside phase 4 once phase 3's DMA and power contracts are
ready. The initial setup is the boot-attached Anker A8380 dock and SanDisk
Cruzer from the Deck. Its notes record physical hub enumeration, Cruzer capacity
reads and Ethernet traffic through RTL8153 configuration 2 (CDC-ECM). Reuse that
existing driver path; a Realtek vendor-mode driver is not an initial dependency.
These are Deck results, not proof of the M2 controller path or USB2 operation.

Implement the minimum Apple PMGR/Type-C/PHY/DWC3 host path needed for one port,
starting with USB2. Adapt the existing xHCI/usbd stack to platform MMIO, wired
IRQs and DART-protected DMA. Its PCI discovery assumptions are not the Apple
controller interface. Recheck the adapter's descriptors at the selected link
speed and retain the existing OETH and block service protocols. Identify the
Cruzer by serial/UUID, inspect its contents, and preserve the Deck boot files
and any unique data before assigning a scratch filesystem or region. Never use
a remembered disk number or assume the drive is blank. Gadget-mode `dwc3d` is
a separate alternative only if the selected development setup warrants it,
and needs Apple wrapper/PHY work.

**Acceptance:** authenticated SSH and a hashed transfer work over the selected
boot-attached adapter, initially validating USB2 descriptors and traffic. fsd
writes/syncs the designated scratch filesystem, a fresh boot reads it back, and
an independent filesystem check passes. Driver failure quiesces DMA and a
documented restart or reboot recovers without stale mappings. Hotplug requires
its own later acceptance: the reviewed hub stack handles boot-attached devices.
Internal macOS storage is not required for this milestone.

### 6. Internal ANS2 storage

Defer this track until the USB development path is accepted or a concrete
internal-storage use case requires it. Then implement ANS2 initialization,
ASC/RTKit, NVMMU command validation and SART allowlisting. Reuse NVMe queue/block
protocol concepts where applicable, not PCI enumeration or unrestricted MMIO
access to enforcement registers. If hardware register granularity prevents a
safe split, explicitly keep the ANS owner trusted rather than claiming driver
isolation. Expose an approved partition as a bounded block capability to fsd.

**Acceptance:** identify and read-only hashes first; then writes only to an
explicitly designated scratch partition. Check out-of-range refusal, flush,
queue timeout/reset, independent reboot readback and controlled interruption
recovery. Verify that unrelated partitions and boot/recovery metadata remain
unchanged. APFS support and macOS-volume writes are not dependencies.

### 7. Laptop acceptance and later machines

Integrate firmware/boot/update packaging, persistent service state, SMC battery
and temperature reporting, safe shutdown/restart and measured idle behavior.
Promote CPU frequency/power-domain control only with J413 evidence. Wi-Fi needs
Apple PCIe/DART plus Broadcom firmware and its own driver; use USB networking
until that work is accepted. Suspend/lid resume requires a separate cross-device
quiesce/restore plan and is not implied by WFI idle. DCP/backlight, AGX, audio,
camera, Bluetooth, USB4/Thunderbolt and SEP each remain separately scoped.

**Acceptance:** proposed release gate is ten consecutive cold and ten warm
boots, a two-hour mixed desktop/file/network soak with no unexplained faults or
resource growth, verified shutdown/recovery, and a repeatable app/file/network
suite on one matching source/firmware/artifact cohort. Agree thermal and
interactive performance thresholds from hardware measurements. Report which
features are missing; only extend support claims to another M-series model
after its own board/firmware validation. Preserve all failure evidence.

## Recommended parallelization

Use at most four active implementation tracks, with one integrator and one
hardware reservation at a time. This is a recommendation for implementation;
the planning review did not launch parallel agents.

| Track | Ownership | Can overlap | Integration gate |
| --- | --- | --- | --- |
| A: kernel/platform | Entry, MMIO, AIC/FIQ, timer, SMP, reset; integrator owns shared traps/ABI | B/C/D after phase 0 contract | Phases 1–2 on hardware before peripheral integration |
| B: device protection | Device capabilities, DART, DMA allocation/lifetime, SART/NVMMU authority design | A; interface/mock work before hardware | Phase 3 DMA enforcement before new bus masters |
| C: firmware/input | ASC/RTKit, PMGR/SMC, MTP and seat | A/B through explicit transport interfaces | IRQs and protected DMA before physical input |
| D: Oscar/build/validation | J413 packaging, framebuffer/scanout, app bundle, regression runners, manifests | A/B/C; use host/QEMU tests early | Phase 4 requires A and C, not internal SSD |

Once the phase 3 protection/power interfaces are ready, move an available track
to USB/network while built-in input continues; keep at most four active tracks.
Defer ANS storage. Keep a single owner for shared firmware code and the DMA ABI.
Do not have multiple tracks independently redesign `syscall.rs`, `trap.S` or device
authority. Integrate small commits at the gates above. One task-owned worktree
per concurrent task is enough; retire it after handoff while retaining commits
and unique evidence.

The critical path is boot/recovery → entry/MMIO/FIQ → SMP/kernel acceptance →
protected firmware services → built-in input + inherited framebuffer →
interactive Oscar. USB Ethernet/external persistence branches from the shared
foundations and can arrive before built-in input; ANS and longer-term laptop
features follow separately. There is no evidence yet for reliable calendar
estimates.

## Regression and evidence policy

Use the existing runners from `dross/`: `aarch64/run.py` (1 and 8 CPUs),
`aarch64/unix.py`, `aarch64/personality.py`, `aarch64/test-layouts.py`,
`aarch64/test-virtio.py` and the documented Linux ABI/signal checks. Add focused
FDT/high-address/interrupt-binding/DMA ownership tests and replayable protocol
fixtures. QEMU and mocks check software contracts; only J413 checks establish
AIC/DART/MTP/ANS behavior. Run x86 and RV64 regressions when common FDT,
capability, memory or service code changes.

Every hardware gate records source SHA, bootloader/firmware/DTB/bundle hashes,
commands, machine identity, console logs, correctness results and restored boot
state in the primary checkout's `results/apple-m2/`. Use a hardware/controller
reservation before boot-state changes. Builds are task-owned and disposable;
keep unique fixtures and logs, delete rebuildable images/targets when unused,
and use `scripts/retire-scratch.py` for remote scratch retirement. This planning
task ran no builds, QEMU guests or hardware tests and makes no throughput claim.
