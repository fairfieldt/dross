# M2 Air development setup

Target: `hallow`, J413/T8112 (`Mac14,2`), 24 GiB RAM, 1 TB SSD. Host: `pinkerton`
(`ms.tdf.sh`). On 2026-11-10, the online SSH node was
`hallow-1.camel-vibes.ts.net`; `hallow.tdf.sh` resolved to an offline identity.
Recheck the online node and machine model before using it.

The [plan](../APPLE-M2-PLAN.md) and [companion](../APPLE-M2-QUESTIONS.md) describe
the kernel and Oscar acceptance gates. On 2026-11-10, two native dross probes
reached EL1, 4 KiB translation, memory initialization, the allocator and the
firmware framebuffer console. They stopped at the expected unsupported GICv3
controller diagnostic. AIC, scheduling, SMP and Oscar remain to be brought up.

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
An autonomous U-Boot path can be added after native kernel entry is accepted.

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
The installed proxy identifies as `m1n1 uartproxy v1.6.1`.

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
during native execution. The panel should show dross's allocator initialization
and then the missing GICv3 diagnostic. The second run returned to the installed
v1.6.1 proxy 66.8 seconds after arming, including firmware startup.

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
reported a macOS Files and Folders sandbox restriction. Inspect the filesystem
through an authorized local Terminal before diagnosing it or attempting repairs.
USB2/PHY/DART/xHCI work is still required for native dross access.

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
readback tests. The full initial phase gate is still open: deliberate exception
tests, high MMIO, normalized EL2 interrupt routing, AIC/FIQ, spin-table SMP and
userspace display/input have not been demonstrated on hallow.
