# AArch64 validation

Tested source: branch `port/aarch64-virt`, based on main `1c688c8`, through commit `8560910`. The commits after it change
only this record, the README and `aarch64/run.py`'s `--cpu` option. Tools: QEMU 11.1.0 under HVF on an M3 Ultra running
macOS, Rust 1.99.1 and nightly-2026-11-01, Zig 0.14.1. Voyage runs QEMU 10.0.13: KVM for x86, TCG for RV64 and `cortex-a72`.

This is QEMU only. No physical AArch64 hardware was involved, and these results say nothing about throughput on any.

## AArch64

| Check | Command | Result |
| --- | --- | --- |
| Native acceptance | `aarch64/run.py --cpus N` | Passes on 1, 2, 4 and 8 CPUs |
| The same, on another CPU | `aarch64/run.py --accel tcg --cpu cortex-a72` | Passes on 1 and 4 CPUs, on voyage |
| Unix probe | `aarch64/unix.py --cpus N` | 73 checks pass on 1 and 4 CPUs |
| Linux ABI and signals | `linux-abi`, `a64-signal`, `vm-reuse`, `ram-sparse` | All pass |
| Native controller suite | `aarch64/personality.py --cpus N` | Passes on 1 and 4 CPUs |
| Virtio disk | `aarch64/test-virtio.py block` | ext4 written, verified after a reboot, clean under `e2fsck` on the host |
| Virtio network | `aarch64/test-virtio.py network` | SSH from the host, 32 MiB to the disk and back with matching SHA-256 |
| Virtio display and input | `aarch64/test-virtio.py desktop` | Terminal drawn at 1280x800; a typed command leaves a file on the disk; mouse and tablet move the pointer |
| Unit tests | `cargo test -p virtiod --lib`, `cargo test -p dross-unixd --no-default-features --lib` | 9 and 27 pass, on an arm64 and an x86 host |

SSH transfers ranged from 3.9 to 11.4 MiB/s up and 16.3 to 22.3 MiB/s down between single runs. Those figures aren't a
throughput claim. QEMU used 1.0% of one core with the desktop idle.

### Under load

Two races only showed with many guests at once, so these repeat with 8 or 12 running together:

| Check | Before its fix | After |
| --- | --- | --- |
| `test-virtio.py desktop` | 5 of 84 failed: a GPU interrupt left masked stalled the display | 72 of 72 pass |
| CPython probe | 6 of 48 died: an exiting thread's upcall killed its process | 48 of 48 pass |
| `test-virtio.py block network desktop` | not run | 36 of 36 pass |

## CPython

Alpine's CPython 3.14.10-r1 on a root on the virtio disk, with `aarch64/python.py`, beside
`linux/python/run-test.sh` on x86 from the same tree. The probe passes 45 of 45.

| Modules | AArch64 | x86 under KVM |
| --- | --- | --- |
| The 14 core modules | 1337 ok, 278 skipped, 41 errors, 2 failures | The same |
| `test_socket`, `test_epoll` | 411 ok, 322 skipped, 16 errors, 14 failures | The same |
| `test_asyncio` | 2649 ok, 76 skipped, 140 errors, 9 failures | 2651 ok, 76 skipped, 139 errors, 9 failures |

The failures are the gaps `linux/python/README.md` lists. Of about 150 asyncio failures, the only name that differs is
`test_streams.StreamTests.test_unhandled_exception`, which depends on timing and is intermittent on both: it failed 1 of
3 runs here and 5 of 8 on x86. `test_subprocess` fails on x86 in some runs, as that README records.

## Other architectures, on the same tree

The port moves shared code, so these were run again:

- **x86, KVM on voyage.** The whole check passes: build, adapter, probe, CPython core, SMP 4, audit, Unix on 4 and 1 CPUs,
  root disk, disk writes, native files and desktop apps.
- **RV64, TCG on voyage.** Native acceptance on `virt` and `sifive_u`, the Unix probe's 73 checks, `linux-abi`, `rv-signal`,
  `vm-reuse`, `ram-sparse`, and the native controller suite on `virt`, all on 4 harts.

Neither was run on hardware for this port.
