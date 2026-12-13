# One architecture for every Dross platform

Approved by the user on 2026-11-15; written against the `webb3/8feddf3cda` integration checkout at 840d8eacf. It contains
`origin/webb3/8feddf3cda` (f823606bd) and the local merges after it, including `reconnect/clients`. Paths are relative
to the repository root. Line numbers are from that commit. Section 5's phases record their progress here as they land.

Platforms: **hallow** (MacBook Air M2, J413), **indite/enlight** (Mac Pro 6,1), **the Deck** (Steam Deck LCD),
**the phones** (OnePlus 6 and 6T, SDM845), **five** (HiFive Unmatched, FU740 with a Radeon Cedar), and the **VMs**
(AArch64 QEMU virt under HVF, x86_64 QEMU with an IOMMU, the phone layout on QEMU virt).

## Summary

Dross already has most of the shared pieces. They come from hallow's work and the x86 work: one init with
supervised `service` lines (`dross/user/init/src/service.rs`), one desktop graph (`dross/desktop/tools/desktop_graph.py`),
a restart contract with handoff, generations and broker reconnect (`dross/DRIVER-RESTART.md`,
`dross/user/rt/src/service.rs`, `dross/user/rt/src/reconnect.rs`), one DMA-domain system-call family over four IOMMU
kinds, and shared drivers for xHCI (usbd), NVMe (nvmed), files (fsd) and networking (netd). What differs is how much of
that each platform uses:

- **hallow** uses nearly all of it. Its remaining gaps are restart and recovery depth: ANS, AGX, AOP and SMC still
  park until reset. A few owners still run as `native` lines, and some loops poll where they should take interrupts.
- **x86** serves the right interfaces already. gpud and apple-dcpd speak the same scanout protocol, and every NIC
  speaks OETH to netd. But no x86 driver is a `service` line yet, power is not behind powerd, and the Deck has no Wi-Fi
  control service, Bluetooth driver or audio driver.
- **The phones** already boot the one desktop graph (`dross/desktop/oscar/platforms/phone.toml`, through
  `desktop_graph.init_conf('phone', …)` at `dross/phone/shell_image.py:130`). But about 21,000 lines of device logic
  live in the kernel (`dross/kernel/src/platform/aarch64/qcom_*.rs`), with about 27 Qualcomm-only system calls. Their
  authority is bound to the first process until reset.
- **five** does not use the shared init or graph at all. `rv-desktop` is init, the PCI host, the display and the
  audio and USB drivers, and it starts everything else once.

The plan below lands the shared contract first: protocol registration, server crates, and service lines for the
drivers that already fit. That work is mostly VM-testable and can run in parallel lanes. Then it converts x86 and
five, which need no kernel redesign, while the phones' kernel extraction proceeds one subsystem at a time behind
narrow kernel primitives. Each step ships on its own and is proven on a VM before any hardware run.

## 1. Where each platform stands

| | Boot and init | Graph | Drivers | Kernel device logic | Restartable today |
|---|---|---|---|---|---|
| hallow | m1n1, then the kernel, then `user/init` | `platforms/hallow.toml` | native user-space apple-* | narrow primitives only: speaker cutoff, SIO/PCIe deny, PCIe DMA view, cpufreq (`kernel/src/platform/aarch64/{audio_cutoff,sio_admac_deny,pcie_dma}/`, `cpufreq.rs`) | most drivers are `service` lines (`hallow.toml:42-54,76-105,144,155,185,202,218`); apple-mtp is still `native` (`:55`) |
| indite, Deck | dross-boot (UEFI), then `user/init` | `platforms/indite.toml`, `deck.toml` | gpud (Linux amdgpu C through `driver/shim`, built native), ethd (musl, under unixd), deck-wifi (Linux rtw88 C, native), usbd, Deck services | none (S3 halves, the AMD/Intel IOMMU, FCH: `kernel/src/platform/x86/`) | none (every driver is `native`/`start`; `deck.toml:10,26-36`, `indite.toml:10-11,21-22`) |
| phones | ABL boot.img, then `user/init` | `platforms/phone.toml` | phone-modemd, dwc3d, qcom-touchd, phone-buttonsd, btd: all `native` | modem, ADSP, Wi-Fi bring-up and association, BT UART, touch, speaker amp, PMIC, watchdog guard | no driver (`DRIVER-RESTART.md`, phone section) |
| five | U-Boot and OpenSBI, then `rv-desktop` as init | built in code (`user/rv-desktop/src/main.rs`) | rv-gpu, HDA and xHCI inside rv-desktop; gpud, nvmed, rv-net and fsd started once | none (PLIC, SBI, no IOMMU) | none |
| AArch64 virt | QEMU, then `user/init` | `platforms/aarch64.toml`, `phone-vm.toml` | virtiod (disk, network, seat and display in one process), fakes | none | the test relays and fakes (`aarch64/test-virtio.py`) |

Two corrections to the brief:
- **The phones are already on the shared graph.** Their drivers are `native` lines (`phone.toml:28-29,39-43,55`), and
  their logic is in the kernel.
- **Only ethd runs under unixd on x86.** In the canonical graphs gpud is a native process, built from Linux C through
  `driver/shim` for `x86_64-unknown-dross` (`deck.toml:10`; `dross/deck/build-desktop.py:567`). Only `start ethd`
  (`indite.toml:21`) is a Linux process under unixd. Linux *applications* reach gpud through
  `LD_PRELOAD=libgpud_drm.so` (`deck.toml:41`).

## 2. The platform contract

What a platform must provide to be a Dross platform. Section 4 measures each platform against it.

### 2.1 The kernel's role

The rule is the one `dross/README.md:477` already states: *the kernel keeps only what needs ring 0 or is global to
the machine; everything with a device behind it is a server.* API-DESIGN.md (lines 15-20) says the same:
the kernel provides handles, memory, channels, waits, timers and isolation, and files, network, windows and audio
are user-space services. Concretely, the kernel may contain:

1. **Core**: CPUs, scheduling, address spaces, memory objects and accounts, IPC (channels, notifications, event
   queues), timers, the log and randomness (`dross/abi/src/lib.rs:273-400`).
2. **Interrupt controllers**, delivering device interrupts as notifications through `IRQ_BIND`/`IRQ_MSI`: AIC, GIC,
   PLIC, APIC with IOAPIC, and MSI remapping. Masking happens on last close (DRIVER-RESTART.md §3).
3. **DMA isolation**: IOMMU page tables and the proofs of release. These are the DART, the SMMU, AMD-Vi and VT-d,
   behind one domain API (`DMA_DOMAIN_CREATE/ATTACH/MAP/UNMAP`, `DMA_BUFFER`; dispatch in
   `kernel/src/platform/aarch64/iommu.rs` and `kernel/src/platform/x86/iommu.rs`). Explicit `PhysicalDma` trust
   covers machines with no IOMMU (`kernel/src/resource.rs:28-34`).
4. **CPU power and system state**: idle, CPU performance states (as `aarch64/cpufreq.rs` does), PSCI or SBI,
   suspend, reset and power-off.
5. **Narrow privileged primitives**, for operations only EL1/EL3 or the hypervisor can perform, or that are global to
   the SoC. Each is a capability-checked operation on a `Resource` kind the platform issues
   (`kernel/src/resource.rs:15-69`), never a device driver. The allowed families:
   - secure-world calls: Qualcomm PAS init, authenticate and shutdown; SCM memory assign; DLOAD/SDI preparation;
     the ZAP load (`qcom_scm.rs`, `qcom_pas.rs`, `qcom_mss_assign.rs`, `qcom_recovery.rs`);
   - shared power-state votes and reads that the kernel's own CPU idle also uses, such as the SDM845 APSS RSC
     (`qcom_power.rs`, `qcom_aop.rs`; the sleep plan puts RSC sleep and wake sets beside kernel idle,
     `dross/phone/plans/sleep.md`);
   - safety interlocks that must hold even if a driver dies, such as the J413 speaker cutoff
     (`aarch64/audio_cutoff/mod.rs:2-5`) and the SIO and PCIe deny guards;
   - fixed maintenance operations (`DEVICE_TRANSLATION_INVALIDATE`, `DEVICE_TIMESTAMP`, `GPU_GX_CONTROL`).

