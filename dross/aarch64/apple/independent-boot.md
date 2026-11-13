# Native payload candidate

This path now has a full pinned m1n1 build, a current eleven-app software desktop
package and production init/Files CPU checks. It remains held: no installed or
physical cold boot is qualified.
The pinned m1n1 revision is cf37927d6bf47c502136e7d2c9e61f946b0b8745.
No UEFI dependency is required: `src/payload.c:payload_run` accepts a board DTB,
opaque initramfs and gzip Linux Image, prepares the FDT and invokes `kboot_boot`.
`src/main.c` shuts down its MMU and calls the next stage with the FDT in x0 and
zeroes in x1–x4. This preserves the existing native EL1 LinuxImageABI path;
it does not introduce an EL2 shim or change Dross's EL1 check.

One loader increment is necessary. Inline opaque initramfs data can begin at an
arbitrary byte address, whereas Dross maps module pages directly. `host-setup.py`
now applies a checked, idempotent change to `load_cpio`: copy unaligned input to
a 16 KiB heapblock allocation and keep the scanner's return address in the
original stream. Aligned proxy initrds are unaffected. Its manifest records the
alignment contract and patched source hash. Old host-tools manifests are refused
by `standalone.py`; old DROSSRV1 bundles remain supported.

## Reproduce and review

Run from the integrating checkout's `dross/` directory. Every input below is
owned by that checkout; never point these commands at another checkout's target.

```sh
python3 aarch64/apple/host-setup.py --out target/apple-m2-independent-tools
# Compose target/apple-m2-desktop with desktop.py using this checkout's builds
# and the already reviewed J413 firmware, network and external filesystem identity.
python3 aarch64/apple/standalone.py \
  --tools target/apple-m2-independent-tools \
  --desktop target/apple-m2-desktop \
  --out target/apple-m2-independent
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover \
  -s aarch64/apple -p test_standalone.py -v
```

The concrete review artifact is `target/apple-m2-independent/boot.bin` plus its
`manifest.json`. It concatenates the checked m1n1 binary, unpersonalized DTB,
`m1n1_initramfs` + uint32 size + DROSSRV1, gzip Image and a zero terminator.
The gzip boundary allows native scanning to continue after the Image; the Image
header's memory size need not equal its on-disk size. The builder checks the
4 KiB little-endian Image contract, bounds and input hashes. The template comes
from host-setup's pinned Linux J413 tree plus `j413-input.dtsi`.

The optional C alignment test uses the pinned `src/payload.c` reference at the
repository-root `target/independent-reference/`, SHA-256
`de74bde843609bce57e14bece6a502ba9dfbdf3ad3fb76b05c270285b2663d57`.
Fetch that file from the pinned AsahiLinux/m1n1 revision to reproduce the C check;
without that cache the test explicitly skips the C check. The other tests are
self-contained. Builds and reference caches are disposable.

## Per-boot inputs and remaining qualification

- `kboot_prepare_dt` performs native GPU (`dt_set_gpu`), display, CPU, memory,
  reserved firmware, SIO and multitouch fixups from this boot's ADT/runtime.
  GPU addresses/tables/calibration must never come from a saved personalized DTB.
  Dross still requires the actual GPU firmware ABI 13.5.0; other versions remain
  rejected by its existing admission code. Native fixup success and the owner
  capsule must be checked on hardware before claiming GPU operation.
- MTP register/DART/mailbox/FIFO topology comes from the checked J413 overlay;
  native m1n1 also runs `dt_set_multitouch`/`dt_set_ipd`. The versioned trackpad
  firmware is still a bundle asset. SMC mailbox/SRAM topology is read from the
  FDT and its runtime protocol is initialized by apple-smc. Neither service may
  depend on a proxy script retaining firmware allocations across boots.
- Native `dt_set_chosen` gets fresh entropy from SEP, with this boot's ADT seed as
  fallback. Stored `entropy.seed` is refused, and Dross's existing random
  initializer must fail if no firmware seed arrives. Do not log seed bytes.
