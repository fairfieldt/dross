# Building on dross

Rust's official musl toolchain and Alpine's C compiler run unchanged under the `unix` kernel, on a root on disk, and build
the kernel.

```sh
linux/selfhost/fetch.py                 # once: the toolchain pinned in packages.lock
linux/selfhost/stage-source.sh          # this source and its crates, for a guest with no network
linux/selfhost/run-test.sh ladder.sh    # rustc, cargo, a build script, a proc macro, then the kernel
linux/selfhost/kernel-check.sh          # the kernel from Linux, from dross, and from the kernel dross built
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