Rules for a primitive. These apply to every platform, and section 4.3 applies them to the phones:

- It is one operation with fixed semantics. It never carries a device protocol: no QMI, WMI, HTT, RMI4, APR, GLINK
  or I2C transactions in the kernel. `qcom_wlan_assoc.rs` (WPA2 in the kernel) and `qcom_touch.rs` (RMI4 in the
  kernel) fail this rule.
- **Authority follows the handle.** Whoever holds the grant may use it. When the last handle closes, the kernel
  releases the authority after a proof that the device has stopped, as it does for a DMA group
  (DRIVER-RESTART.md §3, "Authority bound to a process"). Binding to the first process (`qcom_power.rs:314`,
  `owner: Weak<Process>`) and once-per-boot flags (`qcom_watchdog_runtime.rs:197-201`) are allowed only where the
  hardware or TrustZone is itself one-shot. Even then the primitive returns a session object that a driver can put
  in its handoff.
- Every operation is bounded in time. The GPU's 2 s job limit (AGENTS.md) is the model.
- Test-only machinery belongs in test images only (AGENTS.md, "Develop on top of Dross"). Examples are the probe
  watchdog, the shared guard window that serialises touch and USB (`abi/src/lib.rs:43`), and the
  `ADSP_SPEAKER_TONE` test syscall.
- A new system call needs a number in `dross-abi`, and `cargo test -p dross-abi` before it is pushed (syscall 156
  was taken twice).

### 2.2 The hardware manifest

A platform describes its devices to init the same way everywhere:

- The kernel publishes one bounded grant collection per SoC family, `hardware/apple-platform` or
  `hardware/qcom-platform` (`kernel/src/platform/aarch64/qcom.rs:358-368`). Init expands it before it routes
  `init.conf` (`user/init/src/platform.rs:10`). Generic FDT boards delegate MMIO and IRQ the same way
  (`kernel/src/platform/rv64/devices.rs`, `kernel/src/platform/aarch64/devices.rs`). On x86, pcid owns PCI
  (`user/pcid/src/main.rs:1-7`) and acpid owns the ACPI namespace.
- Every grant a `service` line holds must be **replayable**. Init reads a capsule once and gives each start the same
  bytes and duplicates (`user/init/src/service.rs:14-17`). So capsule channels carry DUPLICATE, and move-only grants
  (`@!NAME`) are not used for drivers.
- Addresses, IRQs and stream IDs come from the device tree, the ADT or ACPI, not from compiled constants. Examples
  of compiled constants today: the Wi-Fi BARs and MSI at `user/pcid/src/apple/link/native.rs:164`, the touch GENI
  base in `qcom_touch.rs`, the Deck touch GPIO at `user/deck-input/src/main.rs:155`, and five's fixed GEM, SPI and I2C
  bases checked in `kernel/src/platform/rv64/devices.rs:241-270`. A board check against expected values stays where it
  already exists; the value it checks comes from the table.

### 2.3 Boot, init and the one graph

- Every platform boots into `user/init`, which reads an `init.conf` generated by
  `desktop_graph.init_conf(PLATFORM, …)` from `dross/desktop/oscar/platforms/PLATFORM.toml`. The platform file holds
  only devices and their services (`desktop_graph.py:1-12`).
- `user/init/tools/init_conf_check.py` checks every bundle (`rv64/pack.py` already runs it when an `init.conf` is
  present).
- The platform's boot chain is its own: UEFI dross-boot, m1n1, ABL boot.img, or U-Boot and OpenSBI. It must hand
  the kernel a device description, a module bundle, entropy and a boot epoch (`rv64/BOOT-TIME.md`).
- It writes `/etc/dross-platform`, and `desktop/tools/ship.py` knows the architecture. Today ship.py knows only
  x86_64 and aarch64 (`ship.py:16-17`).
- **Line kinds.** Every driver and system service is a `service` line. `native` is kept for:
  - the session roots DRIVER-RESTART.md §7 names: init, unixd, the broker `serviced`, and pcid as the PCI root;
  - one-shot `native-check` programs.

  A `start` (Unix) driver is allowed only as `service … %unix=1`. It then gets no stop request and no handoff
  (`service.rs:23-25`), which is acceptable only where pcid's `RELEASE_ALL` makes the device safe
  (§2.6).

### 2.4 Driver programs

- A driver is a user-space program holding only kernel-granted MMIO, interrupts, DMA domains and primitives.
- It runs one device, or one function of a multi-function device, per process. Several instances of one program use
  `%service=NAME`, as apple-usbd does for its PD watcher and two ports (`hallow.toml:48-50`).
- It waits on interrupts, not timers. Where hardware forces a poll (hallow's xHCI, `user/usbd/src/driver.rs:1573`),
  the poll is specific to that hardware and documented with its evidence.
- Its library code is shared across platforms; the per-SoC part is the glue: PHY, power domain, clocks and
  registers (section 3).

### 2.5 Standard device-class interfaces

A driver must serve its class's interface, and nothing above it may know which SoC it runs on. The protocols below
already exist. Where one is used across platforms but is not registered in `dross/protocol/schema.def`, the contract
registers it and moves its codec to a neutral crate.

| Class | Interface (existing) | Defined in | Registered | Required semantics |
|---|---|---|---|---|
| Block | fsd block channel: INFO, READ, WRITE, FLUSH, GENERATION; one shared window | `user/fsd/README.md:298-327` | `BLOCK` (`schema.def`, used for broker routing) | must answer GENERATION, numbered with `Service::generation`; a stale window answers ESTALE |
| Network link | OETH v1 Ethernet frames (crate `oscar-ethernet`); OIPL for raw IP links | `unix/ethernet/PROTOCOL.md`, `unix/ip-link/PROTOCOL.md` | `OETH`, `OIPL` | first message of every run is Info; netd re-attaches the same MAC/MTU (DRIVER-RESTART.md §4) |
| Wi-Fi control | WFCT (crate `oscar-wifi-control`) | `user/wifi-control/PROTOCOL.md` | `WIFI_CONTROL` | provider re-registers with `Client::resumed`; networks in fsd's private `wifi` store |
| Bluetooth control | BTCT (crate `oscar-bluetooth-control`), host stack `driver/bt-host` | `user/bluetooth-control/PROTOCOL.md` | `BLUETOOTH_CONTROL` | as Wi-Fi; paired keys in the private `bluetooth` store |
| Audio | audiod v2: `factory`, `stream` (STREAM_WRITE of Memory), `control` (volume); capture v2 for `microphone` | `user/audiod/src/stream.rs:1-36`, `capture.rs:1-31` | `AUDIO`, `MICROPHONE` | streams survive a provider restart as a gap, not an error |
| Input/seat | windowd `Input` messages on the trusted seat channel; writer `dross_rt::seat::Seat` | `desktop/core/src/protocol.rs:157-216`, `user/rt/src/seat.rs` | `SEAT` | several writers; a new run's first record resets what the old run held (as touch-seat's keys do) |
| Display/scanout | 8-byte ACQUIRE, PRESENT, RELEASE, VIEW channel, init-wired; firmware framebuffer as fallback; optional one-way hardware cursor channel; optional 2D engine channel (fills and copies on the scanout and in a lent heap of video memory, answered when done) | `user/scanout/src/lib.rs`, `cursor.rs`, `engine.rs` (crate `oscar-scanout`); served by `driver/gpud/src/display.rs` and apple-dcpd; the cursor by gpud on Cedar and radeond; the engine by radeond | `SCANOUT`, `CURSOR`, `ENGINE` | handoff of the live surface (apple-dcpd proven); brightness as a settings owner |
| GPU | per-family GPU service plus the Vulkan driver module (`ModuleV1`); `gpu` and `gpu-factory` connections | `toolchain/driver-module/DESIGN.md`, `user/rt/src/protocol/gpu.rs` | no (transport is family-private by design, DESIGN.md:70-77) | clients connect through a factory; a restart surfaces as VK_ERROR_DEVICE_LOST (DRIVER-RESTART.md §4) |
| Camera | OCAM (crate `oscar-camera`) | `user/camera/PROTOCOL.md` | `CAMERA` | camera off when the streaming client closes; re-register on start |
| Power, battery, thermal | OPWR from powerd; suspend participants PMQ1/PMR1/PMA1; restart and power-off routes | `user/powerd/POWER.md:66-97,209-251` | `POWER` | powerd is the only provider; platforms plug in adapters |
| Sensors, location | LOCT (crate `oscar-location-control`); no sensor protocol yet | `user/location-control/PROTOCOL.md` | `LOCATION_CONTROL` | `Client::reconnecting` (`user/location-control/src/client.rs`) |
| Modem | none | plan: `dross/phone/plans/cellular-modem-sim.md:317,372-375` | no | control service plus OIPL data link into netd |
| Settings owners | settingsd STQ1 keys, each backed by an owner protocol | `desktop/settingsd/PROTOCOL.md:44-52` | `SETTINGS` | owners re-register; settingsd re-applies |