- `probe.py` injects host UTC; independent boot cannot use that hook. Packaging
  time is removed from the bundle. The native loader now obtains CLKM's six-byte
  32768 Hz counter and the FDT-selected PMIC six-byte RTC offset (slave 0xe,
  register 0xf900 on the live ADT bus matching the J413 FDT's base). It reads
  the offset on either side of the counter, requires stable contents, applies
  the upstream signed 48-bit sum, and passes positive UTC in `dross,boot-epoch`.
  Failed reads, topology checks, changed offsets or failed SMC quiescence prevent
  native handoff. The explicit tethered/proxy epoch remains supported unchanged.
  This is compiled and tested with injected replies against the real J413 FDT;
  real UTC, transport behavior and SMC custody on hardware remain unqualified.
  TLS/expiry behavior is therefore held until physical clock acceptance. Source:
  [Asahi RTC driver](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/rtc/rtc-macsmc.c).
- Native boot does not run probe.py's watchdog-arm hook. Without a runtime
  property the existing apple-watchdog service uses its zero-lifetime waiting
  mode; this package supplies no bounded reset or failed-boot recovery. A
  reviewed loader watchdog policy is part of the rollback qualification.
- The accepted root data contains development tools and a test SSH key. The
  held independent graph does not launch dropbear or use that key. Stable per-device host/private keys belong in protected persistent
  storage, separate from immutable boot packages. Provisioning, ownership,
  permissions and key continuity across reboot still require implementation
  and qualification; never regenerate identity on every package update.
- App data/settings must stay on the external filesystem selected by exact UUID.
  Absence or mismatch must not silently select an internal disk. The existing
  data driver's behavior and settings continuity need cold-boot acceptance.
- A complete update mechanism needs two verified package generations, atomic
  selection, boot-success acknowledgement and a bounded failed-boot fallback.
  This source candidate implements no boot-selector writes or automatic rollback.
  Keep macOS/Recovery and the current development bootstrap recoverable. Root
  must review the actual installer interface and exact existing bootstrap target
  before preparing installation commands. No guessed `bless`, NVRAM, partition
  or installer command is an installation recipe. Owner authentication may be
  required for the selected bootstrap update, but is not requested here.

## Module headroom

`desktop.py` keeps init, unixd and rootfs.tar as boot modules. Four Apple service
executables move into the existing USTAR root at `/usr/lib/dross/modules/`.
Init already loads native programs from absolute root paths and can create file
memory grants with `@/PATH=NAME`; no kernel or cross-platform bootstrap ABI grows.
The composer rewrites these service launch/grant paths and preserves `%program`.
The root is available through unixd before configuration services start, so USB
storage does not have to start before its own executable becomes available.

A 44-slot fixture becomes 40 slots with byte-exact services and unchanged other
root assets; eight extra modules then fit the existing 48-slot limit. This is
packaging headroom, not a measured hardware boot. The packer/parser still reject
49 slots, duplicate names, bad magic, truncated headers/payload pages, unaligned,
overlapping or out-of-bounds extents. The root packer refuses namespace collisions
and relocation of bootstrap programs. Future special-name init dispatch must be
reviewed before extending the relocation allowlist.

## Full reproducible held build

The task's entry point is `build_independent.py`, run from a clean integrating
checkout's repository root. Manually copy only the reviewed `rootfs.tar`,
`tpmtfw-j413.bin` and durable control `manifest.json` (named
`control-manifest.json`) into `dross/target/independent-inputs/`. Their exact
accepted hashes are pinned in `prepare_independent.py`. The retired control's
configuration is retained in that receipt; no executable from the timed control
is reused. No build script reads another checkout's target.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 dross/aarch64/apple/build_independent.py \
  --expected-branch "$(git branch --show-current)" \
  --evidence /PATH/TO/NEW/results/independent-build
```

This builds the pinned loader/DTB, production init/unixd/fsd/broker and Apple
services, the normal native desktop/apps, hosted terminal/Six helper/Doom/Quake,
MicroPython and the pinned Netstack3 network service. Mesa headers are pinned
public sources; Quake's link inputs come byte-for-byte from the accepted root.
The root's embedded hosted utilities retain their accepted generation. Actual
production unixd runs its BusyBox under CPU qualification; no utility rebuild or
physical compatibility is implied.

The held output is `dross/target/independent-held/boot.bin` with its receipt;
`independent-desktop-packet/` contains its reviewed configuration and module
inventory. All eleven existing software desktop app entries are present. Local
startup does not wait for network readiness or start a development SSH daemon.
The existing J413 USB/SMC/MTP wiring is retained, and fsd must match external
partition 2 UUID `5427c868-97ce-40d8-8ada-0cab94b35735` before mounting writable
`/dross-m2/home`. Absence/mismatch stops readiness; no internal fallback is added.

After readiness, the one-shot `apple-boot-state` obtains a fresh Files connection
through its own broker view. `.dross-boot/bootstrap.state` holds a non-secret
32-byte installation ID and up to 4096 bytes of opaque settings. It uses fresh
kernel entropy only when no record exists, preserves identity when reopened,
and does not replace corrupt data. Writes use an exclusive pending file, mode
0600, file sync, readback, rename and directory sync under one deadline. A stale
pending file blocks mutation for explicit recovery. This is a sole-writer
bootstrap, not a multi-writer transactional database. It does not provision SSH
private keys or claim secret isolation from clients already holding the Files
root. UI settings consumers can use the same bounded SDK record API.

CPU qualification uses actual production init/fsd/serviced/bootstrap clients.
On 1/4 CPUs it covers SDK settings save and fresh-capability reopen, permissions,
read-only denial, stale pending/corrupt records, repeated real bootstrap programs
through fresh broker connections, and UUID mismatch rejection. Private generated
ext4 is copied into anonymous RAM; these tests do not prove physical disk flush
or reboot persistence. Synthetic fresh FDT seeds and an explicit synthetic epoch
override a deliberately stale packaging epoch; the hardware seed is never saved
in a package. The pinned native payload scanner, gzip decoder and aligned opaque
initramfs loader also execute on the actual held bytes in a CPU-only C harness.
No Apple instructions, kboot device operations or physical firmware are executed.

RTC correctness/accuracy and SMC handoff, native cold boot without a development
cable, actual disk persistence, persistent private host keys, normal power policy
and watchdog/update rollback remain physical/integration gates. Preserve the
macOS/Recovery installation and the existing bootstrap until Root performs that
qualification. The build prepares no installation, NVRAM or media command.

## Hardware results, 2026-11-12

Evidence is in the primary checkout's `results/apple-m2/20261110-preflight/boot-storage/`.
`run-independent-ram.py` RAM-chainloads standalone objects through the installed proxy.
The native payload path boots the desktop to SSH in about 16 s. The loader's RTC epoch
matched pinkerton within a second, entropy came from the firmware seed, and the
installation ID and SSH host key stayed the same on the external disk across boots.

Two failures shaped the tools:

- Four consecutive watchdog resets without clearing the PMU panic counter sent
  hallow to Recovery Assistant. `ram_payload_client.py` now clears it before every
  dispatch and records the value it read; `test_ram_guard.py` fails if a chainload
  path stops clearing it. The run script stops at the first boot that does not
  return to the installed proxy.
- These graphs end in a 7-day `sleep`; the kernel unmounts only when init exits,
  so writable sessions ended in a watchdog reset with the ext4 journal active, and
  read-only desktops then failed at fsready. fsd now replays such a journal in
  memory for read-only mounts. Sessions should end through powerd's
  `reboot powersystem`.

`m1n1_installed.py` adds the installed USB gate: a boot object starting with
`dross.installed=1` waits 5 s for a USB host to configure the device, runs the
proxy if one does, and otherwise boots its payload without the RAM watchdog guard.
Its RAM test did not yet show the gated proxy. Installing it in Dross development
needs recoveryOS and the owner, and is not done.
