# Motorola 68040 / QEMU Quadra 800

`q800` is the first native m68k Dross boot profile. It boots without a Macintosh ROM
or a Linux guest, turns on the 68040 MMU, and enters a separately linked ELF32/MSB user
task. The shell is that task, not a kernel monitor. Its console calls cross `TRAP #0`;
the kernel drives QEMU's Z8530 channel A (modem) for both RX and TX.

## Build and run

The managed target builds and runs on Pinkerton. From `dross/`:

```sh
cargo xtask build q800
cargo xtask install q800   # no-op: direct boot, no disk
cargo xtask run q800
cargo xtask status q800
cargo xtask stop q800
```

`run` waits for the built commit, a prompt, and a real reply to `uname`. It prints
an `nc -U .../serial.sock` command to attach (over SSH if needed). Press Enter
for a fresh prompt and try `help`, `uname`, `echo Quadra`, or `check`. Ctrl-C
detaches the console client; it does not stop the VM. `stop` quits the diskless
guest via QMP. The session retains `serial.log`, `vm.json` (exact QEMU invocation),
and readiness/result records.

To build locally, install host Rust/Cargo and Python 3.11+, a GNU `m68k-elf-gcc`
cross-toolchain with binutils, and QEMU with `qemu-system-m68k` and the `q800` machine.
On Homebrew, the relevant packages are `m68k-elf-gcc`, `m68k-elf-binutils`, and `qemu`.
`M68K_CC` can name an equivalent GNU cross-compiler (e.g. `m68k-linux-gnu-gcc`).
No m68k libc, Rust cross-target, firmware download, or disk image is needed.
Verified on macOS/arm64 with Rust 1.99.1 (host), m68k-elf-gcc 16.2.0, and QEMU 11.1.0.

```sh
# OUT must be a new directory outside target/.
OUT=/tmp/dross-q800
cargo xtask image q800 --out "$OUT"
python3 m68k/test-q800.py "$OUT"
```

The smoke test starts real QEMU, checks the boot/source banners, sends serial
commands and verifies their replies. It also boots disposable test payloads that
must take CPU privilege or MMU access faults, and checks that malformed ELF is
rejected. To reproduce the foreground stdio invocation from the test:

```sh
qemu-system-m68k -M q800 -cpu m68040 -accel tcg -m 32M \
  -display none -monitor none -serial stdio -serial null -nic none -no-reboot \
  -kernel "$OUT/kernel.elf" -initrd "$OUT/init.elf"
```

QEMU may warn that the emulated NIC has no peer; network is not used. The `-initrd`
file is the native boot-task ELF, not a Linux ramdisk.

## What's implemented

- QEMU's m68k direct boot: reset entry, BSS and supervisor stack, VBR and exception
  vectors, and Quadra bootinfo records placed by QEMU after the kernel load segments.
- 4 KiB pages with separate supervisor and user roots. The boot ELF's load segments
  get zero-filled private frames, text is read-only, and the user stack has an
  unmapped guard. User mode cannot access the supervisor's identity map or the SCC.
  The 68040 does not have per-page execute-disable.
- Format-0 `RTE` into user mode; register-preserving trap entry; range-checked copyin
  via the user page tables. `xtask` generates the `LOG`, `PROCESS_EXIT` and status
  constants from `dross-abi`. The minimal `LOG` writes straight to serial; it does
  not implement the usual kernel log stream or flag semantics. A q800-private
  `CONSOLE_GETC` blocks for a byte. Unexpected faults print mode, vector and PC.

This is a bring-up kernel and boot task, not the shared Rust Dross microkernel,
`dross-init`/Unix, or an alternate app catalog. The GNU implementation avoids
observed condition-code miscompilations in the tier-3 Rust/LLVM m68k backend.
There is one task, no scheduler, and no task restart; a fault halts the guest.
Caches and interrupts are disabled; serial polling uses a host CPU while idle.
There are no storage, ADB, framebuffer, Ethernet or audio drivers, no filesystem
or packaging/desktop support, and no physical Quadra validation.

See [the shared-kernel port status](SHARED-KERNEL.md) for the compiler and
architecture gates that remain.
