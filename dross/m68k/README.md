# Motorola 68040 / QEMU Quadra 800

`q800` uses QEMU's ROM-free direct boot. The shared Dross kernel receives
a native boot bundle, brings up the 68040 MMU and scheduler, and starts
the regular native `init`. Init supervises `q800-console`: a native service
with a capability for the Z8530 SCC page, not a kernel monitor.

## Build and run

The managed target builds and runs on Pinkerton. From `dross/`:

```sh
cargo xtask build q800
cargo xtask install q800   # no-op: direct boot, no disk
cargo xtask run q800
cargo xtask status q800
cargo xtask stop q800
```

`run` checks the built commit and the service's reply to `uname`. It prints
an `nc -U .../serial.sock` command to attach. Press Enter for a prompt. Commands
include `uname`, `echo Quadra`, `sleep` (VIA1 timer wake), `check` (native atomics),
and `restart` (let init restart the console with the same grant). Ctrl-C
detaches the client; `stop` ends the diskless VM via QMP. `serial.log`,
`vm.json` and the readiness/result records retain the evidence.

To build locally on macOS/arm64, use Rust/Cargo for xtask, Python 3.12+, Xcode,
CMake, Ninja, GNU `m68k-elf-gcc` and binutils, and QEMU with the `q800` machine.
The patched compiler uses this exact dated Rust distribution:

```sh
rustup toolchain install nightly-2026-12-12 --profile minimal --component rust-src
# OUT must be a new directory outside target/.
OUT=/tmp/dross-q800
cargo xtask image q800 --out "$OUT"
python3 m68k/test-q800.py "$OUT"
```

The first build produces the pinned patched LLVM in the checkout's `target/`
and uses it only for that build. See [compiler qualification](SHARED-KERNEL.md)
for the reason and separate allocator test. No Macintosh ROM or Linux guest
is needed. The exact foreground invocation used by the serial smoke:

```sh
qemu-system-m68k -M q800 -cpu m68040 -accel tcg -m 32M \
  -display none -monitor none -serial stdio -serial null -nic none -no-reboot \
  -kernel "$OUT/kernel.elf" -initrd "$OUT/boot.bundle"
```

The `-initrd` file is a Dross module bundle, not a Linux ramdisk. The warning
that QEMU's NIC has no peer is expected.

## Hardware-only regression

The GNU boot fixture remains a separate **test image**, never the managed target:

```sh
GNU=/tmp/dross-q800-gnu
cargo xtask image q800 --test --out "$GNU"
python3 m68k/test-q800.py "$GNU"
```

It uses the same QEMU arguments, with `"$GNU/kernel.elf"` and `"$GNU/init.elf"`.
The fixture asserts user-mode privilege faults, supervisor/MMIO isolation, and
read-only text, and rejects malformed ELF before attempting to enter user mode.

## Scope

Single 68040, no FPU context ABI (soft-float), no disk, Ethernet, ADB, framebuffer,
audio, desktop or Unix userland. Device IRQs are not delegated; the console
service polls its grant and sleeps between polls, and the scheduler uses the
VIA1 periodic timer at IPL6. Only q800 direct boot under TCG has been tested;
physical hardware and ROM boot are outside this profile.
