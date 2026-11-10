# M2 Air development setup

Target: `hallow`, J413/T8112 (`Mac14,2`), 24 GiB RAM, 1 TB SSD. Host: `pinkerton`
(`ms.tdf.sh`). On 2026-11-10, the online SSH node was
`hallow-1.camel-vibes.ts.net`; `hallow.tdf.sh` resolved to an offline identity.
Recheck the online node and machine model before using it.

The [plan](../APPLE-M2-PLAN.md) and [companion](../APPLE-M2-QUESTIONS.md) describe
the later kernel and Oscar acceptance gates. This directory currently prepares
the development host and records the native machine inventory. It does not
establish a native dross boot.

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

The cable connection is visible to macOS as an Apple USB device. Its m1n1 proxy
and DFU behavior still need physical validation. Power and recovery access must
remain available during native iteration.

## Initial validation

Evidence: `results/apple-m2/20261110-preflight/` in the primary checkout.
The host builder completed on pinkerton, and the inventory helper confirmed
the model, physical store, snapshot limit and attached USB device configuration.
The existing native suite passed under HVF with one and eight CPUs, before and
after guarding `ICC_SRE_EL2` access by the architectural GIC feature field.
TCG boot tests passed with GICv3 at EL2 (four CPUs), and without GIC system
registers (one CPU reaching the expected unsupported-controller diagnostic).
The latter configuration hung before any diagnostic on the original kernel.

These checks establish the entry fix and host setup. AIC/FIQ, high MMIO, spin-table
SMP, Apple display/input and native boot remain hardware acceptance work.
