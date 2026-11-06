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

## Booting as the OnePlus 6T would

The kernel stops assuming QEMU `virt`, so that it can boot on the phone. Tools as above. **None of this has run on a phone.**
The layouts come from an offline read of OxygenOS 11.1.2.2's ABL (`results/oneplus-6t/firmware/abl-findings.md`), and QEMU
doesn't fault on reading firmware's memory, so the kernel's direct map audit stands in for that.

On the Mac these ran as a launchd job with `ProcessType=Interactive`, for the reason under "Throttled test runs" below.

| Check | Command | Result |
| --- | --- | --- |
| Layouts under HVF | `aarch64/test-layouts.py --jobs 4` | 17 of 17 pass |
| Layouts on `cortex-a72` | `aarch64/test-layouts.py --tcg --jobs 4`, on voyage | 16 of 16 pass; `phone-cpus` needs 64 vCPUs, so runs only under HVF |
| The OnePlus 6T's boot path | `phone/qemu/probes/dross_boot.py --runs 48 --parallel 12 [--ramdisk]` on `sdm845-lite` | 48 of 48 pass in each mode: audit, 8 CPUs, every screen cell legible, no UART |
| Native acceptance | `aarch64/run.py --cpus N` | Passes on 1, 2, 4 and 8 CPUs |
| The same, on another CPU | `aarch64/run.py --accel tcg --cpu cortex-a72 --cpus N` | Passes on 1 and 4 CPUs, on voyage |
| Unix probe | `aarch64/unix.py` | 24 of 24, with 8 at once |
| ABI checks | The `--conf` checks above | All pass, on a build just before the last changes to `platform/aarch64` |
| Controller suite | `aarch64/personality.py` | Passes |
| Virtio | `aarch64/test-virtio.py` | Passes, and 8 of 8 at once. 32 MiB over SSH: 11.9 MiB/s up, 22.6 MiB/s down |
| The same, on another CPU | `aarch64/test-virtio.py --accel tcg network`, on voyage | 2 of 2 pass: 0.6 to 0.7 MiB/s up, 0.7 to 1.0 MiB/s down |
| CPython probe | `aarch64/python.py probe.py` | `init: all checks passed` |
| RV64, 4 harts | `rv64/run.py` on `virt` and `sifive_u`, the Unix probe, `linux-abi`, `rv-signal`, `vm-reuse`, `ram-sparse`, controller suite | All pass, under TCG on voyage, before the last changes to `platform/aarch64`, which RV64 doesn't compile |
| x86, KVM on voyage | The whole check | All 12 steps pass, before the last changes to `platform/aarch64` and `platform/fdt`, which x86 doesn't compile |

The layout that matters most, `phone-layout`, enters at `0x80080000` with the tree at `0x853FE000`, a 512-byte `rng-seed`,
and 23 `no-map` regions from mainline's and OnePlus's trees together: 84313 pages unmapped, 6841 MiB cached.

These failed before the change: load offsets other than stock's, QEMU's `-dtb`, entry at EL2 with PSCI over `smc`, and a CPU
refused by firmware. Testing it found more, all fixed:

- With `secure=on`, the kernel counted QEMU's disabled `secram` memory node as RAM, took an external abort writing to it, and
  looped there. `disabled-memory` covers the first, `early-fault` the second: exceptions now have vectors from entry.
- `sdm845-lite`, booted through the real tools, showed a blank screen: the phone's tree gives the framebuffer through
  `memory-region`, and only `reg` was read. `framebuffer` now uses the phone's form, and failed before the fix.
- A success on a phone reset after about 0.3 s, too fast to read. Any result now stays on screen for 30 s.
- `rv-smoke` failed about 1 run in 40 under load, because it expected a process's account to be empty when `process_wait`
  returned. The last references go just after, as `selftest`'s `empty_account` already allows. A 2 ms delay in that window made
  it fail 4 of 4 before the change and 0 of 6 after.
- A successful shutdown line could land inside another CPU's output, since emergency output goes around the console lock. It
  now waits for the lock.

## Throttled test runs

Without `ProcessType=Interactive`, a launchd job on this Mac is throttled off its performance cores, and that includes anything
an agent started under `webb3-worker`. The same binary, in the same few minutes, with 24 busy processes:

| Launched as | Total clock |
| --- | --- |
| `ProcessType=Interactive` | 79.8 GHz |
| `Standard` | 3.6 GHz |
| Under `webb3-worker`, with no `ProcessType` | 2.5 GHz |

Throttled, these tests failed on every kernel tried, including the one before this work: Unix with 8 guests at once failed 13 of
16 before and 7 of 16 after, and SSH over virtio-net dropped below 0.27 MiB/s. None of it was the guest. A throttled failure
says nothing about dross, so check the job's `spawn type` with `launchctl print` before debugging one.
