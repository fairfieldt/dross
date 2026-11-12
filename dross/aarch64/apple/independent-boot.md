# Native payload candidate

This is a source-tested path, not an installed or physically qualified boot.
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
  time is removed from the bundle, leaving UTC zero until a target RTC/time-sync
  implementation exists. TLS and expiry-sensitive services are not qualified
  by this candidate. Do not relabel a stored timestamp as boot time.
- Native boot does not run probe.py's watchdog-arm hook. Without a runtime
  property the existing apple-watchdog service uses its zero-lifetime waiting
  mode; this package supplies no bounded reset or failed-boot recovery. A
  reviewed loader watchdog policy is part of the rollback qualification.
- The existing desktop is a development configuration, including its SSH test
  host key. Stable per-device host/private keys belong in protected persistent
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
