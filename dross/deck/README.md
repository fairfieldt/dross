# Steam Deck LCD bring-up

## Current build and acceptance scope

Use the [full image builder](#build-the-desktop-image) from a clean source pin.
The full builder uses OSCR3, a trusted system keyboard/mobile shell and the
catalog's apps, Quake among them. All services, shim, clients and catalog must
match. See [current boundaries](../STATUS.md); earlier physical checks below do
not establish current full-app, physical touch or cursor acceptance.

The earlier370 emulated USB fixture mounted ext4 successfully but later rejected
a flush and failed GUI file operations. A diagnostic non-reproduction is not a
fix or a waiver. Keep matching release CPU file/save/reopen and physical full-app
checks separate from the small `--check` presentation fixture.

## Historical bring-up evidence

The following boot-numbered observations identify retained earlier cohorts;
old worktree names are not build inputs. Boot96 accepted native rendering,
Memory imports, physical scanout, retained pause/resume and Ethernet. Boot99
accepted the service-broker image's corresponding checks.

The LCD Deck now runs a landscape GPU-composited desktop with a real Unix
shell, native shared-window input and dock Ethernet/SSH. The driver uses the
unchanged Linux GPU IP blocks through gpud's native adapter. Both xHCI
controllers enumerate their supported HID interfaces. The owner verified
physical touchpad operation on 2026-11-04. Boot80 also recorded physical
A/B/X/Y, shoulder, Steam, QAM, stick-click and trigger presses/releases, plus
both stick and trigger axes. Boot83 recorded IRQ-driven touchscreen reports,
decoded pointer motion/press/release, all four grips and D-pad directions,
both volume keys, and the ACPI Power event. These establish input delivery;
volume changes and a Power-to-suspend action are not yet connected.
Battery/EC telemetry and the stock SMU automatic policy work. Native Wi-Fi
associated with WPA2/CCMP and passed an exact 8 MiB SSH upload/download using
Wi-Fi as the sole network interface in boot72. Boot109 accepted the current
retained owner’s stop/reinitialize/rejoin with exact data before/after; boot111
separately accepted its no-power branch’s data and EOF cleanup. Boot113 accepted
Wi-Fi in the integrated S0 preparation/abort graph, both8MiB-per-direction
data phases and EOF, retained Vulkan pixels, later window checks and exact
wired data. Host job9789298207214cd58f911d43534ceac8 exited0, and stock SteamOS
return/noBootNext/unchanged BootOrder were verified. Boot114 then accepted
the current canonical Wi-Fi-only Unix ONET/SSH path with an exact 8 MiB
upload/download and all four graphics checks. Boot121 accepted the complete
canonical Wi-Fi desktop: real GUI input, a fresh computed shell reply, PTY EOF,
checked child/compositor exits, firmware display restoration and another exact
8 MiB SSH transfer each way. The bounded compositor queue now flushes writable
clients before declaring overflow; the original scheduling defect also has a
CPU reproduction. See `desktop/native/{SESSIONCHECK,WINDOWD-QUEUE}.md` and
`results/deck-20261104/boot121/`. Real S3 enters and wakes natively, and GPU, USB, touch
and network return with cold GPU performance; the display does not return yet. See
"Native S3" in [PM.md](../kernel/PM.md). Boot79 passed preparation, RTC arming and checked
abort without entering S3. Following Linux's GPU IP ordering improved retained-cycle
rendering from 1,340 to 6,582–6,721 exact frames per 15 seconds in boot83.
Post-cycle voltage, power and idle clocks still differ from cold startup,
and rendering remains 26–28% slower; full DPM recovery is not accepted.
Boot94's controlled removal of two resume clock-limit writes did not establish
an improvement: 9,021 cold versus 6,732 resumed exact frames in 15 seconds.
The candidate is archived and absent from the working driver.
The matched ABI59 control in boot101 produced 9,163 cold and 6,556 resumed
frames. Boot102's workload-lifecycle candidate produced 9,139 and 1,335,
respectively, despite passing the same exact-pixel and retained-client checks.
That severe regression is rejected and absent from the shared driver; passing
functional checks alone does not establish a power-policy improvement.
Boot106 combined that lifecycle with the earlier clock-limit-write removal.
All 11 functional checks passed, but 9,140 cold versus 6,641 resumed frames
still leaves a 27.3% gap. This is not an accepted performance improvement.
Boot112 tested coherent workload-policy state and resume ordering. All 11
functional checks passed, but 9,120 cold versus 6,636 resumed frames still
leaves a 27.2% gap. The candidate was archived and removed. Reported SMU
clock/voltage values do not establish the cause of the measured slowdown.

Accepted checks include eight-CPU startup, AMD-Vi isolation, PSP firmware
loading, all 12 GPU rings, four-level client address spaces, exact RADV pixels,
native Memory imports, physical landscape flips and firmware restoration.
Ethernet passed authenticated transfers up to 8 MiB, including a retained USB
controller cycle. Wi-Fi endpoint closure drained pending frames and stopped
the MAC before releasing its PCI lease in boot76. The
interactive watchdog survived beyond two minutes and recovered after its
feeder stopped. Exact images, source and logs are archived under
`results/deck-20261103/` and `results/deck-20261104/`; see the later sections and
`driver/docs/vangogh.md`.

Boot83 also stopped both firmware storage controllers with interrupts and
BME off, retaining their leases without issuing media I/O. This supports
suspend preparation; it does not provide NVMe or SD storage drivers. Boot91
accepted checked kernel ownership of LPC/eSPI with fresh slave configuration
and bus mastering disabled on the slave. That boot did not exercise kernel sleep preflight. Native110 later accepted
its no-final-write lifecycle. Boot92 accepted a complete
driver preparation/abort cycle, including checked dock-keyboard reset and
touch resume; physical input after that cycle remains unverified.
Boot98 attempted the guarded entry path but returned no visible entry, wake or
recovery acknowledgement. Watchdog, charger cycling and a brief Power press
did not restore observed access; a hard power cycle was requested. The owner hard-cycled it and SteamOS
recovery was verified. Boot99 then accepted the corrected FCH RTC date-alarm
encoding: a fresh alarm fired while awake and its original settings were
restored before ACPI initialization. This does not establish boot98's cause
or a native S3 wake.
Boot103 stopped before suspend because its input-witness duration exceeded
the validated limit. Corrected boot104 again became black and unreachable
after dock handoff, with no observed entry, wake or full-graph acknowledgement.
A hard power cycle restored SteamOS. Neither attempt establishes S3 entry or
recovery; the next attempt needs evidence across the loss of dock access.
Stock SteamOS reports `s2idle [deep]` and the Deck quirk disables s2idle.
The test's feeder may continue for 900 guest-running seconds before the
120-second hardware timer expires. Manual recovery occurred before that
complete horizon, so boot104 does not establish watchdog failure.

Boot105 delivered LinkUp to native-only netd and 1,025 decrypted Ethernet
frames, including 148 ARP frames, before its first TCP accept timed out.
No data phase or Wi-Fi power transition ran. The Mac Python connector also
failed immediately with errno65 against both SteamOS addresses while SSH
reached the same Deck, so this run cannot establish a guest networking
regression. Its host-side cause is still being checked. Evidence is archived
in `results/deck-20261104/boot104/` and `boot105/`.

Boot107 checked a private RAM-breadcrumb collector with validation-only
preparation. It returned automatically to SteamOS and consumed its one-shot
record, but all 4096 saved bytes were zero. This is inconclusive for native
preflight. The experimental source was archived and removed; its private EFI
variable was checked and cleared after collection.

Boot108 used the user-launched Terminal test service to avoid the failing Mac
worker connector. Current Wi-Fi code then passed an exact 8 MiB echo in each
direction with clean EOF and a separate closed-connection barrier. Pause
failed before DMA stop because the TX descriptor allowlist rejected the
intended deauthentication frame. No Resume or post-resume data phase ran.
Boot109 accepted the narrow subtype fix and the complete private Wi-Fi power
cycle: RSN erased, TX/RX idle, MAC/interrupts/BME off with backing retained,
fresh firmware/radio calibration and WPA2 rejoin, then an exact second 8 MiB
echo in each direction. Both replay acknowledgements and healthy control EOF
passed. The same DMA/OETH owner survived the cycle. This is not platform S3,
WoWLAN, retained association or a TCP stream across pause. Source, host/native
proofs and cold/post-rejoin hashes are in `results/deck-20261104/boot109/`.

Boot110 accepted the kernel boundary with its final sleep-register writes
omitted: CPU/AMDVI shutdown and checked restoration, READY1 without RESUMED,
PCI Restore/Thaw and GPU, USB and touch resume. Exact retained Vulkan pixels, a
fresh window/display check and a 1 MiB Ethernet round trip passed. This gives
native preflight and retained D0 PCI recovery evidence; actual S3, the FACS
wake vector and physical input after the graph remain separate checks.

A bounded stock SteamOS reference later completed deep S3 and RTC wake in
22.03 seconds. Its PCI PM logs report D3hot for fifteen endpoints/root ports
before ACPI sleep preparation; native boot110 retained D0. The reference used
`amd_iommu=off`, so it does not validate native AMDVI across firmware sleep.
Trace settings were restored and no records were lost. Source, capture and
ownership gaps are archived in
`results/deck-20261104/linux-s3-reference-110-1/`. Native S3 later worked without
Linux's endpoint D3 transitions.

A separate stock deep-target `pm_test=devices` reference completed normal
GPU, GFX, SDMA and PSP suspend/resume callbacks with no trace loss. It stopped
before late/noirq and PCI-core sleep entry; GPU PMCSR was D0 before and after,
and runtime policy, PM test controls and trace settings were restored. This
does not prove D0 throughout or establish the native performance-gap cause.
Evidence is `results/deck-20261104/gpu-devices-reference-1/live-capture-3/`.

Boot123 captured the intermittent post-GFX-shutdown idle refusal with the
correct installed register-read path: 8,399 predicate reads remained busy;
the first and last GRBM_STATUS words were both `0xa0003028`. The GC10.3 fields
report CP_BUSY and GUI_ACTIVE, while the defined shader-engine busy fields
are clear. This does not establish continuing shader work or its cause.
SMUIO snapshots before shutdown and at refusal both reported state2
(not GFXOFF); they do not prove the state throughout the interval. The driver
retained backing and refused before PCI or kernel entry. Stock SteamOS
returned automatically. Boot120's earlier observer recorded zero reads, so
its default GRBM words remain invalid. Sources, exact images and native logs
are archived under `results/deck-20261104/{boot120,boot123}/`.
Boot125 moved that same idle proof after the existing SMU notification and
RLC stop. It still refused with 8,392 reads and the same first/last status;
the ordering hypothesis is rejected and absent from the shared driver.

Boot122's separate cold HDA probe found D0 with PCI Command0 and refused
before BAR mapping because memory decode was off. It retained its PCI lease
without hardware writes. This supplies no HDA inactivity or power-readiness
proof; see `results/deck-20261104/boot122/`.
Boot126 then verified INTx-mask/MSE-only command transitions while retaining
BME0/MSIoff, and read GCTL0, WAKEEN0 and STATESTS0 through a read-only mapping.
Its controller-reset observations support an isolated owner-policy proposal;
no HDA power transition, runtime audio or S3 readiness was accepted.
Boot129 accepted that reset owner's D0 NoWrite lifecycle: fresh checks before
GPU shutdown and after checked PCI/GPU restoration, final cached liveness
Query before completion, and coordinator/control retention through reset.
The retained Vulkan client, fresh window checks and exact 1 MiB Ethernet
round trip passed. This was a NoHold control; otherwise-identical held128
stopped at the existing GPU idle refusal before HDA restoration. The pair
does not establish Hold causality, PCI D3 or physical S3 recovery. The framebuffer
Hold experiment was later removed: real S3 passes without it and it showed no benefit.

Boot124 rebuilt the complete canonical Wi-Fi image from merged source
`17cb7c7`, including the framebuffer guard foundation with default unix-only
kernel features. All 19 ELF modules had loaded differences from boot121, so
the full graphics, GUI/PTY/cleanup and fresh 8 MiB-per-direction SSH checks
were repeated and passed. Evidence is `results/deck-20261104/boot124/`.

## Hardware and recovery

Reserve `deck` in gpuq before physical access. Run on controller `ms.tdf.sh`
through `gpuq --on deck run ID -- lockf -t 3600 /tmp/deck.lock COMMAND`, retaining
one legacy lock. Release only after restoring the device and owned boot files.
See [controller coordination](../stability/HARDWARE.md#controller-reservations-five-and-deck).

Test unit: Jupiter LCD, BIOS F7A0133 since 2026-11-05 (F7A0131 before), AMD Van Gogh `1002:163f`, eight logical CPUs.
The Anker A8380 dock contains an RTL8153 (`0bda:8153`) and VIA USB hubs.
The recovered SteamOS CPU inventory confirms no x2APIC or TSC-deadline support.
The kernel now selects MMIO xAPIC and its calibrated one-shot timer on this CPU.
Eight-CPU AMD QEMU checks with `-x2apic` passed startup, timers, IPIs, DMA and
nested-hub input; the Intel x2APIC regression also passed.
The removable SanDisk Cruzer has serial `4C530000270104204405` and FAT UUID
`1E41-5AEB` (`DROSSBOOT`). Resolve by identity, never by a remembered `/dev/sdX`:
enumeration order changes across boots. SteamOS is on the Kingston NVMe disk.

SSH is `deck@192.168.0.206` on Ethernet (`192.168.0.94` is Wi-Fi). The SSH host
key was enrolled under the Wi-Fi address, so use `-o HostKeyAlias=192.168.0.94`
with the wired address. There is no known tailnet hostname for this Deck. The
tailnet machine named `steamdeck` is a different computer.

Passwordless sudo is configured by the owner in
`/etc/sudoers.d/zz-deck-nopasswd`. SSH is enabled at boot.

macOS Shortcuts `computer2poweroff` and `computer2poweron` operate the charger's
smart plug. AC attach was proven without a button press after a clean shutdown,
20 seconds to finish shutdown, 15 seconds with the plug off, then power on.
This does not turn off a hung Deck while its battery is connected. Allow several
minutes for recovery, not just a short SSH timeout.

SteamOS exposes `/dev/watchdog0` (SP5100 TCO, MMIO `fed80b00`) and
`/dev/watchdog1` (WDAT, table-defined MMIO `feb00000`). Both intentional Linux
expiry tests returned to SteamOS. The first WDAT-enabled EFI/dross attempt
failed to recover after handoff. Boots 2–5 subsequently exposed a loader panic
before ExitBootServices: the WDAT legacy view kept reporting 600 instead of the
requested 120. Disabling the standard UEFI watchdog and moving RESET before
COUNTDOWN did not fix it; those candidate changes were removed.

For this AMD EFCH controller the loader now performs Linux's decode/clock setup,
uses the enabled ACPI MMIO watchdog alias and issues START then TRIGGER as
distinct writes. Boot 6 verified counts `[600,600,600,600,120]` after
STOP/REBOOT/COUNTDOWN/START/TRIGGER, reached "leaving boot services", then
recovered to SteamOS without an AC cycle. `/sys/class/watchdog/watchdog0/bootstatus`
was 32 (hardware watchdog reset). This proves recovery from that attempted
handoff, not successful kernel execution or post-EBS timer operation.

Boots 9–10 isolated a separate firmware handoff failure. A runtime variable
checkpoint stayed at stage 0, and a raw CF9 reset immediately after the exit
call was never reached; the hardware watchdog recovered both attempts. Boot 11
changed only the handover allocation type from OS-defined `0x80000001` to
standard EFI LoaderData and kept that reset probe. It returned to SteamOS
within 45 seconds with watchdog bootstatus 0, establishing that the exit call
returned. This matches [uefi-rs issue 1375](https://github.com/rust-osdev/uefi-rs/issues/1375).
The reset probe was removed. The loader now records every handover allocation
and splits the final EFI descriptors to mark those exact pages Kernel in
BootInfo. It rejects overflow and missing allocations instead of truncating
the map. Host checks cover reclaim safety, descriptor boundaries and errors;
the eight-CPU xAPIC/native timer regression also passed.

The authorized observation camera is exactly **C922 Pro Stream Webcam**
(`046d:085c`, serial `F87BA25F`). Select that device explicitly for video only;
do not enumerate or open other cameras, microphones or default devices. The
2026-11-07 exact-device helper and before/dross/SteamOS captures are retained in
`results/hardware-recovery-20261107/` and
`results/continuing-work-20261107/deck-pilot/`. The old camera HTTP server is not
running. Firmware renders in portrait 800x1280 orientation; inspect the actual
frame rather than treating capture success as a successful boot.
The default automatic exposure washed out the loader text. For readable console
captures, `uvc-util` from `jtfrey/uvc-util` commit `8110da7025c9` was built in
`/tmp/deck-uvc-util`; select vendor/product `0x046d:0x085c`, set
`auto-exposure-mode=1`, `exposure-time-abs=50`, `auto-focus=false`, `focus-abs=40`.
These settings are appropriate for the bright boot console; SteamOS looks dim.
Restore `auto-exposure-mode=8` and `auto-focus=true` for ordinary automatic use.

## Isolated first image

From `dross/`, run `python3 deck/build.py`. It writes only
`target/deck-smoke/`: kernel, native `platform-smoke` as init, a 120-second
`watchdog.seconds` module, `boot.trace`, and the bundled EFI loader `DROSS.EFI`, with a hash
manifest. The native program waits for a notification deadline for 20 seconds,
then asks the kernel to reset. It does not touch PCI or start DMA devices.
`boot.trace` flushes `DROSS-BOOT.LOG` to the test volume before leaving firmware.
After handoff, lower-right green/blue/magenta blocks mark ExitBootServices,
watchdog rearming and the final jump; yellow marks kernel entry, before its
console clears the panel. With `boot.trace` only, runtime-variable writes mark
stages 0 (before exit), 1 (exit returned), 2 (watchdog rearmed), and 3 (before
the page-table switch). `DrossBootTrace-14be9f1c-227c-4464-bb34-b563545be911`
contains `DROS` and the stage byte, following efivarfs's four attribute bytes.
No filesystem or boot-service calls happen after exit. `python3 deck/test-boot.py`
checks the native timer, FAT trace and persisted stage in QEMU with a real FAT
image; vvfat is unsuitable for repeated trace replacement.

A SteamOS update can flash the BIOS and remove three things this setup needs: the
`BootD030` entry, the IOMMU setting below and passwordless sudo. Check all three after
any update. The image lives at `EFI/DROSS/DROSS.EFI` on the Cruzer. Test entry `BootD030`
was created using `efibootmgr --create-only`; BootOrder remains
`0000,2001,2002,2003`. Select tests with BootNext, never by replacing the default
SteamOS entry. Verify the USB serial, image hash and absence of an existing
BootNext before each attempt. Unmount and sync the USB filesystem first.

## Evidence and remaining work

Source, machine inventory, ACPI tables and camera frames are archived under
`results/deck-20261103` outside this branch.

The initial emulated AMD boot exposed a loader bug above 512 GiB. The direct map
now uses all needed PML4 slots, and kernel paging clears the whole identity
half. An eight-CPU AMD QEMU boot subsequently reached native init and returned
successfully. The Deck's high framebuffer BAR needed explicit coverage because its GOP
address may lie outside firmware memory-map descriptors. Boot12 below validated
the corrected physical handoff.

The first physical attempt stopped before any confirmed kernel output; it did
not reach `boot ok`. Later, readable captures distinguished the pre-EBS watchdog
panic from the remaining handoff problem. A camera-visible logo does not
establish kernel progress.

Boot 12 passed the physical CPU/timer check with the standard EFI allocations
and explicit preservation map. The camera captured all eight CPUs online,
the xAPIC timer self-test, AMD-Vi initialization at `0xa0200000`, native init,
and `platform-smoke: timer wake passed; returning to firmware`, followed by
`system: exit requested by init with code 0`. SteamOS returned with runtime
stage 3 and watchdog bootstatus 0. This establishes kernel, SMP, timer and
basic IOMMU initialization; physical USB DMA and networking still need their
own acceptance. The early framebuffer uses an uncached BAR mapping, and COM1
is enabled only after a bounded loopback test (the Deck reads status zero for
its absent UART). The exact image, manifest, source patch and frames are in
`results/deck-20261103/boot12`, with the completion visible in frame 39.

The initial firmware inventory had no IVRS or IOMMU PCI function. On 2026-11-03,
the exact installed F7A0131 image's `CbsSetupDxeFF3` IFR identified IOMMU at
`AmdSetup-3a997502-647a-4c82-998e-52ef9486a247`, data offset `0xCF`, one byte,
Disabled=0 / Enabled=1. The 1,474-byte efivarfs object (four attribute bytes plus
0x5BE data bytes) was backed up locally in the results archive and on the Deck
as `/home/deck/dross-bringup/AmdSetup-before-IOMMU-F7A0131.bin`. Only data byte
0xCF changed from 0 to 1; attributes and all other bytes were verified unchanged,
and the variable's immutable flag was restored.

F7A0133 reset this byte to 0. Its CBS setup module is byte-identical to F7A0131's, so
the same offset applies; the byte was set again, with a backup at
`/home/deck/dross-bringup/AmdSetup-before-IOMMU-F7A0133.bin`.

SteamOS subsequently booted successfully with the new `00:00.2` Van Gogh IOMMU
and a 420-byte IVRS table. Its Linux command line still says `amd_iommu=off`.
Physical acceptance of the dross backend remains necessary; never bypass DMA
isolation to get a driver running.

An AMD-Vi backend is now implemented behind the same DMA capability API as
VT-d. It uses IVRS discovery, explicit blocked device entries, four-level page
tables, a command ring with bounded completion waits and an MSI event log. It
currently rejects multiple units/segments, firmware reserved DMA regions and
takeover of an already active unit. The captured Deck IVRS now has routing
coverage tests: shared aliases, ACPI-only devices and interrupt-source IDs
cannot receive independent PCI DMA domains. Their firmware interrupt/System
Management flags are retained in blocked entries. Tests additionally prove
ordinary DMA is denied with SysMgt=1/IW=1 while TV remains zero.

QEMU 11.1 checks on AMD with SMP 1/4/8 passed, including allocation rollback,
sentinels proving denial before attachment and after domain teardown, normal
DMA round trips, write protection, unmap of cached access and reuse of the same
IOVA for different backing. USB boot keyboard and mouse also pass through AMD-Vi.
The host ACPI suite includes truncated/invalid IVRS and variable-length entries.
Run from `dross/`:

```
IOMMU=amd PROFILE=release SMP=8 INIT_CONF=/dev/null KERNEL_FEATURES=audit-test ./run-qemu.sh
```

QEMU must have `dma-remap=on`; its default off mode bypasses translation. QEMU's
AMD fault records report synthetic access flags and zero addresses in this
version, so the test asserts the actual backing-memory contents in addition to
requiring an IOMMU fault record. This is emulator correctness evidence, not
acceptance on the Deck.

`usbd` now traverses boot-attached USB hubs with bounded power/reset waits, nested
xHCI routes and transaction-translator ancestry. Unit checks cover inherited TT
paths and route-depth limits. QEMU tests pass with keyboard and mouse behind two
nested full-speed hubs through AMD-Vi, and one hub through VT-d. Physical boot 16
also accepted the Anker's high-speed and SuperSpeed hubs, read the Cruzer's
capacity and passed Ethernet traffic behind the SuperSpeed hub. Hub hotplug is
not implemented. Reproduce emulation with `USB_HUBS=2` added to the QEMU command above.

After CPU/timer/framebuffer and dock acceptance, proceed to the second xHCI
controller (the Deck's built-in input), portrait-panel orientation and the GPU.

The I/O image now starts a separate usbd on `04:00.4` with bootstrap value
`controller=0x0404`; the default instance owns the dock's `04:00.3`. QEMU checks
exercise two independent xHCI instances with Ethernet on one and keyboard/mouse
behind a hub on the other. The Deck's `28de:1205` mouse interface is not boot
subclass. Its captured 65-byte report descriptor is verified before using the
fixed byte-oriented mouse decoder, and SET_PROTOCOL is not sent to it.

Physical boot 19 initialized both internal keyboard and mouse endpoints while
the dock again passed all six Ethernet echo sizes. Two hardware defects were
fixed: ports left enabled by firmware still needed reset to clear their old
device addresses, and optional SET_IDLE requests stalled both internal HID
interfaces. EP0 now recovers through Reset Endpoint and Set TR Dequeue Pointer,
skipping the rejected TD before the next setup. The actual device exercised
this recovery twice and completed the following descriptor/configuration
requests. Bluetooth enumerated but has no driver. No physical key or touchpad
motion events have been accepted yet; the owner was AFK. HID descriptor captures
and the complete console are in `results/deck-20261103/hid-reports.json` and
`boot17` through `boot19`. No vendor gamepad, touchscreen or haptic support is
claimed.
The native USB CDC-ECM driver now scans the device's configurations, selects ECM
by its descriptors/union, reads the station MAC, configures the data alternate
setting and handles bulk Ethernet plus link notifications. An `ethernet`
bootstrap channel exposes the existing OETH v1 protocol to netd without passing
PCI/USB/interrupt authority. TX/RX software queues are bounded at 32 packets;
fatal errors close the channel while retaining DMA backing until teardown.

Linux `drivers/net/usb/r8153_ecm.c` supports the RTL8153 in this mode, with vendor
access only needed for optional PHY management. No vendor-mode register or
firmware port is needed for the accepted ECM path.
The recovered dock descriptors confirm configuration 2 is ECM: control interface
0, data interface 1 alternate 1, interrupt IN 3, bulk IN 1 / OUT 2 at 1024 bytes.
Boot 16 passed link-up, ARP and exact, checksum-checked ICMP echoes of 60, 64,
128, 512, 1024 and 1514 bytes to the wired Linux host at `192.168.0.82`. That
host independently captured every request/reply, with the expected MAC and IP
addresses. This verifies physical USB DMA and packets, not throughput or the
full IP-service integration. The current DHCP lease `192.168.0.206` was reused
only while SteamOS was offline. Gateway/Mac-target attempts had no ARP reply;
the USB packet trace showed successful TX and incoming multicast/broadcast.

Reproduce the hardware image with `python3 deck/build.py --io --address
192.168.0.206 --gateway 192.168.0.82` (the latter is the echo peer for this test).
The address must belong to the dock MAC on the current LAN. The image starts
pcid/usbd and the native packet client, leaves results visible for five seconds,
then reboots. It omits the general selftest and all disk-writing clients.

The first dock test stalled for about 32 seconds during firmware takeover and
missed its client deadline. usbd now keeps bus mastering disabled during
ownership handoff, domain attachment and controller reset, enables it before
installing live rings, and clears legacy SMI events as Linux does. Ownership
handoff then completed in milliseconds and device setup in about 1.4 seconds.
Enabling bus mastering only after the interrupter was enabled failed in QEMU;
that candidate ordering was removed. Packet dumps used for diagnosis were
also removed. Evidence is in `results/deck-20261103/boot13` through `boot16`.

`python3 deck/test-ecm.py` builds an isolated test image and runs QEMU's USB
Ethernet device behind a hub through AMD-Vi. Acceptance passed: Info first,
link-up notification, ARP and exact, checksum-checked ICMP echoes in 60, 64,
128, 512, 1024 and 1514-byte frames. The multiple-of-64 cases check explicit
zero-length-packet termination. This verifies native channel-to-USB-to-network
traffic independently of the physical acceptance above; IP-service integration
and throughput remain untested.

gpud currently initializes SI engine blocks; its NBIO 7.2 register bridge is
the first accepted modern block. Van Gogh needs modern
GFX/GMC/IH/SDMA, firmware/PSP/SMU handling, APU memory support and a new display
handoff. Preserve the D700 path while extending the platform and driver.
The new [Van Gogh source map and discovery intake](../../driver/docs/vangogh.md)
records the Linux blocks, read-only probe and firmware-table parser. The capture
script collects the dock's full USB descriptors and GPU IP descriptions from
SteamOS before any driver detach. Parser/probe tests and the Linux musl build
pass. `python3 deck/build-gpu-probe.py` builds a bounded native Linux-ABI image
with the musl gpud and `probe --read-only 0000:04:00.0`. Physical boot 20 passed:
the correct VFCT VBIOS, BAR5 register mapping, `RCC_CONFIG_MEMSIZE=0x400` and
1024 MiB UMA, followed by gpud exit 0 and clean reset. Engine initialization
and GPU composition remain pending. Boot 21 additionally passed the unmodified
Linux NBIO function table with the explicitly supplied captured discovery
binary; the GPU probe build now includes it as `/discovery.bin`. This is a
register-access bridge, with automatic hardware discovery and initialization
still pending. Source, Linux mock checks and camera evidence are in `boot21`.

SteamOS reports a 32-bit HPET main counter on this Deck. TSC calibration now
reads the reported counter width and computes elapsed HPET ticks across a
32/64-bit wrap. Kernel audit checks exercise both wrap widths; physical timer
calibration and notification deadlines passed on physical boot 12.

## GPU desktop and Ethernet service

Boot 44 passed RADV native-Memory imports, the GPU compositor and physical LCD
scanout: 481 completed flips in the bounded fixture, with both windows closed
and firmware ownership restored. The display currently uses the panel's
800×1280 firmware coordinates. The evidence is
`results/deck-20261103/boot44/{kmsg.txt,contact.png,manifest.json}`.

The dock's CDC-ECM endpoint now also feeds the existing Netstack3 service. Its
static IPv4 address reused the dock's active DHCP lease, 192.168.0.206/24, with
gateway 192.168.0.1. Authenticated Dropbear SSH on port 22 executed commands
inside dross over Ethernet. This is separate from SteamOS SSH on port 22.
The image used a dedicated development client key and host key, kept in
private local identity storage; it does not reuse the QEMU suite's identities. Dropbear
is compiled without syslog, so its `-E` flag is unavailable. Password
authentication and forwarding are disabled in its build.

Network bootstrapping uses `channel ethernet`, `netservice network`, dock
`usbd @ethernet=ethernet`, and
`unix-netd @ethernet=ethernet @network=service` with explicit `ip`, `prefix`
and `gateway` values. The internal controller still runs as a second usbd
instance (`controller=0x0404`). HID enumeration and decoder checks passed;
physical typing/pointing has not been observed while the operator is away.

## Interactive watchdog

`deck-watchdog` feeds the loader's already-armed 120-second EFCH timer once per
second. It verifies the LCD Deck GPU/SMBus IDs, decode, ACPI alias, resolution,
running state and countdown before writing; every trigger must reload 119–120
seconds. It receives only the explicit 4 KiB MMIO resource, not all physical
memory. It never changes the timeout, enables decode or disarms recovery.

Boot 46 ran the interactive GPU shell past 187 seconds. The test service fed
for 140 seconds, then stopped. The watchdog subsequently reset the Deck before
init's 330-second fallback; SteamOS reported watchdog bootstatus 32. Evidence
includes `kmsg-fed.txt`, `kmsg-before-expiry.txt`, `interactive.png` and
`recovery.txt` under `results/deck-20261103/boot46`. A missing/hung feeder or
stalled OS therefore still permits hardware recovery. This does not detect
every application stall while the separate feeder remains healthy; SSH can
restart a driver or reboot a responsive OS.

The explicit init directives used here are `physical NAME BASE SIZE` (a
page-aligned subresource) and `channel NAME SENDERS` (duplicated sender end,
then one receiver). Existing two-token channel declarations keep one sender.
Both xHCI drivers send seat events to the GPU session. Per-controller pointer
state and held-key policy remain in usbd; a centralized multi-device seat is
not implemented. The AMD-IOMMU QEMU run with two USB hubs passed native/API,
DMA-fault, keyboard and mouse regression checks after these init changes.

## Build the desktop image

From the repository root, with the Rust targets, Zig, glslc, make and Python
used by the existing driver/Unix builds installed:

```sh
python3 dross/deck/build-desktop.py \
  --firmware /path/to/captured-firmware \
  --address 192.168.0.206/24 --gateway 192.168.0.1 \
  --data --quake-data /path/to/private-quake-data \
  --source-sha "$(git rev-parse HEAD)"
```

The image holds no SSH secret. The machine makes its own host key on its first connection and keeps it on its data disk;
root logs in with the machine's own key (`python3 dross/desktop/tools/machine_keys.py deck`, whose public half the
build authorizes; `--authorized-key PUB` for another, and copy the `.pub` to a build machine other than the Mac).

Use the dock's reserved address, not another machine's address. Supply the
ten captured `vangogh_*.bin` files and dedicated development SSH keys. The
Dropbear private host key stays in local build output and the image; do not
commit or publish that image. The QEMU test keys are not used.

`fetch-mesa.py` downloads the 28 pinned Alpine packages in `mesa-packages.json`
and verifies every SHA-256 before extraction. No host packages are installed.
The desktop builder compiles the driver, DRM adapter, native services, Vulkan
renderer and Unix tools. Output is `dross/target/deck-desktop/DROSS.EFI`, with
component hashes, init configuration and package provenance beside it. It
does not write USB, change boot entries or boot a machine.

The full image runs the offscreen checks, starts the watchdog feeder and opens
BusyBox in the landscape desktop. Super-Space opens the exact hardware catalog:
Scrawl, Notepad, Six, Terminal, Oscar, webb3, Python, Every Control, Doom and
Quake. Quake is a native program on the RADV driver module, on Vulkan bus04.
Windowd and each GPU program receive separate native gpud connections. The
trusted keyboard is packaged with OSCR3/mobile
wiring; QEMU touch tests do not establish physical touch usability. Every program
comes from this build. Fonts, spelling data, the Webb3 CA
and Freedoom are in the boot runtime; private Quake data stays in the user's
`Quake/` folder on `/data`.

Build from a clean checkout or a verified source archive. `--source-sha` names
that source; boot prints it and the app hashes. `--quake-data` must contain
`id1/pak0.pak`. The builder prepares `target/deck-desktop/data-root`, with
`home/` (Quake's data in `home/Quake/id1/`) and editable `src/`. `--source-tree` can choose another project.
`--six` additionally fetches and prepares the pinned compiler, Git and language
tools under `tools/`, with links from the boot root. Six is present with or
without those tools. Tool wrappers put compiler temporary files and Cargo/cache
state in `/data/.six-tools`; the original tool binaries stay under `/data/tools`.
Git trusts only the configured `/data/src` project when copied files retain the
builder's ownership. Runtime libraries keep their existing lookup order. A
project built offline needs its vendored dependencies.

Copy the prepared data tree to the confirmed ext4 data partition as a separate
installation step. `--data` mounts the first USB disk's first Linux GPT partition
at `/data`. The builder does not format or copy to a physical disk. Files and
source are separate broker roots, with fresh connections for each app start.
`desktop/ui-native/test-qemu.py --six-deck` tests the Six disk layout with the
CPU window server.

`--sd-data` instead grants the exact qualified O2/SH64G block owner to fsd and
pins its ext4 UUID. It preserves USB input and optional dock networking without
giving USB the block channel. The docked finite pilot below qualifies SD-backed
storage with the full desktop startup; undocked boot remains a separate gate.

For a full image installed at a captured named SD EFI entry, add
`--boot-return-policy /absolute/results/frozen-return/boot.return` to the
`--sd-data` build. Generate it with `stability/boot_return_policy.py` from the
exact current/return EFI snapshot. This packages the freshly built init and
frozen return policy without `boot.trace`; USB and check defaults are unchanged.
`cargo xtask image deck ... -- --sd-data --boot-return-policy FILE ...` forwards
the same input. See `stability/BOOT-TARGETS.md` for the complete command and
controller binding. The builder does not install or select the named entry.

On a Linux build host, `deck/sd-desktop.py` can package a retained, hash-verified
production desktop and a pinned `sdhcid` module from the qualified storage source.
It requires `--state` from `sd-state.py`: a clean, read-only stopped export of
the current owned USB namespace. The original snapshot, immutable factory
reference and mutable overlay remain separate. Home, edited source/projects,
`.six-tools`, ownership, links, xattrs and nanosecond mtimes are preserved. Known
RAM-root links/configs point into that same namespace; user files are not rewritten.
Pass the archived packaging
commit, the SD module's own source commit, the retained bundle SHA256, new output
and loader-target directories, and the retained mtools directory. It emits a
finite full-desktop profile and a production profile with explicit component
provenance, a measured-size ext4 seed, and the unchanged exact-card GPT layout.
A root Linux build populates a new owned ext4 image and uses a temporary owned
loop mount to retain subsecond mtimes. It never installs or changes boot entries.
The captured state must still match the stopped USB namespace before migration;
refresh and rebuild if the user has changed files since the export.

The finite ESP contains `EFI/DROSS/SD-DROSS.EFI`; the production ESP instead
contains `EFI/DROSS/SD-PRODUCTION.EFI`. Each packaged file is read back and
hash-checked, and each profile records its path in `sd-desktop.json`. Neither
profile includes a removable `BOOTX64.EFI` fallback.
The first finite boot is intended for a separately reviewed temporary create-only
SD boot entry and BootNext, without adding SD to BootOrder. The finite profile
starts the full desktop, observes it for 30 seconds and requests an ordinary
reboot; it leaves the firmware watchdog available and omits the feeder. Both
profiles omit `boot.trace`, which otherwise writes a trace and runtime variable.
The named production path passed a docked one-shot boot under ticket117 using
the standard a56 desktop. Terminal, keyboard, SD-backed files and both saved
8192-byte patterns were observed; one normal SSH reboot returned to SteamOS in
25.3 seconds. The exact `Dross SD` entry D032 remains outside the unchanged
BootOrder, with no BootNext. USB and SD user inventories matched before/after.
Evidence: `results/deck-sd-main-functional-20261108/controller-named-a56/`.
Manual Boot Manager selection, current-production undocked acceptance and Six
GUI usability on SD remain separate gates; the cold CLI measurements are below.

A later named production trial from published source `f1a26f3f` appended D032
after the existing BootOrder entries. It booted the expected production image
and passed SD save/sync/reopen and source/Git checks, but one normal reboot
started Dross again. SteamOS return was not observed within 180 seconds. The
appended entry is a suspect; this observation alone does not establish the
firmware's cause. Keep D032 outside BootOrder as in the qualified ticket117
route, and retain device custody until a verified return or explicit handoff.
Evidence: `results/deck-sd-e17-20261109/named-main-f1-run/`.

A current-main trial from `489fa425` also returned to Dross after one normal
`busybox reboot -f`, with D032 outside BootOrder before boot. All eleven captured
raw boot variables matched the successful ticket117 baseline byte for byte;
the x86 FADT reset implementation was unchanged. The running image, SD driver,
mounted data, source hashes and fresh save passed, and the save survived that
reboot. Automatic SteamOS return failed. After manual SteamOS recovery,
independent closed readback passed, including the saved file, preserved home,
source, tools, GPT and EFI images. Keeping D032 outside BootOrder alone therefore
does not establish a reliable return.
Firmware state outside those variables, changes during boot, runtime changes
and card/controller state remain unseparated. Retain custody and do not repeat
reboots without a recovery plan.
Evidence: `results/deck-copy489-prep-20261109/named-copy489-run/ROOT-QUALIFICATION.json`
and `BOOT-ROUTE-COMPARISON.json` in the same directory.

A preceding removable-fallback trial booted the desktop but did not preserve
the intended default route: after both recovery sequences, an automatic SD
entry was found ahead of SteamOS in BootOrder. Removing it from BootOrder while
retaining that entry did not resolve the next boot. The fallback file and exact
automatic entry were withdrawn; saved files and the named production image
were preserved. Do not reuse that trial as a normal-return guarantee.
Evidence: `results/deck-sd-main-functional-20261108/controller-deploy-a56/`.

Installation must preserve the previous qualification filesystem externally
before replacing it, keep one exclusive media descriptor throughout, and verify
both GPT copies unchanged. A small seed does not claim the whole data partition's
capacity, and no sparse-copy shortcut assumes the physical card is zero.

The captured full tree occupies about 1.62 GB of a 2 GiB filesystem, leaving
525,590,528 bytes free. All 13,545 captured objects match the image in
`results/deck-sd-desktop-20261108/state3-image-audit.json`. The first stateful
QEMU native write hit its existing 20-second service bound; later Unix save
and independent cold native/Unix readback passed. That first cohort remains a
failure, retained under `qemu-state-1`; the cold verify and wrong-source rejection
are under `qemu-state-2`. GCC and Git start in QEMU, but the earlier factory
Rust startup exceeded its 180-second control
bound; this remains an unqualified usability result for that pilot. The current
driver uses validated four-bit support at the same 25 MHz clock, switching the
card before the host. Reads batch at most 64 KiB through CMD18 with a programmed
block count and AutoCMD12. Polling waits within a batch share a one-second
deadline; this does not bound time spent preempted or executing ready transfers.
Single-sector reads keep CMD17, and writes retain bounded single-block CMD24. There is no DMA
or automatic error recovery: a transfer failure poisons the owner.

Two later cold physical runs of the full production desktop saved, synced and
reopened SD files, then cleaned, built offline and executed a small Cargo project.
Cleanup/build/execution took 167.585 and 172.048 seconds; Cargo build alone took
110.174 and 158.292 seconds. The previous driver failed to finish the same cold
build within 298.964 seconds. A native 2 MiB read fell from 3.28 to 0.86 seconds
with 64 KiB requests, while Linux direct I/O took 0.039 seconds on the same card.
Cold tool startup remains slow and variable: first Git status took 67.723 seconds
in one run and 4.829 seconds in the other. These are end-to-end SD measurements,
not a sustained GPU-clock or throughput claim. Native polling changes without
an end-to-end improvement were discarded. The tested driver source was
`e18ace92a9eb47a784e3b899a3d595018f578d54`, with independent completion/error
tests added in `f1a26f3f23b971294a73ecf3b700718cfff0fde1`.
Evidence: `results/deck-sd-e17-20261109/PERFORMANCE-RESULTS.json`,
`full-multiblock-1-run/`, `full-multiblock-2-run/` and
`cold-after-e18-run2.json` under that archive. The cold Linux readback matched the
new save and every one of the 13,577 captured old namespace objects after the
normal return. Power-loss durability was not tested.

The existing ext4 filesystem was grown within its unchanged data partition,
preserving the stopped original filesystem backup and both exact GPT copies.
Its usable filesystem capacity is 60,665,737,216 bytes. Standard `--sd-data`
builds use canonical `/data/home`, `/data/src` and `/data/tools`; the earlier
`release-deck-main-42d75aea366f` namespace remains intact. Source updates preserve
the complete previous source tree under a unique `Previous-*` directory before
installing fresh factory source. Home, tools and user projects must survive an
update; do not reinstall a seed over this live filesystem.
`sd-desktop-check` provides a separate finite diagnostic with stage marks around
exclusive creation of a new file, write, sync, close, reopen and read. Its service
bounds remain 20 seconds. It never truncates an existing user file.

The physical docked pilot under ticket81 booted the unique SD EFI through a
temporary full SD device path and BootNext, with the USB EFI left unchanged.
Native and Unix paths each saved, synced and reopened a new 8192-byte file;
independent SteamOS readback verified both after the normal return. The native
save lifecycle took 0.708 seconds. The full 11-app launcher and all three
production Vulkan checks logged success. Exact original EFI settings and USB
files were restored, protected SD ESP/GPT hashes matched, and owned descriptors,
mounts, receivers and inhibitor were cleaned before the actual lease release.
Evidence is in `results/deck-sd-desktop-20261108/pilot-attempt-4/physical-pilot-4/`.
This is a bounded boot-path proof, not cryptographic firmware attestation.

Physical Rust `--version` was killed and reaped at its 8-second diagnostic bound;
tool usability remains unqualified. That pilot's camera missed the GUI interval.
Earlier host
preflight and emulator failures remain in their original attempt directories.
The installed filesystem now contains live saved files: future activation must
update only the ESP while preserving data and GPT, rather than reinstalling the
seed. At that pilot milestone the finite diagnostic had no watchdog feeder and
production had not been activated; the later named production proof is recorded
above.

Ticket83 then booted the integrated `6731fbf7` release candidate and fresh SD module
from an ESP-only replacement, preserving every byte of the live data filesystem
during installation. Native and Unix paths verified both existing 8192-byte
files. A new 43,766-byte SD log passed create, sync, close and reopen in about
0.599 seconds; independent SteamOS readback matched it. The 11-program launcher
and all three Vulkan checks passed, and the camera shows Terminal and the
on-screen keyboard. Normal SteamOS return took 146.53 seconds. Protected ESP/GPT,
original USB files and full EFI settings matched before actual safe lease release.
Evidence and the photo are in
`results/deck-sd-desktop-20261108/offline-preparation-4/pilot-continuation-1/physical-docked-1/`.
The retained new-main QEMU first-write timeout was not reproduced by that physical
log write; its cause remains unresolved. Undocked operation, individual app/input
acceptance and Rust startup remain separate gates. The prepared offline finite
profile removes dock readiness and log-receiver dependencies, but is not yet
installed or physically qualified.

`--proxy IPv4:port` passes a SOCKS5 route to Webb3. `--webb3 HOST:port` defaults
to `webb3.tdf.sh:443`; `--webb3-at IPv4:port` can specify its direct address
while retaining its TLS name. The restricted LAN listener on port 8789 requires
an explicit override. Native DNS and real enrollment are separate gates.
Stock pinned Tailscale and `/etc/tailscale.sh` are staged but not started;
manual startup uses persistent `/data/var/lib/tailscale`. No auth key is packed.

`--check` runs the bounded presentation/restore fixture, then Quake's timedemo, then
reboots. It does not build the full apps or need source inputs, but it needs
`--quake-data DIR` with `id1/pak0.pak` (not with `--s3-cycles`). SSH listens on the
supplied IPv4 address, port 22. `logdump` drains the current kernel log.

The Quake check is the Deck's GPU game test: native `oscar-quake` on the RADV
driver module, through the image's own session and launcher, with its Quake
folder a read-only RAM copy (`ram-assets`, as in the Mac Pro benchmark). Quake
runs `timedemo demo1` and quits by itself; `quake-check.sh` then judges it from
Quake's own log lines and fails the boot's checks unless it finds the timedemo
result (`969 frames ... fps`), frames shown with every one copied on the GPU
(`gpu_copied` above 0, `cpu_copied` 0, summed over the `oscar-quake: timing`
lines) and `oscar-quake: quit`. A pass logs `quake check: PASS` before init's
`all checks passed`. Build and run it under the Deck's lease:

```sh
cargo xtask image deck --out RESULTS/deck-check --source SHA -- \
  --firmware FIRMWARE_DIR --address 192.168.0.206/24 --gateway 192.168.0.1 --check --quake-data QUAKE_DIR
echo '{"required": ["quake check: PASS", "all checks passed"]}' > RESULTS/deck-check-options.json
python3 dross/stability/run_manifest.py prepare --target deck --source SHA \
  --profile deck-boot --seconds 300 --artifact HOST:RESULTS/deck-check/DROSS.EFI \
  --options RESULTS/deck-check-options.json --out RESULTS/deck-check-run.json
python3 dross/stability/run_prepared.py --manifest RESULTS/deck-check-run.json \
  --out RESULTS/deck-check-run-1
```

RTL8822CE (`10ec:c822`, `03:00.0`) has a native driver in `driver/wifi` using
unchanged Linux chip/RF code. Boot72 accepted WPA2/CCMP and exact 8 MiB SSH
transfers; the current retained power path needs separate acceptance. The
stock SMU automatic policy scales from 200 to 1600 MHz under load, with
exact-pixel checks. Corrected IP ordering improved retained GPU performance,
but resumed throughput remains 26–28% below cold startup. Firmware display
timing is preserved. Retained GPU/USB engine tests establish individual driver
lifecycles, not full platform S3. See [suspend.md](suspend.md) for the accepted
CPU/ACPI/RTC foundation and remaining system-resume work.

## Earlier interactive acceptance

Boot 48 used source `8f41bab` and the repeatable desktop builder. All offscreen
and native-Memory checks exited 0. The GPU shell and authenticated Ethernet
SSH remained live beyond 140 seconds with the permanent watchdog feeder; its
PTY reports 27 rows × 100 columns. The exact image/source, `kmsg-final.txt` and `desktop.png` are in
`results/deck-20261103/boot48`; image SHA-256 is
`782128e02771496b52e1363ab93e54355e25bb7ba4c5679589753a5248cd4b14`.

For the dedicated keys created during this bring-up, from this worktree root:

```sh
ssh -F /dev/null -o IdentityAgent=none -o IdentitiesOnly=yes \
  -o StrictHostKeyChecking=yes \
  -o UserKnownHostsFile=~/.config/dross/deck-ssh/known_hosts \
  -i ~/.config/dross/deck-ssh/client root@192.168.0.206
```

Inside this RAM-root development image, `reboot -f` returns to the ordinary
SteamOS boot order; that path passed after boot 47 with watchdog bootstatus 0.
The native watchdog reset test (boot 46) instead reported 32. These are exact
older recovery observations. A current finite fixture must have an independent
reboot deadline and a verified stock return; clean-S5 charger attach has not
been established as automatic recovery for a hung battery-powered Deck.
The EFI entry
D030 and normal BootOrder remain as documented above. Physical keyboard and
touch input after the retained controller cycle still need an operator check. No synthetic physical input is injected into the session.
