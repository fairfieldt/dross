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

`kernel-check.sh` on `voyage` under KVM, SMP 8, 32 GiB, a USB disk: all three kernels have SHA-256 `5594ffe6`.

| Built by | Time |
|---|---|
| Linux, same root, 8 CPUs | 12.75 s |
| dross | 330 s |
| dross, running the kernel it built | 307 s |

On a Mac Pro 6,1 (`indite`), 12 CPUs, 48 GiB, a 5 Gb/s USB SSD, the kernel from dross has the same hash, in 710 s from one run. Linux
takes 47, 44 and 46 s on the same disk's files, with its caches dropped first. `results/stability/indite-selfhost-20261106/`

Compare with this root, not with a host toolchain: voyage's glibc toolchain takes 6.5 s and gives other crate hashes, since
Cargo hashes rustc's version, host included.

A test that ends the machine without `sync` can lose its last writes: the build's final link was missing from the disk until `ladder.sh` synced.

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
