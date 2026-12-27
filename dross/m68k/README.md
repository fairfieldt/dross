# Motorola 68040 / QEMU Quadra 800

`q800` boots the shared Dross kernel and native init into the Oscar desktop
on QEMU's 800×600 macfb display. Emulated ADB provides keyboard and mouse input.
The shared app catalog ships **Notepad, Scrawl, Every Control, Settings, and
Resource Monitor**. Notepad opens at login. Press **Command+Space** (Super+Space
on a PC keyboard) to open the launcher, type an app name, and press Enter.

## Build and run

The managed target builds and runs on Pinkerton. From `dross/`:

```sh
cargo xtask build q800
cargo xtask install q800   # no-op: direct boot, no disk
cargo xtask run q800
cargo xtask status q800
cargo xtask stop q800
```

`run` waits for the requested commit, the launcher catalog, and a presented
Notepad window. Open the printed password-protected VNC endpoint. The separate
serial socket is a recovery console (`uname`, `echo`, `sleep`, `check`, `restart`).
`stop` quits via QMP. The session directory retains the transcript and a
screenshot from readiness.

For live updates, use the command printed by `run` on the host that runs QEMU.
For example:

```sh
python3 desktop/tools/ship.py --host "$HOST_SOCK" --restart q800-input
python3 desktop/tools/ship.py --host "$HOST_SOCK" --restart q800-input --remove
python3 desktop/tools/ship.py --host "$HOST_SOCK" oscar-notepad
```

The last command uploads a build for the next launch of Notepad. The host socket
is local to that QEMU session; uploaded builds and settings are lost at shutdown.

To build locally on macOS/arm64, use Rust/Cargo for xtask, Python 3.12+, Xcode,
CMake, Ninja, GNU `m68k-elf-gcc` and binutils, and QEMU with the `q800` machine.
The patched compiler uses this exact dated Rust distribution:

```sh
rustup toolchain install nightly-2026-12-12 --profile minimal --component rust-src
# OUT must be a new directory outside target/.
OUT=/tmp/dross-q800
cargo xtask image q800 --out "$OUT"
python3 m68k/test-q800.py "$OUT" --screens /tmp/dross-q800-screens
```

The first build produces the pinned patched LLVM in the checkout's `target/`
and uses it only for that build. See [compiler qualification](SHARED-KERNEL.md)
for the reason and separate allocator test. No Macintosh ROM or Linux guest
is needed. To open the same image in foreground QEMU on a Mac:

```sh
qemu-system-m68k -M q800 -cpu m68040 -accel tcg -m 128M \
  -display cocoa -monitor none -serial stdio -serial null -nic none -no-reboot \
  -kernel "$OUT/kernel.elf" -initrd "$OUT/boot.bundle"
```

The smoke uses `-display none` and a QMP socket for keyboard input and screenshots.\nThe `-initrd` file is a Dross module bundle, not a Linux ramdisk. The warning
that QEMU's NIC has no peer is expected.

## Hardware-only regression

The GNU boot fixture remains a separate **test image**, never the managed target:

```sh
GNU=/tmp/dross-q800-gnu
cargo xtask image q800 --test --out "$GNU"
python3 m68k/test-q800.py "$GNU"
```

It uses `-m 32M -display none`, with `"$GNU/kernel.elf"` and `"$GNU/init.elf"`.
The fixture asserts user-mode privilege faults, supervisor/MMIO isolation, and
read-only text, and rejects malformed ELF before attempting to enter user mode.

## Scope

Single 68040, soft-float only, no physical Quadra or ROM boot validation.
The image boots with a data disk on QEMU's built-in ESP SCSI controller (one `scsi-hd` at
target 0): fsd mounts its ext4 volume as `/home` for the apps and `/settings` for settingsd.
There is no Unix/Linux userland, networking, Bluetooth, Wi-Fi, or audio, so terminal and
hardware/network-dependent apps are not included. Notepad and Scrawl save in `/home`, and
settings persist in `/settings`.
