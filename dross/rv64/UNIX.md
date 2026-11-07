# RV64 Linux source programs

RV64 Linux ELF programs run through `user/unixd`, using the same Unix policy as
x86. The RV64 adapters supply syscall numbers, ELF placement, TLS, signal frames,
and Linux structure layouts. Native capabilities provide memory, execution,
IPC, timers and CPU synchronization. Programs must be compiled for RV64GC.

## Build and check

From `dross/`:

```sh
python3 unix/build.py --arch riscv64
./linux/rv-signal-test.sh
printf 'check rv-signal 0\nreboot\n' > target/rv64-signal.conf
python3 rv64/unix.py \
  --rootfs unix/target/riscv64/esp/modules/rootfs.tar \
  --conf target/rv64-signal.conf \
  --module rv-signal=target/linux-abi/rv-signal
```

The builder retains the x86 default. RV64 outputs are isolated under
`unix/target/riscv64/`. The QEMU runner copies its kernel and packs its modules
before execution. See [CPython checks](../linux/python/RV64.md) for immutable
CPython cohorts and comparisons with the x86 baseline.

## Recorded validation

Integration `6b3c38c` passed:

- Full RV64 Unix acceptance: 73 checks, native Netstack3 loopback, PTY bridge,
  musl dynamic loading, and Dropbear authentication and key rejection.
- Native controller suites on four-hart QEMU `virt` and `sifive_u`, and x86
  Voyage KVM: sealed FP state, context replacement, fork, rights, cache
  synchronization, acknowledged memory barriers and virtual-address reuse.
- CPython 3.14.10-r1: 1,658 core tests, 727 socket tests, 10 epoll tests and
  2,854 asyncio tests. Asyncio failure signatures exactly match the retained
  x86 baseline. Existing compatibility failures remain; the full comparisons
  are in `results/cpython/rv64-20261105-vmwrap/summary.json`.

The RAM root's 8 MiB mutable-file limit affects large-file fixtures on both
architectures. A socket backpressure test also exceeds its peer's 10-second
wait under RISC-V emulation; native EAGAIN behavior and the same case with a
longer peer wait were verified. See the [local filesystem issue draft](../linux/ramfs-sparse-issue.md).

After the physical-memory rights fix and firmware entropy integration, x86
SMP4 passed 121 native checks plus IOMMU and USB regressions.

## Physical U74 core acceptance

Source `afdfd8f` passed on the original HiFive Unmatched A00, four U74 application
harts 1–4, with a 1 MHz timebase. The finite sequence ran `linux-abi`,
`rv-signal`, `vm-reuse` and `ram-sparse`, then exited zero and halted successfully.
It verified file layouts, signals, live TP/TLS, FP/FCSR restoration, fork,
instruction-cache updates and 256 short-lived 16 MiB mappings.

The release kernel had no `audit-test` feature. Image SHA-256:
`cfb1ae72956626ad84435f088f3d13f3cc4b35284996780f5cb7733586755d00`.
The seedless module bundle SHA-256 was
`e83cbd28af72f86e07124b8e23a63519186f6069096142319ee24bc05f09b7d8`,
loaded at `0x90000000..0x900b5000` using the standard raw-initrd handoff.

Firmware supplied fresh private `/chosen/rng-seed` entropy for each boot. The
kernel consumed and erased it before creating shared FDT views. The reusable
Image and module bundle contain no per-boot seed. Missing firmware entropy
without a fresh module seed fails before Unix starts. Physical boot/reset/UART
access was serialized by the board coordinator; no persistent media or firmware
environment was changed.

Public manifests, source hashes and QEMU proof are archived under
`results/u74-unix-acceptance-afdfd8f-20261105/`. Physical logs and artifact checks
are `results/rv64/cedar-20261105/native-unix-core-1.*` in the native hardware
worktree. This finite run used a RAM filesystem and did not exercise physical
network or storage drivers.

## All of it, by cohort

`rv64/cohort.py` packs each suite into its own module bundle and runs it on the board, through `unmatched-board run`, or
with `--qemu` on QEMU `virt` on voyage. A run's record, configuration and logs go in a new directory under `--results`.

```sh
python3 unix/build.py --arch riscv64
./rv64/build.sh rv-plain
./rv64/build.sh rv-desktop
python3 rv64/cohort.py --build
python3 linux/python/fetch-alpine.py --arch riscv64
CARGO_TARGET_DIR=target/python-link cargo build --manifest-path linux/python/loopback/Cargo.toml --release \
    --target riscv64gc-unknown-none-elf
python3 rv64/cohort.py py-socket --qemu --results DIR --timeout 3000
python3 rv64/cohort.py batch --results DIR
python3 linux/python/compare.py X86.log QEMU-OR-BOARD.log
```

`batch` is one pass over the board, each cohort within the board's 300 s limit: the Unix acceptance, the probes, `posixtest`,
the personality test, Doom, the desktop, and CPython's probe, timers and test modules, with `test_asyncio` in groups.

A bundle holds no private keys of ours: with none staged, the Unix acceptance makes its SSH keys on the board at boot.
The runner allows only CPython's 14 public test certificates, by hash.

At `df56826d`, on QEMU `virt` with 16 GiB: 100 Unix checks, `posixtest` 28 of 28. Compared with x86 KVM on the same tree by
test and signature, CPython's 14 core modules have 30 failures alike and one of RV64's own, `test_mmap.test_repr`: a RAM file
that has been mapped can't grow, as its mappings hold its memory. x86's baseline is on a disk root. `test_socket`,
`test_epoll` and `test_asyncio` have 138 alike and none of RV64's own. `results/rv64-linuxprog-20261106/qemu4/`,
`results/rv64-linuxprog-20261106/x86-baseline/`.

On the Unmatched, from `9a3f93f5` on, each cohort booted over the network: the same counts. 100 Unix checks with Dropbear on
Netstack3 loopback, using keys made on the board; `posixtest` 28 of 28; the personality test; Doom on a framebuffer in RAM; and
CPython with the same one failure of RV64's own and 138 and 30 failures alike. `results/rv64-linuxprog-20261106/board3/`

`py-epoll` and `py-asyncio-0` each went silent once, with no panic, in `board3`, and then passed 3 of 3 under
`results/rv64-linuxprog-20261106/hunt/hunt-cohort.py`. The cause is unknown.

Not run on the board: anything over its physical Ethernet or disks, or host OpenSSH.
