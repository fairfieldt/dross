# Building on dross

Rust's official musl toolchain and Alpine's C compiler run unchanged under the `unix` kernel, on a root on disk, and build
the kernel.

```sh
linux/selfhost/fetch.py                 # once: the toolchain pinned in packages.lock
linux/selfhost/stage-source.sh          # this source and its crates, for a guest with no network
linux/selfhost/run-test.sh ladder.sh    # rustc, cargo, a build script, a proc macro, then the kernel
linux/selfhost/kernel-check.sh          # the kernel from Linux, from dross, and from the kernel dross built
TIMEOUT=7200 ROOT_MIB=24576 linux/selfhost/run-test.sh cli.sh    # real programs built, used and checked: below
linux/selfhost/run-test.sh cli.sh net   # the same over the guest's own network: crates.io and GitHub
linux/selfhost/login-check.sh           # logs in from here with OpenSSH on a terminal, and builds in that session
```

These need the staged Unix userland (`unix/stage-hw.py`) and a Linux machine with KVM. `host-root.sh` runs a command in the same
root on Linux, in a user namespace, as the baseline.

## Results

`kernel-check.sh` requires three kernels to match byte for byte: from Linux in the same root, from dross, and from dross running the kernel it
built. It passes under KVM on `voyage` (SMP 8, 32 GiB, a USB disk).

On a Mac Pro 6,1 (`indite`), 12 CPUs, 48 GiB, a 5 Gb/s USB SSD, building one fixed copy of the source, hash `5594ffe6` throughout:

| | Before | Now | Linux, same disk |
|---|---|---|---|
| Kernel | 710 s | 69 s | 44-47 s |
| Hello | 39 s | 1.6 s | 2 s |
| Cargo, no dependencies | 37 s | 1.7 s | about 0 s |
| Proc macro | 93 s | 4.8 s | 1 s |

`Now` is from two boots, with ten rounds of each small build. `Before` and `Linux` time one round, to the second.
`results/stability/indite-selfhost-20261106/`

Removing one change at a time, two boots each, gives these times, for kernel, ten hellos and ten proc macro builds:

| Without | Kernel | Hello | Proc macro |
|---|---|---|---|
| Nothing removed | 69 s | 16 s | 48 s |
| Kernel heap size classes | 573 s | | |
| fsd read cache | 110 s | | |
| Program heap size classes | 68 s | 17 s | 52 s |
| fsd signalled clients | 68-71 s | 18 s | 56 s |
| CRC32C instruction | 72 s | 20 s | 58 s |
| unixd small reads | 67 s | 23 s | 57 s |

The first two rows without small-build times come from a single-round test on an earlier tree: 573 s from one boot, 110 s from two.

Building Notepad in the desktop's terminal (`desktop/ui-native/test-qemu.py --selfhost`, under KVM) took 32 and 44 minutes before these changes and
230 s after, typing included; the first two ran on a loaded machine, and that share wasn't measured. `results/selfhost-gui-20261106/`

Compare with this root, not with a host toolchain: voyage's glibc toolchain takes half as long and gives other crate hashes, since
Cargo hashes rustc's version, host included.
## Command-line programs

`tests/cli.sh`, on `voyage` under KVM, SMP 8, 16 GiB, a USB disk, with the machine shared. Each program ran in a VM of its own, and each check's output is compared with what is known to be right: fixed text, BusyBox's `grep` and `find`, git hashes from Linux.

| Program | Build | Its own tests |
|---|---|---|
| ripgrep 15.2.0 | 563 s | 114 + 332 pass |
| fd 10.5.1 | 506 s | 165 + 120 pass; 2 skipped, for file names that aren't UTF-8 |
| hyperfine 2.0.0 | 205 s | 56 + 18 + 58 pass |
| BusyBox 1.37.0, `make -j8`, gcc | 106 s | |
| Dropbear 2026.94, with `configure` | 80 + 121 s | |

ripgrep and fd also build jemalloc with its `configure` and `make`. `cli.sh net` fetches ripgrep's 53 crates in 34 s and clones with git over HTTPS.
