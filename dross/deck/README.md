# Steam Deck LCD bring-up

Worktree: `../dross-deck`, branch `deck-bringup`, based on `9a19f83`. The other
worktree has unrelated kernel changes and is intentionally left alone.

The target is Oscar's GPU compositor, USB keyboard/mouse and wired Ethernet.
Wi-Fi and handheld power management are additional goals. This is an early
platform port; a successful EFI loader is not a working GPU or network driver.

## Hardware and recovery

Test unit: Jupiter LCD, BIOS F7A0131, AMD Van Gogh `1002:163f`, eight logical CPUs.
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
failed to recover after handoff; post-EBS arming is implemented but needs a
physical retest. Do not assume the Linux test proves handoff recovery.

The Logitech C922 (`046d:085c`) on the development Mac sees the whole screen.
Capture a frame with `sh scripts/deck-camera.sh OUTPUT.jpg` from the repository
root. Use bounded continuous FFmpeg captures for short boot attempts so no
transient console output is missed. Firmware renders in the panel's portrait
800x1280 orientation; camera frames may need rotation for inspection.

## Isolated first image

From `dross/`, run `python3 deck/build.py`. It writes only
`target/deck-smoke/`: kernel, native `platform-smoke` as init, a 120-second
`watchdog.seconds` module and the bundled EFI loader `DROSS.EFI`, with a hash
manifest. The native program waits for a notification deadline for 20 seconds,
then asks the kernel to reset. It does not touch PCI or start DMA devices.

The image lives at `EFI/DROSS/DROSS.EFI` on the Cruzer. Test entry `BootD030`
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
successfully. The Deck's high framebuffer BAR also needs explicit coverage:
its GOP address may lie outside firmware memory-map descriptors. That correction
is built but not yet verified on the unit.

The first physical attempt reached the loader and hung at kernel entry. It did
not reach `boot ok`. A forced power-button recovery is required before the next
attempt; a camera-visible logo does not establish kernel progress.

The firmware table inventory contains neither IVRS nor a visible IOMMU PCI
function; SteamOS also boots with `amd_iommu=off`. The missing IVRS table is a
firmware issue, not just that Linux command-line option. Device DMA on the unit
needs firmware IOMMU enablement and physical acceptance of the new backend.
Do not bypass isolation to get a driver running.

An AMD-Vi backend is now implemented behind the same DMA capability API as
VT-d. It uses IVRS discovery, explicit blocked device entries, four-level page
tables, a command ring with bounded completion waits and an MSI event log. It
currently rejects multiple units/segments, requester aliases, firmware reserved
DMA regions and takeover of an already active unit. These require the actual
Deck IVRS table before extending support safely.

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
nested full-speed hubs through AMD-Vi, and one hub through VT-d. High-speed and
SuperSpeed handling is implemented but not accepted on the Anker; hub hotplug is
not implemented. Reproduce with `USB_HUBS=2` added to the QEMU command above.

After CPU/timer/framebuffer acceptance, proceed to portrait-panel orientation,
physical AMD IOMMU and dock hub acceptance, then the RTL8153 network interface.
The native USB CDC-ECM driver now scans the device's configurations, selects ECM
by its descriptors/union, reads the station MAC, configures the data alternate
setting and handles bulk Ethernet plus link notifications. An `ethernet`
bootstrap channel exposes the existing OETH v1 protocol to netd without passing
PCI/USB/interrupt authority. TX/RX software queues are bounded at 32 packets;
fatal errors close the channel while retaining DMA backing until teardown.

Linux `drivers/net/usb/r8153_ecm.c` supports the RTL8153 in this mode, with vendor
access only needed for optional PHY management. The Anker's actual ECM
configuration still needs inspection and acceptance; no vendor-mode register or
firmware port is claimed.
The recovered dock descriptors confirm configuration 2 is ECM: control interface
0, data interface 1 alternate 1, interrupt IN 3, bulk IN 1 / OUT 2 at 1024 bytes.
Actual link/packet acceptance is still pending.

`python3 deck/test-ecm.py` builds an isolated test image and runs QEMU's USB
Ethernet device behind a hub through AMD-Vi. Acceptance passed: Info first,
link-up notification, ARP and exact, checksum-checked ICMP echoes in 60, 64,
128, 512, 1024 and 1514-byte frames. The multiple-of-64 cases check explicit
zero-length-packet termination. This verifies native channel-to-USB-to-network
traffic, not the physical Anker, IP-service integration or throughput.

gpud currently imports only SI hardware blocks. Van Gogh needs modern
GFX/GMC/IH/SDMA, firmware/PSP/SMU handling, APU memory support and a new display
handoff. Preserve the D700 path while extending the platform and driver.
The new [Van Gogh source map and discovery intake](../../driver/docs/vangogh.md)
records the Linux blocks, read-only probe and firmware-table parser. The capture
script collects the dock's full USB descriptors and GPU IP descriptions from
SteamOS before any driver detach. Parser/probe tests and the Linux musl build
pass; physical GPU initialization remains pending.

SteamOS reports a 32-bit HPET main counter on this Deck. TSC calibration now
reads the reported counter width and computes elapsed HPET ticks across a
32/64-bit wrap. Kernel audit checks exercise both wrap widths; physical timer
calibration and notification deadlines are still part of the first boot test.