Decisions per class:

- **Block.** Add a shared block server, for example `dross_rt::block::Server`, that implements the window, the five
  ops and GENERATION/ESTALE once. Every provider uses it: nvmed, usbd storage, apple-ans, ufsd, sdhcid, rv-storage,
  virtiod and ramdiskd. Today each provider writes its own, and nvmed, virtiod, ufsd and rv-storage serve only
  ops 0-3.
- **Network link.** Register OETH and OIPL in `schema.def` and make ethd use the `oscar-ethernet` crate instead of its
  own copy (`driver/ethd/src/oeth.rs:1-3`). Cellular data and TUN use OIPL. There stays one kind of network device to
  netd (`cellular-modem-sim.md:372-375`).
- **Wi-Fi.** One control implementation: the WFCT server and profile store in `oscar-wifi-control`, which pcid's
  Apple link, `driver/wifi` and `driver/apple-wifi` already depend on. Add one host supplicant crate built from the
  unchanged hostap RSN/CCMP code that `driver/wifi` already compiles (`driver/wifi/src/rsn.rs:3`). Chips that hand
  the 4-way handshake to the host (rtw88 on the Deck, WCN3990 on the phones) link it. BCM4387 keeps its firmware
  PSK offload (`driver/apple-wifi/src/event.rs:56`). The wcn3990 copy (`driver/wcn3990/src/wpa.rs`, `eapol.rs`) and
  the kernel's (`qcom_wlan_assoc.rs`) go.
  - The control service stays inside each chip's driver process, as on hallow
    (`user/pcid/src/apple/link/native_wifi_service.rs`). A separate Wi-Fi daemon would put the pairwise keys on
    another channel for no measured benefit. Split it only if a machine gets two radios.
- **Bluetooth.** One host, `driver/bt-host`, and one BTCT server, `oscar-bluetooth-control`, as one program `btd`
  with an HCI transport trait. Transports:
  - PCIe on hallow, through the Wi-Fi owner's `btowner` channel;
  - a user-space GENI UART on the phones, with `driver/qca-bt` setup;
  - USB through usbd for the Deck's RTL8822CE, which "enumerated but has no driver" (`deck/README.md:396`).

  apple-bluetoothd and the phone's `btd` (`dross/phone/btcheck/src/btd.rs`) become this one program with two
  transports.
- **Audio.** Register `AUDIO` (factory, stream and control) and give `MICROPHONE` ordinals. Add a shared server crate
  for factory, stream, volume and capture that apple-audio, apple-aop, audiod and a future phone ADSP service link.
  The device engines stay per SoC: HDA, MCA/ADMAC, the AOP, and the ADSP over APR.
- **Seat.** Register a SEAT protocol: the `Input` subset plus SeatMotion and SeatWheel. Move `usbd::seat::Seat` to
  `dross_rt::seat` and share one HID report parser among usbd, apple-mtp, apple-bluetoothd and deck-input (I2C-HID).
  Touch drivers write touch frames to the seat as other drivers do. Gesture and on-screen-keyboard policy
  (oscar-touch-seat) is session policy that every touch platform runs, the Deck included. It stops being the phone's
  private owner of the seat (`desktop/touch-seat/src/main.rs:1-8`).
- **Scanout.** Move `scanout.rs` out of `apple-dcp` into a neutral crate and register SCANOUT, since gpud already
  speaks it (`scanout.rs:2-3`). Brightness (`DBQ1`, `user/apple-dcp/src/brightness.rs`) and display idle (`PDQ1`)
  become the scanout class's settings, not Apple ones. A platform with no display driver yet uses the firmware
  framebuffer: the phones today, and five's QEMU.
- **GPU.** Keep the split DESIGN.md argues for: a per-family GPU service plus a Vulkan module in the program. The
  contract adds three requirements:
  - every family's service hands out connections through a factory (`gpu-factory`), as agxd does with `@+agx`;
  - Turnip becomes `vulkan-turnip`, with adreno630 behind a GPU service, instead of the compositor's `turnip`
    feature (`desktop/gpu/Cargo.toml:8`);
  - every GPU service has a reset path: none of agxd, gpud or adreno630 can recover a hung GPU today
    (`driver/README.md:71`, `user/apple-agxd/src/owner_service.rs:135`).
- **Power.** powerd is already "a platform-independent coordinator foundation" with an Apple adapter
  (`user/powerd/POWER.md:3-6`, `src/apple.rs`). Each platform adds an adapter:
  - ACPI (acpid: battery `_BST`, lid, power button) for the Deck and Mac Pro;
  - PMI8998 fuel gauge for the phones;
  - DA9063 and TMP451 (rv-board) for five.

  Thermal becomes part of OPWR's State and Watch. No thermal service exists anywhere, and apple-smc only logs its
  temperature keys (`user/apple-smc/src/main.rs:189`).
- **Sensors and modem.** Define SENS (accelerometer, light, proximity, with a Watch cursor like OPWR's) when the
  first sensor driver lands; the phones' SLPI plan is the first (`phone/plans/sensors.md`). Define CELL (radio,
  SIM, registration) for `celld`; data goes over OIPL.
- **Time, a missing class.** There is no system wall clock: apps compute time from the launcher's epoch
  (`desktop/webb3/src/bin/oscar-webb3.rs:56`). Add an RTC/NTP time service that every platform's RTC owner backs:
  apple-smc, the ACPI CMOS, the PMI8998 RTC, the DA9063.

### 2.6 Restart and reconnect

DRIVER-RESTART.md is the contract. Every platform must meet all of it.

1. **Init supervises.** The driver is a `service` line with duplicable grants. A crash restarts it with the same
   grants. A shipped build replaces it through `initctl restart` or `ship.py --restart NAME`.
2. **Stop.** On `service/stop` the driver quiesces: no DMA in flight and device interrupts off. It answers clients,
   then exits within `%stop-ms`. Where hardware state cannot be recreated (firmware iBoot started, a TrustZone
   session, a live scanout), it hands the state over whole with `Service::stopped`. A crash is a stop without a
   handoff.
