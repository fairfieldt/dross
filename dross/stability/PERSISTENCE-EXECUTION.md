# Executed application persistence cohort

`oscar-persistencecheck` has two private roles. The supervisor owns fsd and CPU
windowd; each app process receives only its ordinary window channel, a narrowed
Files directory (or no Files for the missing-authority control), and its font.
The app runs the real Notepad UI and shared production filesystem adapter.
Synthetic input enters the UI's normal input path and Save/Open prompts. This is
not physical HID acceptance, a shipping-app launch test, or a long mixed soak.

Seed creates a NEW `notepad-persistence-RUNID` directory under the delegated
root; an existing name is an error. Notepad types and saves exact multiline
UTF-8 bytes, exits, and a fresh app process opens the file. Read-only and missing
Files saves must fail while keeping the document changed; no denied file or
staging file may exist. The supervisor independently checks file bytes after each
app exit. The cold boot mounts the filesystem read-only and reads the previous file BEFORE any app write, then opens
it in a fresh app and repeats authority controls. Both phases require final frame
acknowledgment, app exit0, windowd exit0, fsd's explicit unmount reply0, and fsd
exit0. The physical fixture is retained for inspection; nothing else is removed.

The guest runner creates only a NEW 64 MiB generated ext4 file under its work
folder and connects it through QEMU virtio. Its independent debugfs readback and
read-only fsck must pass after each boot, and an unrelated fixture file must stay
unchanged. These are virtual block/ext4 tests, not physical external USB results.
Logs, source/module hashes and exact outcomes are in primary
`results/apple-m2/20261110-preflight/stability-next/execution/`.

## Reproduction

Use one owned worktree and a fresh task target directory. Build production init,
fsd and virtiod from `dross/Cargo.toml` for `aarch64-unknown-none` (`virtiod` needs
`native`). Build `oscar-windowd` with `oscar-desktop-native/native` and
`oscar-persistencecheck` with `oscar-notepad/acceptance-native` from the desktop
workspace. Compact the five ELFs with `dross/rv64/module.py`. Build the normal
`dross` AArch64-softfloat kernel with `DROSS_A64_INIT` pointing to that compact
production init; enable no kernel features. Flatten it with `aarch64/image.py`.
The executed command uses explicit own paths:

```
python3 -B dross/stability/run_persistence_guest.py --work target/persistence/guest-final --modules target/persistence/inputs --image target/persistence/inputs/kernel.Image --evidence PRIMARY_RESULTS/stability-next/execution/guest-final
```

For native packaging, rebuild all `ACTORS` in `prepare_persistence_native.py`,
including the standalone pinctrl/Low/SIO crates. Build netd from its own workspace
so its reviewed `.cargo/config.toml` applies. The pinned public Fuchsia cache is
copied with source/destination hashes into this checkout and manifests regenerated
with `netstack3/prepare.py --offline`; builds do not read another checkout target.
The AArch64 freestanding SDK is the recorded rustc/sysroot target libraries and
Zig C compiler; no custom hosted SDK is used by these native apps.

Use a separate metadata kernel build with `RUSTC_BOOTSTRAP=1` and
`RUSTFLAGS='-Z emit-stack-sizes'`. Compare every actual normal/metadata PT_LOAD
address, flags, size, alignment and byte hash. Run
`kernel/tools/cutoff-latency-check/codegen_audit_integrated.py` against that exact
normal ELF, its disassembly and metadata. The frozen packet binds this audit and
normal Image to production init and all native module hashes. This is scoped
codegen evidence, not a physical Low timing or fault-tolerance claim.

```
python3 -B dross/stability/prepare_persistence_native.py --modules target/persistence/inputs --base target/persistence/base --image target/persistence/inputs/kernel.Image --binding PRIMARY_RESULTS/stability-next/execution/normal-binding/final-pt-load-comparison.json --out target/persistence/native-packet --evidence PRIMARY_RESULTS/stability-next/execution/native-packet
```

## Root's two physical boots

The frozen `seed/` and `cold/` each contain complete `kernel.Image`,
`desktop.bundle`, and `init.conf`; use them in that order with the existing
Root-owned capture runner, runtime0, external watchdog60, and no camera. Copy
these exact files into Root's own target inputs and verify each manifest hash
before loading. The Low and SID2 baseline prerequisites remain unchanged. Root
alone controls hardware and capture; this task performs no device/port/queue work.

The rootfs is the accepted opaque RAM-root donor. The old `/disk` filesystem
mount and shared file broker grants are removed: the supervisor alone starts and
unmounts the one fsd instance for app files. Recovery network/SSH and the normal
Low readiness graph remain. fsd checks external partition2 UUID
`5427c868-97ce-40d8-8ada-0cab94b35735` before writes. Its app root is
`/dross-m2/home`; children receive only the new fixture subdirectory. No existing
Deck/user file, partition or disk layout is changed. No internal SSD is in scope.

Require exact seed/cold completion and control markers in captured logs; the cold
read-before-write marker is mandatory. An absent result or capture timeout is a
nonpass; preserve stderr/partial output and the existing SSH deadlines without
inventing a cause. The manifest supplies the exact fixture path and expected
bytes. Preserve that fixture until Root has verified both boots and archived the
results. Physical persistence, panel behavior, timing, the full physical HID
matrix, long sessions and system resource growth remain unknown until observed.