3. **The kernel guarantees safe grants between runs.** MMIO and IRQs release on their own. A DMA domain is released
   only after a per-master-kind proof that the device stopped (`dart.rs` `master_stopped`). Otherwise the domain is
   handed over. On x86, init sends pcid `RELEASE_ALL`, which turns off bus mastering and MSI and reads them back
   (`user/init/src/service.rs:555-580`, `user/pcid/src/main.rs:371-383,419-447`). Platform authority bound to a
   process is released after the same kind of proof.
   - Machines with no IOMMU (five, AArch64 virt) cannot prove a crash safe. The next run resets the device before it
     enables DMA. The dead run's pins stay out of use (DRIVER-RESTART.md §3).
   - virtio's device reset (status 0) is such a reset.
4. **Clients reconnect.**
   - On init-wired channels, the provider's first message on each run (Info, a new generation, a new epoch) resets
     the client.
   - Broker clients reconnect through `dross_rt::reconnect::Provider`, which honours a bound and the broker's
     `instance`, and never replays a request whose outcome it didn't learn.
   - Proven so far: netd across a NIC restart, fsd across a block-provider restart, oscar-gps across a location
     restart, touch-seat's keys, windowd across a seat writer's restart, and audio stream clients through
     `audiod::playback` and their broker `audio-view`, across provider and launcher restarts (DRIVER-RESTART.md §4;
     `aarch64/test-virtio.py` `network-restart`, `location-restart`, `seat-restart`, `audio-restart`).
   - Still to do: gpud and Mesa (report device lost).
5. **Honest exceptions are the same everywhere.** The session roots cannot restart. The driver carrying the only
   link drops the SSH session that restarted it. Firmware one-shots restart only by handing over the session: the
   phones' modem, Wi-Fi and ZAP, the Deck's PSP and acpid's `_INI`, and hallow's DCP, SMC and AGX epoch.

## 3. Shared code

What should be one implementation, what already is, and where per-SoC code belongs.

| Piece | One implementation | Used today by | Left per SoC |
|---|---|---|---|
| init, graph, `service`, initctl, ship.py | `user/init`, `desktop/tools/desktop_graph.py`, `ship.py` | hallow, x86, phones; not five | the boot chain; `platforms/NAME.toml` |
| Supervision and handoff | `dross_rt::service`, `dross_rt::reconnect` | hallow's services, test relays | none |
| xHCI host | `user/usbd` | x86 (`native usbd`); hallow through `apple-usbd` (and apple-mtp, apple-bluetoothd for the seat); five through `rv_gpu::UsbHost` wrapping `usbd::driver::Native` (`user/usbd/src/driver.rs:1599`) | Type-C/PHY bring-up (`kernel/.../typec.rs`, apple-usbd's PD watcher; `qcom_usb_power.rs` PHY init); controller glue |
| USB device mode | `user/dwc3d` (gadget, CDC-ECM, console) | phones | DWC3 is also hallow's controller: the same core in host mode is xHCI, so a phone in host mode runs usbd |
| NVMe | `user/nvmed` | x86 QEMU, five (inside rv-nvme and rv-desktop), hallow's ANS2 through `apple-ans` | ANS coprocessor and SART (apple-ans); PCI on others |
| Block server | **new** shared crate (§2.5) | none; `user/rv-storage` is a near-copy of `user/sdhcid/src/block.rs` | the controllers |
| Files, network | fsd, netstack3 `unix-netd` | every platform | none |
| PCI | `user/pcid` with host-bridge backends: ECAM, Apple link (`user/pcid/src/apple/link`), DesignWare (`pcid::designware`) | x86 (process); hallow (process, Wi-Fi); five (library inside rv-desktop, `user/rv-desktop/src/main.rs:1044-1056`) | the host bridge |
| DMA domains | kernel domain API plus `dross_rt::pci::{DmaSpace, DmaBuffer}` with `adopt` for handoff | every platform | IOMMU drivers in the kernel; master-stop proofs |
| Bluetooth | `driver/bt-host`, `oscar-bluetooth-control` as one `btd` | hallow, phone (two programs) | HCI transport and vendor setup (BCM, QCA, RTL firmware) |
| Wi-Fi control | `oscar-wifi-control` plus a shared hostap supplicant crate | hallow (control), Deck (profile import only) | the MAC/firmware driver: apple-wifi, rtw88, wcn3990 |
| HDA | audiod's HDA | x86 (`audiod::hda::Hda`, `user/audiod/src/bin/audiod.rs:21`) and five (`audiod::native::Controller`), **two engines** | codec quirks by subsystem ID |
| Audio service | **new** shared server crate (§2.5) | apple-audio, apple-aop and audiod each serve the v2 wire | DMA engines, amplifiers, ADSP |
| Seat and HID | `dross_rt::seat` plus one HID parser | usbd, apple-mtp, apple-bluetoothd (through `usbd::seat`) | transports: I2C-HID, the MTP coprocessor, RMI4 |
| Coprocessor lifecycle | **new** `coproc` crate: firmware source, boot, crash, stop, handoff, DMA allocator | `user/apple-rtkit` (used by apple-ans, apple-dcpd, apple-aop, apple-smc, apple-mtp, apple-agxd) | transports, below |
| Qualcomm IPC | one user-space `qcom-ipc`: SMEM, SMP2P, GLINK, QRTR router, QMI | the kernel (`qcom_mss_*`, `qcom_wlfw.rs`, `qcom_modem_serve.rs`) and `driver/wcn3990` (glink, qrtr, qmi, smem) | none within SDM845 |
| GPU | `driver-module` loader, `native-vulkan`, `dross_rt::protocol::gpu` | hallow (Honeykrisp), x86 (RADV) | GPU services: agxd, gpud amdgpu, gpud cedar, adreno630 |
| Linux driver import | `driver/shim` (LinuxKPI-style) and `driver/platform` (dross, VFIO and mock backends) | gpud amdgpu and Cedar, deck-wifi's rtw88 | the imported Linux code |
| Power | powerd and its OPWR, suspend coordinator and participants | hallow | adapters: SMC, ACPI, PMIC, DA9063 |
| Watchdog | one watchdog service shape: session deadline, trial-boot feed, fed by health | apple-watchdog, deck-watchdog, the kernel's qcom guard | register backends |
| SPMI bus | one user-space SPMI bus owner that gives out peripheral ranges, as pcid does for functions | Apple: apple-smc's `spmi` window; Qualcomm: the kernel (`qcom_pmic.rs`) | arbiter version |

**The coprocessor framework, RTKit next to Qualcomm remoteproc.** These share a lifecycle, not a wire. Both have:
- firmware that must be present and trusted;
- a boot step:
  - RTKit: the ASC CPU-control run bit after iBoot or m1n1 loaded it;
  - Qualcomm: PAS or MBA authentication by TrustZone;
- a message transport:
  - RTKit: the ASC mailbox and endpoints;
  - Qualcomm: SMEM FIFOs and SMP2P bits, then GLINK, QRTR services and QMI;
- named services: RTKit endpoints, or QRTR service and instance;
- crash reports: the RTKit crashlog, or the SMEM crash reason and SSR;
- DMA buffers the coprocessor keeps reading, which is why `apple_rtkit::DmaAllocator::space` exists for handoff.

A `coproc` crate holds the state machine (stopped, booting, running, crashed, handed over), the handoff writer and
reader, and the allocator trait. `apple-rtkit` and `qcom-ipc` become its two transports. The only part that belongs
in the kernel is TrustZone's: PAS and SCM, as §2.1 primitives. That one difference is real: Apple's coprocessors are
started by iBoot and need no secure call, while Qualcomm's must be authenticated by TrustZone.

**The DMA/IOMMU abstraction.** The kernel side is already one API with four backends:
- the DART and SMMU, behind one `Domain` enum (`kernel/src/platform/aarch64/iommu.rs:42-45`);
- AMD-Vi and VT-d (`kernel/src/platform/x86/iommu.rs:84-95`);
- an explicit "never identity DMA" stub (`kernel/src/platform/fdt/iommu.rs:1`).

What differs per SoC and should not:
- **Registration.** Qualcomm streams register through fixed functions (`register_ufs`, `register_usb`,
  `register_wlan`, `register_adreno`, `register_adsp_audio`; `iommu.rs:16-18`). They should come from the device
  tree's `iommus` properties, as DART groups largely do (`dart_groups.rs`).
- **Release.** An SMMU domain's Drop quarantines its tables until reset (`smmu.rs:1344-1366`). DART domains have
  per-master proofs. The contract needs one table of proofs per master kind, written once per IOMMU:
  - halted coprocessor;
  - powered-off domain;
  - xHCI HCHalted;
  - UFS run-stop 0 with empty doorbells (the phones already prove this once: `user/qcom-platform/BROKER.md`, "UFS
    admission");
  - PCI bus master off.

**Where per-SoC code belongs.** Per-SoC code is legitimate in these places:
- the kernel's interrupt controllers, IOMMU drivers, CPU performance and idle, and §2.1 primitives;
- power-domain owners: apple-pmgr, and the RPMh lease;
- pinctrl, PHYs and Type-C;
- coprocessor firmware protocols: DCP IOMFB, AGX, ISP, SMC keys, ADSP APR, WMI and HTT;
- chip MAC drivers;
- display engines: DCP, DCN (inside gpud), the SDM845 DPU, and Cedar;
- GPU services;
- the boot chain and its image tools.

Apps never contain it (AGENTS.md, "one cross-platform OS").

## 4. Gap analysis

### 4.1 hallow

Already meets the contract:
- the boot path and the one graph;
- most owners as `service` lines with replayable capsules (DRIVER-RESTART.md, "Status on hardware");
- apple-dcpd's handoff, proven three times;
- the Wi-Fi owner restarting under netd (DRIVER-RESTART.md §4);
- Bluetooth as a service using the shared host;
- every user-facing class it has served through a shared or registered protocol: WFCT, BTCT, OCAM, OPWR, audiod v2,
  scanout.

Still missing:

| Gap | Where | Contract item |
|---|---|---|
| apple-mtp, fsd, unix-netd and the session are `native` | `hallow.toml:55`, `desktop_graph.py:369,376,404` | §2.3 (fsd and netd need open-file and socket handoff first, DRIVER-RESTART.md §7) |
| A restarted apple-ans answers ESTALE forever | `user/apple-ans/src/main.rs:405-425` | §2.6: hand over SART entries and the window, as apple-usbd does |
| agxd parks "until reset" on any fault; no per-context teardown | `user/apple-agxd/src/owner_service.rs:135,342` | §2.5 GPU reset path |
| AOP crash leaves the microphones off until reboot | `user/apple-aop/src/main.rs:621` | handoff of buffers and the RTKit session |
| apple-smc parks on radio uncertainty; no mailbox IRQ | `user/apple-smc/src/main.rs:87,611` | recovery; §2.4 interrupts |
| PCIe DMA view is one use per boot; the link parks on cold failure | `kernel/.../pcie_dma/native.rs:231`, `user/pcid/src/apple/link/main.rs:390` | §2.6 proven release (function reset and DART drain) |
| PMGR page bound to one process; apple-pmgr can only force domains on; apple-isp writes PMGR itself | DRIVER-RESTART.md (apple-pmgr row), `user/apple-pmgr/src/engine.rs:2`, `user/apple-isp/src/engine.rs:163` | §2.1 authority follows the handle; one power-domain owner |
| Speaker playback is an either/or boot choice (single-use SIO deny capsule; move-only playback grant) | `kernel/.../audio_playback.rs:4`, `sio_admac_deny/core.rs:243` | §2.2 replayable grants |
| Polled DCP, ANS and Bluetooth; usbd's 10 ms tick | `apple-dcpd/src/main.rs:638`, `kernel/.../devices.rs:395`, `driver/apple-bluetooth/src/lib.rs:5` | §2.4 |
| Compile-time BARs, MSI and board values | `user/pcid/src/apple/link/native.rs:164`, `driver/apple-bluetooth/src/owner.rs:11` | §2.2 |
| Shared protocols live in Apple-named crates (scanout in `apple-dcp`) | `user/apple-dcp/src/scanout.rs` | §2.5 neutral crates |
| Test-only safety net in every RAM-booted session (180 s reach, 600 s silence) | `user/apple-watchdog/src/main.rs:90,226` | §2.1 test machinery only in test images |

### 4.2 x86: indite and enlight, the Deck

The Linux-built drivers already present the standard interfaces:
- gpud serves the same scanout channel as apple-dcpd (`user/apple-dcp/src/scanout.rs:2-3`);
- ethd and deck-wifi serve OETH;
- usbd serves block, OETH and the seat;
- RADV reaches gpud through the Vulkan module, or through `libgpud_drm.so` for Linux programs.

So the user's condition holds for the data paths. The gaps are supervision, the control classes and the kernel's
interrupt support.

**Restart.**
- Convert to `service` lines: usbd, gpud, deck-input, deck-power, deck-watchdog, sdhcid, deck-wifi, nvmed, audiod
  and unix-nic. pcid's `RELEASE_ALL` already gives them the §2.6 grant guarantee, though it is not proven on
  hardware (DRIVER-RESTART.md, "Not yet proven").
- gpud also needs:
  - a scanout surface handoff;
  - a factory for client connections (today each client is an init channel, `deck.toml:11-13`);
  - an ASIC reset and VBIOS re-POST for a crash (`driver/README.md:71`).

  `gpud-dev` already showed a 1.887 s hot replace on indite (`driver/gpud/DEVELOPMENT.md:85-90`), through pcid
  RELEASE.
- acpid restarts only by handoff (firmware `_INI`/`_REG`).

**ethd.** Build ethd native, as gpud is. `driver/platform` has a no-std dross backend, and gpud builds the same way.
Then run it as a `service`. As a `start` line it depends on unixd, a session root, and it cannot take a stop request
or hand over state. As a Linux binary it can still be supervised as `service … %unix=1`.

**Power.**
- Add powerd's ACPI adapter. acpid serves battery and lid; deck-power's button events go to powerd, not acpid's
  private `DPW1` (`user/deck-power/src/main.rs:219-238`).
- The Deck's S3 moves from the `system-pmcheck` fixture (`user/powerd/POWER.md:8-10`) into powerd's coordinator,
  with gpud, deck-wifi and pcid as participants. gpud's supervisor commands map to them (`driver/gpud/POWER.md:7-15`).
- indite has no power driver at all.

**Wi-Fi.** deck-wifi only imports one network built into the image (`driver/wifi/src/control.rs:1-25`;
`deck.toml:55`). It needs:
- the WFCT server from `oscar-wifi-control`;
- scanning;
- regulatory tables (today US, channel 48 and 20 MHz only, `driver/wifi/src/txpower.rs:28`);
- networks from the private store.

**Bluetooth.** A USB HCI transport in usbd feeding `btd`.

**Audio.** audiod is not in `deck.toml` or `indite.toml`.
- indite needs a `service audiod` line; the CS4208 quirks are in `user/audiod/src/hda.rs:345`.
- The Deck's ACP and HDA path has checks only (`user/deck-acpcheck`, `user/deck-hdacheck`).

**Kernel.**
- IOAPIC wired interrupts are missing (`kernel/src/platform/x86/irq.rs:15`, `WIRED = false`). That makes acpid's
  SCI, deck-input's GPIO and the i8042 polled.
- ACPI S5 power-off is missing (`kernel/src/platform/x86/power.rs:16`).

**Graph.** The check, bench and S3 images build `init.conf` by hand (`deck/build-desktop.py:688`). So do
`ship.py --system`, `desktop-indite.conf` and `boot-indite.conf` (`ship.py:395`); these move to feature groups. Wired
links use DHCP. indite waits a fixed `sleep 3000` for gpud instead of a ready signal (`indite.toml:29`).

**tbd** is Linux-only (`driver/tbd/README.md:101`). It is outside this contract until it serves a link class on
Dross.

### 4.3 The phones

The phones' kernel pieces, sorted by the §2.1 rule. Line counts are from `wc -l`. Restart readiness is from
DRIVER-RESTART.md.

| Kernel piece (lines) | What it is | Keep in the kernel as a primitive | Moves to user space |
|---|---|---|---|
| `qcom_power.rs` (1,273), `qcom_aop.rs` (207) | APSS RSC ledger, profile leases, AOP QMP | the profile lease (`PLATFORM_POWER_ACQUIRE`), released on last close with a proof; RSC sleep and wake sets for kernel idle | lease routing stays in init; the guard coupling goes (`qcom_power.rs:805-809`: no guard, no lease) |
| `qcom_scm.rs`, `qcom_scm_lock.rs`, `qcom_pas*.rs`, `qcom_mss_assign.rs`, the SCM part of `qcom_rfsa_buffer.rs`, `qcom_adsp_prepare.rs`, `qcom_recovery.rs` | TrustZone calls | yes: a `SecureFirmware` resource kind per peripheral (PAS id fixed when issued) with init-image, mem-setup, auth-reset and shutdown; SCM assign over a sealed Memory; DLOAD prep | none |
| `smmu*.rs` (2,276) | SMMUv2 domains | yes, as the IOMMU | streams from the device tree, not `register_*`; release proofs instead of quarantine |
| `paging_mss.rs`, `paging_adsp.rs` | kernel-only carve-out windows | no | `/reserved-memory` regions granted as Memory objects to their owners |
| `qcom_mss_session/staging/smem/io/irq.rs`, `qcom_modem_serve.rs`, `qcom_wlfw.rs` (1,181), `qcom_rmtfs*.rs`, `qcom_rfsa_transaction.rs` (about 3,500) | modem boot (MBA/MPSS), SMEM, GLINK, QRTR, WLFW QMI, RMTFS | MBA/MPSS authentication and assign through the SecureFirmware primitive | `qcom-remoteproc` (driver/qcom-mss, qcom-mdt) and `qcom-ipc` (from driver/wcn3990's glink, qrtr, qmi and smem) in a modem service; RMTFS from `driver/qcom-rmtfs` in user space (ufsd already publishes the files) |
| `qcom_wlan_start/scan/assoc/net.rs`, `smmu_wlan.rs` (about 2,300) | WCN3990 CE rings, HTC, WMI, WPA2, DHCP, ARP, ping | no | a user-space wcn3990 driver serving OETH to netd and WFCT through `oscar-wifi-control`, with the shared supplicant; the kernel's DHCP, ARP and ping go (netd has them) |
| `qcom_bt_uart.rs` (842) | polled GENI UART | no | a GENI UART driver (driver/qcom-geni) with its IRQ, as btd's HCI transport |
| `qcom_touch.rs` (829), `qcom_geni_power.rs` (574) | RMI4 over GENI I2C | the touch power profile | a GENI I2C and RMI4 seat writer waiting on the touch IRQ (`dross/user/qcom-platform/src/bin/qcom-touchd.rs` today polls a kernel snapshot) |
| `qcom_adsp_*.rs`, `qcom_adsp_tone.rs`, `qcom_speaker_amp.rs` (about 4,000) | ADSP load and start, APR test tone, amplifiers | PAS1 through SecureFirmware | a phone audio service: ADSP lifecycle through `coproc` and `qcom-ipc`, APR streams, amplifier I2C, serving `AUDIO`; remove `ADSP_SPEAKER_TONE` and `ADSP_SPEAKER_PROBE` |
| `qcom_gpu_power.rs` (248) | GX retention, the PAS13 power proof | yes, `GPU_GX_CONTROL` and the ZAP primitive | adreno630 as a GPU service; `vulkan-turnip` |
| `qcom_usb_power.rs` (219) | USB power profile, PHY sequence | the power profile | dwc3d (already user space) waits on INTID 165 instead of a 1 ms poll (`user/dwc3d/src/qcom.rs:17`) |
| `qcom_pmic.rs` (472) | SPMI arbiter, keys, vibration | no | an SPMI bus service (§3) giving phone-buttonsd, the battery and the RTC their ranges |
| `qcom_watchdog*.rs`, `qcom_ufs_guard.rs` (about 2,300) | test probe guard plus once-per-boot flags | only the reset route | a watchdog service like apple-watchdog; the probe guard in test images only; the once-per-boot flags go except for TZ one-shots |

User-space reorganisation on the phones:

- **phone-modemd** owns UFS, serves the block device, marks the boot slot good and serves location
  (`user/phone-modemd/src/main.rs:19-81`). It does so because the UFS lease follows the first process. Once leases
  follow handles, split it:
  - `ufsd` serves the block device, with the shared block server;
  - `modemd` serves location and later CELL;
  - `boot-slots` marks the slot good.
- **dwc3d** stops installing the UFS domain itself and stops running ufsd's checks (`user/dwc3d/src/native.rs:4-10`).
- **Every phone driver becomes a `service` line.** The shared tray reads the phone's battery from powerd's read-only
  PMI8998 adapter (`user/powerd/src/qcom.rs`).
- **GPU.** Ship the GPU as a platform `[gpu]` group, as `hallow.toml:11-17` does. `phone.toml` has none today, and the
  shell image says "No GPU" (`phone/shell_image.py:294-295`).

**Restart on the phones, given TrustZone.**
- ufsd, dwc3d and btd restart normally once leases and domains follow handles (DRIVER-RESTART.md, phone section).
- The modem, WLFW and ZAP restart only by handing over the session object:
  - TrustZone assigns MBA and MPSS memory, and any outcome but success quarantines until reset
    (`driver/qcom-mss/README.md:45-53`);
  - WLFW MSA subregions are "never returned to HLOS" (`qcom_mss_assign.rs:22`);
  - there is one PAS13 slot per boot (`qcom_pas.rs:21-26`).

  The handoff carries the session's QRTR ports and SMEM mappings, so a new modem service run resumes the same
  modem.

### 4.4 five

`rv-desktop` must become ordinary init.conf lines. What exists maps cleanly:

| Inside rv-desktop today | Becomes |
|---|---|
| Graph built in code (`user/rv-desktop/src/main.rs` `desktop()`, broker rules at `:1389-1397`) | `platforms/five.toml` plus `desktop_graph.init_conf('five')`; `rv64/build-desktop.py` stops writing a hand-made `launcher-grants` (`:97-100`) |
| FU740 PCIe host and MSI receiver, `PciBroker` (`user/rv-gpu/src/pci_broker.rs`) | **pcid** as its own process with the DesignWare backend, owning the `pcie-msi` PLIC source (`kernel/src/platform/rv64/devices.rs:151-177`) and giving functions to gpud, usbd, audiod and nvmed |
| Cedar ATOM init, EDID and scanout in rv-gpu; the staging presenter fallback (`main.rs:139-150`) | **gpud cedar** as GPU and scanout service (it already serves present and cursor, `driver/gpud/src/cedar.rs:572-587`), taking its function from pcid instead of rv-desktop's handover (`cedar.rs:649-700`) |
| xHCI through `rv_gpu::UsbHost` | `service usbd` (the riscv64 `Native` path) |
| HDA thread (`rv-audio`) | `service audiod`, after merging `audiod::native` and `audiod::hda` into one HDA engine |
| nvmed, fsd, rv-net, unix-netd, unixd and serviced started once | `service` lines; rv-net and nvmed keep their stop proofs (`rv-net/src/lib.rs:497-541`, `nvmed/src/controller.rs:531-559`) |
| SPI microSD (`rv-storage`) | a block service on the shared block server |
| UART seat (`main.rs:1553-1602`) | a seat writer service |
| rv-board (TMP451, DA9063) | powerd's five adapter and the time service's RTC |
| Hard-coded LAN servers (`main.rs:1221,1266-1267`), `WRITABLE_DRIVES` (`:934`) | graph values by tailnet name; fsd configuration |

The standalone `rv-*` acceptance images stay; DRIVER-RESTART.md already says so.

**Constraints that stay.**
- **No IOMMU.** Every driver resets its device before enabling DMA, and a crash leaks pins against the 64 MiB limit
  (`rv64/DMA.md:16-21`). So five's restart is safe only after a clean stop, and repeated crashes are bounded by pins.
- **Cedar has no Vulkan.** QuakeSpasm on r600 GL stays the honest exception (`catalog.toml:281-283`).
- **The U74 idle-stall workaround stays.** The 10 ms idle wake stays (`kernel/src/arch/riscv64/context.rs:39-48`;
  `rv64/IDLE-STALL.md:3`). Splitting rv-desktop changes startup ordering and timing, which is exactly where the stall
  appeared: during gpud startup, with the other harts in WFI (`IDLE-STALL.md:27-28`). So:
  - `require` deadlines on five tolerate gaps of several seconds. gpud already waits 30 s, and `cohort.py:375`
    retries once;
  - every timer or scheduling change needs repeated end-to-end board evidence (`IDLE-STALL.md:182-185`).

**Missing pieces on five.**
- ship.py has no riscv64 (`ship.py:16`).
- settingsd and the tray are not built for riscv64 (`catalog.toml:331-335`).
- The browser is not built for riscv64 (`catalog.toml:303-304`).

### 4.5 VMs

- **AArch64 virt.** virtiod carries disk, network, seat and display in one process (`platforms/aarch64.toml:9`).
  Keep one program, but run each function as its own `%service=` line, as apple-usbd does, with virtio reset as the
  quiescence step. Then a block restart doesn't drop the network. This VM is already the restart test bed:
  - `user/service-check/test-vm.py`;
  - `user/init/tools/test-initctl-vm.py`;
  - `aarch64/test-virtio.py` `provider-restart`, `network-restart` and `location-restart`.
- **x86 QEMU** has no desktop platform file. Add `platforms/x86-vm.toml`: q35 with `intel-iommu` or `amd-iommu` (as
  `run-qemu.sh:33-35` already runs it), e1000 (unix-nic), NVMe, xHCI and HDA. It is the only VM with a real IOMMU and
  real pcid, so it is where `RELEASE_ALL`, the IOMMU release proofs and every x86 `service` line get proven before
  indite or the Deck. unix-nic is the DRIVER-RESTART.md x86 reference.
- **The phone layout on virt** (`platforms/phone-vm.toml`) runs fakes: `phone-modemd %backend=fake`,
  `bluetooth-fake`, and `ramdiskd`. Each fake should be a `service` line and is the conformance provider for its
  protocol: wifi-fake, camera-fake and bluetooth-fake each serve the same protocol as the real driver.
- **riscv64 virt.** Add `platforms/five-vm.toml` on QEMU virt with ECAM. rv-desktop already falls back to ECAM there
  (`user/rv-desktop/src/main.rs:938-975`). This proves five's split before the board. It runs under TCG on an x86_64
  host, never on the Mac.
- **The sdm845-lite QEMU board** (`phone/qemu/README.md`) can check the shape of the phone primitives. It "says
  nothing about a real phone" (line 11).

## 5. Migration plan

Each phase ships on its own: an image built from main boots and works after every step. Each step names its proof,
VM first. Hardware runs follow the lab rules: gpuq leases, hallow driver restarts only in a slot, five in batches
after QEMU, and no partition changes on the phones.

### Phase 0: the contract in code (no behaviour change)

1. Register the protocols in `schema.def`: AUDIO (with MICROPHONE ordinals), SCANOUT, SEAT, OETH and OIPL. Move their
   codecs to neutral crates: `scanout` out of `apple-dcp`; `usbd::seat` to `dross_rt::seat`; ethd onto
   `oscar-ethernet`. Proof: `dross/protocol/tests/check.py` and the C and Rust codec tests; every image builds.
2. Add the shared block server and move one provider (ramdiskd) onto it. Proof: `aarch64/test-virtio.py
   provider-restart` with ramdiskd.
3. Add a rule to `init_conf_check.py`: a driver line in `drivers`, `disks` or `services` must be `service` unless it
   is listed as a session root or check. Run it as a warning until Phase 5. Proof:
   `user/init/tools/test_init_conf_check.py`.
4. Write `platforms/x86-vm.toml` and `platforms/five-vm.toml` (graph only). Proof: both boot to the session in QEMU.

Parallel: all four steps.

### Phase 1: clients reconnect everywhere (VM only)

The remaining §2.6 item 4 work:
- windowd keeps running when a seat writer restarts: per-writer epochs on the seat, as touch-seat's keys have;
- audio stream clients see a gap, not an error;
- gpud_drm and the native Vulkan modules report VK_ERROR_DEVICE_LOST and reconnect through a factory;
- block providers answer GENERATION.

Proof: new `test-virtio.py` modes (`seat-restart`, `audio-restart`) and `user/service-check` relays like `eth-relay`.

Parallel with Phase 0 after step 1.

### Phase 2: x86 under supervision

1. On x86-vm: `service` lines for unix-nic, nvmed, usbd and audiod. Prove pcid `RELEASE_ALL` under a crash. Proof:
   `initctl restart` and a forced crash for each, IOMMU on (Intel, then AMD), with traffic across the restart.
2. gpud: a factory for clients, a scanout handoff, then a `service` line. Proof:
   - on x86-vm, `ship.py --restart gpud` with a Vulkan client getting device lost and recovering;
   - then on indite, compared with gpud-dev's measured 1.9 s.
3. ethd native as a `service`; Deck services (deck-input, deck-power, deck-watchdog, sdhcid) as `service` lines;
   acpid with a handoff. Proof: indite, with a restart of each over a second link (Wi-Fi or USB Ethernet); then the
   Deck.
4. powerd's ACPI adapter, then the Deck's S3 under powerd's coordinator. The coordinator must reproduce
   system-pmcheck's phase order, which stays as the check. Proof: the Deck's S3 cycle image (`deck/build-desktop.py --s3-cycles`, `:254`)
   passes with powerd as coordinator.
5. deck-wifi: WFCT with scanning and regulatory, networks from the store. Bluetooth over USB into `btd`. Proof:
   `wifi-control-check` and `bluetooth-control-check` (the same checks hallow uses, `hallow.toml:112-128`) on the
   Deck.
6. Kernel: IOAPIC wired interrupts, then interrupt-driven acpid, deck-input and the i8042. ACPI S5. Proof: x86 QEMU
   first; kernel changes also pass the repeated x86 SMP4 selftest soak (`stability/run.py`, `STABILITY.md:145`)
   before they go to the integrator.

Parallel: steps 1, 4, 5 and 6 are independent; 2 and 3 follow 1.

### Phase 3: five on init

1. pcid in its own process with the DesignWare backend and the MSI receiver. Port rv-desktop's `Broker::serve` users.
   Proof: five-vm (ECAM) and then the board, with nvmed through pcid.
2. gpud cedar takes its function from pcid and owns ASIC init and scanout. rv-gpu's in-process display goes. Proof:
   five-vm with the CPU compositor on gpud's scanout; then a board batch checking the desktop on gpud's scanout (QuakeSpasm is retired; five has no Quake until it
   has Vulkan).
3. usbd, audiod (merged HDA engine), nvmed, rv-net, the SD block service and fsd as `service` lines from
   `platforms/five.toml`. Delete rv-desktop's graph. Proof: five-vm restart tests (the same `test-virtio.py` modes,
   ported), then one board batch covering restart of each driver and a full desktop session.
4. ship.py `riscv64`/`five`; build settingsd and the tray for riscv64.

Each board batch boots several times and reports stalls per boot, because the U74 stall is intermittent (5/17 and
4/11 on two kernels, `IDLE-STALL.md:16-22`). Steps 1 and 2 are sequential; step 4 is parallel with all of them.

### Phase 4: phone authority follows the handle (kernel, VM-checkable)

1. Leases and SMMU domains release on last close, after a proof (UFS run-stop, USB halted). The once-per-boot flags
   go where hardware isn't one-shot. Normal images have no guard and no shared guard window; leases work without the
   probe watchdog. Proof:
   - the sdm845-lite board for the kernel paths;
   - then a phone test image (probe watchdog on) restarting dwc3d and ufsd;
   - then the normal OS restarting them over SSH.
2. Split phone-modemd (ufsd block service, modemd, boot slots). dwc3d drops its UFS duplicates. Every phone driver
   becomes a `service` line. Proof: phone-vm with the fakes as services; then the phone's normal OS with
   `ship.py --restart`.

Parallel with Phases 2 and 3.

### Phase 5: phone device logic out of the kernel, one subsystem per step

Each step deletes the kernel code and its system calls, adds a user-space service on the shared crate, and is proven
on a phone in normal OS mode with the class's shared check.

1. **Touch.** A GENI I2C RMI4 seat writer with its IRQ; delete `TOUCH_SESSION`. Proof: the window check
   (`phone/windowcheck`) and seat input latency measured against the kernel path.
2. **Bluetooth.** A GENI UART HCI transport and the shared `btd`; delete `UART_*`. Proof: `bluetooth-control-check`.
3. **IPC and modem.** `qcom-ipc` (SMEM, SMP2P, GLINK, QRTR, QMI) and the SecureFirmware primitive; the modem service
   holds the MSS session with a handoff; delete `MSS_START`, `MODEM_SERVE` and `QRTR_*`. Proof: GPS fix through
   `location/control`, and a `ship.py --restart` of the modem service that keeps the modem running.
4. **Wi-Fi.** The user-space wcn3990 driver: OETH to netd, WFCT, the shared supplicant; delete `WLFW_DISCOVER`,
   `WLAN_START` and the kernel's DHCP, ARP and ping. Proof: `wifi-control-check` and a download soak like hallow's
   `[features.soak]`.
5. **Audio.** The ADSP through `coproc` and `qcom-ipc`, APR streams and amplifiers in user space, serving AUDIO;
   delete `ADSP_*` and the tone. Proof: the launcher's audio stream from a catalog app on the speaker.
6. **PMIC.** An SPMI bus service; buttons, vibration, battery and RTC on it; delete `PMIC*`. Proof: buttons and the
   battery in the tray.
7. **GPU.** adreno630 as a GPU service and `vulkan-turnip`; a `[gpu]` group in `phone.toml`; delete the `turnip`
   feature. Proof: `oscar-vkcheck` and the compositor on the GPU.

Step 3 must precede steps 4 and 5, which use the same IPC. Steps 1, 2, 6 and 7 can run in parallel with it.

### Phase 6: hallow's remainder

These can start at once and run beside everything above:
- apple-mtp as a `service`;
- apple-ans handoff;
- AGX per-context teardown and firmware recovery;
- AOP and SMC recovery;
- PMGR with reference counting, off and auto-gating, and authority on the handle;
- a reclaimable SIO stream between the deny guard and playback;
- mailbox IRQs for DCP, SMC and ANS;
- device-tree-derived constants;
- the reach safety net only in test images.

Proof: each owner's restart in a hallow slot. Before any storage or USB driver restart, check `init.conf`'s mounts
(apple-usbd's restart under a writable mount once zeroed the data disk, DRIVER-RESTART.md §4).

### Phase 7: shared-code consolidation and deletion

- Wi-Fi: the shared supplicant on the Deck and the phones, and the wcn3990 and kernel WPA copies deleted.
- Bluetooth: apple-bluetoothd and the phone btd merged into one `btd`.
- One HDA engine.
- sdhcid and rv-storage on the block server.
- One watchdog service shape.
- `coproc` under apple-rtkit.
- Turn the init_conf_check rule into an error.
- Delete the exceptions this design removes:
  - the five and phone `catalog.toml` exceptions that rest on a separate graph;
  - `ship.py --system`;
  - the Qualcomm test system calls.

Proof: every platform's full image and its class checks.

### What runs in parallel

```
Phase 0 ──┬─ Phase 1 (VM) ─────────────────────────────┐
          ├─ Phase 2 (x86-vm → indite → Deck) ─────────┤
          ├─ Phase 3 (five-vm → board batches) ────────┼─ Phase 7
          ├─ Phase 4 (phones: authority) ─ Phase 5 ────┤
          └─ Phase 6 (hallow, any time) ───────────────┘
```

## 6. Risks and what can't be the same

- **TrustZone on the phones.** The modem's memory assignment, WLFW's MSA regions and the PAS13 ZAP slot are one-shot
  by TrustZone (§4.3). Those restart only by handoff, and a failed hand-over means a reboot. Firmware is pinned to
  OxygenOS 11.1.2.2 hashes (`driver/qcom-mss/src/seal.rs:48-55`), so a different firmware build cannot start; trust
  should move to the image's manifest. The SCM lane's "uncertain until reset" rule (`qcom_scm_lock.rs:5`) stays:
  after a failed secure call the safe answer is a reboot.
  - Linux restarts the SDM845 modem (subsystem restart). Dross has not attempted that, so this design does not
    assume it.
- **Phone recovery.** A partition change bootlooped both phones on 2026-11-13. Nothing in this plan writes partitions;
  boot-slot marking stays as it is. Test kernel changes in RAM boots first.
- **Probe watchdog removal.** Normal use has never run on a phone (`phone/WATCHDOG.md:211`). Phase 4's first normal
  image needs the attended path and a recovery plan (fastboot) ready.
- **five's U74 stall** (§4.4). It is unexplained. Startup reordering may change its rate, and only repeated board
  boots can show that. If the stall rate rises after the split, keep the split and look at startup timing. Do not
  restore rv-desktop.
- **five's board** needs a powered warm reset (AC alone cannot restart the A00), and it has no IOMMU. A crash restart
  is never provably safe there, only bounded.
- **hallow.** Storage and link drivers carry the session (DRIVER-RESTART.md §7). The trial-boot and session safety
  nets must stay in hallow test images.
- **The Linux-imported code** (amdgpu, radeon, rtw88, hostap) keeps its upstream structure. gpud's reset and re-POST
  must come from Linux's sequences. LinuxKPI coverage is the limit (`driver/docs/plan.md:52-53`).
- **What genuinely differs and stays different:**
  - boot chains;
  - interrupt controllers and IOMMUs, including whether there is one;
  - TrustZone versus iBoot-started coprocessors;
  - each coprocessor's wire protocol;
  - GPU families: Honeykrisp, RADV, Turnip, and Cedar without Vulkan;
  - display engines;
  - power mechanisms: SMC, ACPI S3, RPMh, and none on five;
  - firmware formats and signing.

  The contract puts all of these below the class interfaces, so nothing above a driver sees them.
