# Six tools on RV64

Five's desktop is the one desktop graph (`cargo xtask build five`), which keeps these
tools on the data disk at `/disk/tools`, as other platforms do, rather than in the boot
RAM archive. The RAM composition below (`build-desktop.py --six-tools`) was retired with
the standalone RV desktop. The pinned set is RV64 musl [Rust 1.99.1](https://static.rust-lang.org/dist/channel-rust-1.99.1.toml) (`cargo`, `rustc`, `rustdoc`, target standard libraries and
`rust-analyzer`) and [Git 2.54.1](https://pkgs.alpinelinux.org/package/v3.24/main/riscv64/git). The default editor-only desktop remains a smaller
profile without these tools.

## Storage and startup

Programs and their private libraries are imported from the boot RAM archive under
`/opt/dross-tools`; `/usr/local/bin` holds their command links. Existing graphics
libraries and loader bytes remain unchanged. The wrappers isolate compiler
libraries and set the pinned Rust sysroot/source paths. Cargo may add its own Rust
sysroot library path when running a program, as described in the
[Cargo environment reference](https://doc.rust-lang.org/cargo/reference/environment-variables.html#dynamic-library-paths).

The existing fsd/NVMe filesystem is mounted beside that RAM root at `/disk`.
Native Six sees the existing `/home`; its Linux helper reaches the same files at
`/disk/home`. No filesystem migration is needed. Before apps or input start,
Python installs the complete pinned standard-library source subtree in the new
owned directory `/disk/home/.dross-rust-1.99.1-e485a88c45db`. Its 3,608 files contain
71,935,594 bytes. A free-space preflight reserves an allowance for source blocks
and a small initial crate build. Existing paths are accepted only with the exact
owner identity and a complete content verification. A conflicting path or failed
stage stays unchanged for inspection; publication is create-only. Later boots
verify and reuse the source tree.

The RAM root keeps the runtime's existing 4,096-node and 512 MiB writable-data
limits. Imported immutable files borrow boot-module data; this is how the
285,835,080-byte compiler driver is usable despite the 64 MiB writable-file
limit. This profile is loaded at boot. There is no supported live installer for
adding that driver to an already-running editor-only desktop.

## Build

Use the normal RV64 desktop prerequisites and `MESA` environment
from [build-desktop.py](build-desktop.py). In a checkout, retain the source ID and
prepare the audited tools outside `target/`:

```sh
export DROSS_SOURCE_SHA="$(git rev-parse HEAD)"
export DROSS_BUILD_SHA="$DROSS_SOURCE_SHA"
python3 rv64/fetch_tools.py --cache ../results/rv64-tools/inputs --out ../results/rv64-tools/audited
python3 rv64/build-desktop.py --six-tools ../results/rv64-tools/audited
```

The lock records official Rust archive hashes and Alpine package hashes, versions
and provenance. The normal builder writes the tools profile plus an all-module
`runtime-manifest.json`, apps manifest and seedless desktop bundle. Retain these,
the source archive/hash and the exact kernel Image/hash with a tested runtime.
The loader supplies fresh FDT entropy. QEMU gets its own fresh entropy per boot.

The profile preserves the audited Alpine packages' non-header link inputs:
GNU ld scripts, aliases, CRT/static archives, binutils programs and LTO helpers.
Original package hardlinks remain hardlinks. C/C++ compiler frontends and headers,
compiler-build proc-macro dylibs and auxiliary LLVM executables are omitted.
`cc` supplies Rust's native-object link path; this is not a C/C++ development root
or an OS selfhosting profile.

## Use in Six

For a project stored at native `/home/example`, open `example/src/main.rs` and use:

```vim
:set rundir=/disk/home/example
:set lsp
:w
:make
```

The project configuration can retain `rundir`, `makeprg` and `lsp`. `:Git` shows
local changes. To display a diff in Six's output pane without an interactive pager,
use `:!git --no-pager diff --no-ext-diff --color=never`. `:!cargo run --offline`
builds and runs a cached or dependency-free project.

Six consumes language-server diagnostics: error messages and their correction/
clear are supported. It does not implement LSP completion, hover or go-to-definition;
Vim `gd` is a local text search. Supplying the full pinned standard-library sources
does not change that UI limit.

## Qualification

Runtime source `a921bfef829bdda5985d1017e8e418e1cfcb3f3b` reuses the unchanged
main42 kernel and production app/driver modules. The tool/root/init additions are
recorded individually in the retained module manifest. Evidence and all earlier
strict failures are in `results/rv64-five-tools-deploy-20261108`.

The conservative profile has 2,067 RAM archive paths; tool payload is 767,011,239
logical bytes or 747,120,343 stored bytes after package hardlinks. The root tar is
881,664,000 bytes; the complete board bundle is 1,058,746,368 bytes, leaving
14,995,456 bytes under the unchanged 1 GiB loader limit. These are archive/payload
sizes, not resident-memory measurements.

Fresh CPU-QEMU source installation has taken 60.628–115.508 seconds after the
streaming extractor change; the earlier two-pass flow took 139.941 seconds and
also hit the unchanged 180-second bound. Keep those failed runs as failures.
QEMU TCG times are not board times. Tool-phase memory, quota, Cargo and cold-boot
results are retained with each accepted cohort.

Physical Five cohort 69 on 2026-11-08 is a **failed qualification**, not a completed
deployment. The pinned a921 runtime installed and verified the 3,608 source files
in 116.169 seconds. Actual Cargo compiled/linked the tiny crate in 33.119 seconds;
its warm `cargo run` took 1.496 seconds and executed the expected marker with the
wrapper environment checks passing. Git init/commit worked. Actual Six Git status
and diff displayed the saved change, and its Problems pane displayed the expected
`mismatched types` diagnostic by 231.003 seconds after enabling LSP. That is a
capture upper bound, not an exact JSON-RPC notification timestamp; earlier empty
captures remain non-passes.

Mesa began reporting GTT-domain buffer allocation failures during the Git diff
step, before the diagnostic/correction captures. Six later rendered a gray window.
The corrected source was saved and read back with the expected SHA-256, but the
stale/gray UI does not establish diagnostic clear. Six build/run, a second app
lifetime and a physical cold-save check remain unproved in this cohort. Ordinary
Six close restored the Terminal. After close, read-only gpud queries reported
4,579,328 GTT bytes used and a 67,108,864-byte GART aperture; there is no before-close
counter sample. That cohort alone did not resolve the allocation failure cause.

Whole-system native allocator free memory was 15,169,160 KiB before tool execution;
its minimum sampled value during the UI work was 13,291,814,912 bytes. RAM-root
free nodes stayed at or above 1,963. These samples do not establish DMA-addressable
free memory or an exact peak. Compatibility `VmRSS` counts mapped/backed bytes,
not physical resident RAM. Sampling began after the standalone cold Cargo build.
Four known prior test-owned home files retained their hashes. The run ended by
normal checked shutdown: no live Unix clients, unmounted `/disk`, fsd/NVMe clean
and reclaimed, desktop account zero, successful native halt. All allocation errors,
failed captures, input-limit failures and separate PeerClosed observations
remain in the evidence; PeerClosed's exact origin is unproved. These results are
historical failures and are not replaced by later successful comparisons.

## Physical memory placement and fixed comparison

Diagnostic cohort 70 retained the same tool bundle. Its first failing constrained
physical requests had zero or 4,096 bytes free below 4 GiB while whole-system free
memory exceeded 14 GB. The first backing failure had only 12,890,112 pinned bytes,
and sampled GTT use stayed below 4,730,880 bytes. These records distinguish the
observed low-address physical allocation failure from the 64 MiB pin quota and
GART aperture. Global free memory alone could not establish this cause.

The production allocator now prefers high memory for unconstrained allocations
on physical-DMA platforms. Explicit low-address limits and the pin quota remain
unchanged; separate search cursors avoid rescanning the other address range.
The diagnostic-only logging is excluded from the production policy.

Fixed comparison 71 used the byte-identical a921 test bundle and the corrected
allocator kernel. Actual Six Git status/diff, analyzer mismatch, saved correction
and empty Problems pane, `:make`, program execution and a new Six process with
saved-source readback and another program execution all passed. Cold Cargo
build/run took 33.816/1.475 seconds; Six's build reported 17.20 seconds. The first
settled mismatch capture was about 241 seconds after enabling LSP, an observation
upper bound rather than notification latency. Earlier empty captures remain
non-passes. Whole-system sampled allocator free memory stayed above
13,183,098,880 bytes and RAM-root free nodes above 1,962. Periodic compatibility
VmRSS remains mapped/backed-byte accounting, not resident physical memory or an
exact peak. There were no workload allocation errors, generic kernel faults or
Rust panics. The run ended with all children reaped, storage and device DMA
reclaimed, desktop account zero and successful native halt.

Cohort 70 also exposed two lifecycle failures: trusted input-peer closure panicked
the supervisor, and the inner-controller exception released the legacy exclusion.
The original failure and one documented warm recovery are retained as failures,
not normal teardown. The supervisor now records input failure and continues its
bounded guarded cleanup, returning nonzero. A controlled compositor-close CPU-QEMU
reproduction preserves the original panic, then proves mounted-root/account-zero
cleanup with init exit 1 after the fix, plus an ordinary exit-0 control. The outer
[controller holder](controller-custody.md) retains the actual legacy exclusion
on an inner failure; injected-failure tests cover that path before board use.

Production deployment requires the combined exact-source boot and runtime smoke,
retained with its runtime manifest. Comparison results are component evidence; a
branch-only diagnostic kernel is not the production image.

## Earlier investigation: source 068c8c6d

The following is the earlier experiment record, preserved with its original
costs and failures. Its remaining-acceptance section describes the gates at that
time; the current RAM-tools/NVMe-source profile above supersedes that placement
proposal. These results did not prove Six UI integration or board installation.

## Available binaries

The official [Rust 1.99.1 channel manifest](https://static.rust-lang.org/dist/channel-rust-1.99.1.toml)
provides `rustc`, Cargo, `rust-std` and rust-analyzer for
`riscv64gc-unknown-linux-musl`, plus architecture-independent `rust-src`.
The dated archives are from 2026-10-15. Their SHA-256 values were checked against
the manifest, and the manifest against its official checksum sidecar. No compiler
bootstrap or custom Rust target is needed for these Linux programs.

The experiment used Alpine v3.24 RV64 GCC 15.2.0-r5, binutils 2.45.1-r1,
musl/musl-dev 1.2.6-r3, make and BusyBox with their indexed dependency closure.
Downloaded APK bytes and both official index archives have SHA-256 receipts;
APK signatures were not independently verified. Exact URLs, versions, hashes,
licenses and package dependencies are retained in
`results/rv64-six-tools-20261108/evidence/{downloads,alpine-resolved,index-pins}.json`.
These are investigation receipts, not a release tool lock.

All inspected ELF files use machine 243 and `/lib/ld-musl-riscv64.so.1` when
dynamically interpreted. The audit checked 123 ELF files and 3,405 ELF archive
objects. Every `DT_NEEDED` basename was present in the extracted tree. The
compiler driver needs `libatomic.so.1`, `libgcc_s.so.1` and `libc.so`; Cargo needs
libgcc and libc. Rust-analyzer also needs the matching compiler driver. Rust's
relative RPATH and the Alpine GCC/binutils library closure must remain intact.
Basename closure alone does not prove a future disk profile's search policy.

## Measured costs

| Item | Bytes |
| --- | ---: |
| Five official Rust archives, compressed | 177,466,720 |
| Rust and Alpine archives combined, compressed | 258,273,018 |
| Extracted regular-file payload | 1,131,059,275 |
| Extracted filesystem allocation (`du`) | 1,127,645,184 |
| Reduced experiment root tar | 738,334,720 |

The reduced root omits Rust sources, documentation, headers, rust-lld and LTO
helpers. Its 1,190 selected files fit the RAM root's inode budget. It is useful
for this narrow test, not for shipping: rust-analyzer warns that standard-library
sources are absent, and this test does not cover standard macros or proc macros.
Full tools and mutable compiler/cache state should use an owned disk fixture,
following the existing [ARM](../aarch64/TOOLS.md) and
[x86 wrapper](../desktop/tools/x86_tools.py) boundaries. Do not enlarge RAM-root
limits to accommodate a tool distribution or expose compiler libraries globally
to Cargo-run applications.

## Executable reproduction

Tested source was clean `068c8c6d5987508652c4a564362662d290429802`, exported as a
git archive with SHA-256
`54644608b93b6d72ce0181fcd3c8aebc25ca472a0c8e3cf51147c9a69352e79e`.
The source-built Unix kernel SHA-256 was
`448b1f7423c45dd0b49517f987fcda7094fc3a19d0242cb4f869b2f11e68648b`.
Builds used the shared non-target tool install on Voyage, `CARGO_BUILD_JOBS=4`,
`nice -n 19` and `ionice -c 3`. QEMU 10.0.13 ran `virt`, `sifive-u54`, four
application harts, without devices or networking. No GPU or physical board was
used. These emulator times are not board-performance measurements.

The final 2 GiB fixture required all of the following, not just version output:

1. `cargo build --offline -j 1` compiled a dependency-free edition-2024 crate.
2. The executable printed `RVTOOLS_CRATE_068c8c6d_OK` and exited zero.
3. An intentional `u32`/string mismatch made Cargo check exit 101 with E0308.
4. `rust-analyzer diagnostics /tmp/nodeps` reported E0308 and exited 1.
5. Correcting the primitive-only source made a fresh analyzer scan exit zero.
6. Init exited zero after `all checks passed`.

Cargo reported 8.28 seconds for the build; BusyBox measured 8.44 seconds wall
time. The failing Cargo check took 3.05 seconds. Requested one-second guest
`/proc` samples found at least 434,612 KiB free at the lowest observed sample,
rustc mapped RSS up to 325,284 KiB and analyzer mapped RSS up to 273,708 KiB.
These samples are not peaks; RSS can count shared mappings repeatedly and must
not be summed as physical memory. BusyBox's `getrusage` maximum RSS was zero,
so that field provides no measurement.

A separate 1,536 MiB compile-only boot built and ran the crate, checked the
intentional error and exited successfully: 7.96 seconds Cargo time, 8.22 seconds
wall time, minimum sampled free memory 361,136 KiB. This is the smallest tested
working crate fixture. At 1 GiB QEMU refused DTB/initrd placement before guest
execution, so no compiler-memory failure or exact minimum is established.
A disk fixture would avoid this large RAM-initrd placement cost.

The final reduced root SHA-256 was
`b221a69d3b2d1e22abf8a04da7c0ddcb32599523f53ba46bbd7a7e388f47fb55`.
Logs, source/tool/config hashes, exact acquisition and fixture scripts, native
module copies and reproduction commands are under
`results/rv64-six-tools-20261108/evidence/`. The scratch tree was retired with
`scripts/retire-scratch.py`; its receipt records retained files and dropped
regenerable downloads/builds/root archives. Per-boot entropy bundles were dropped.
Earlier failed fixture attempts are preserved and excluded from acceptance.

## Remaining acceptance

Before exposing these tools in a release profile, prepare an owned persistent
disk with the full pinned tool/source closure and disk-backed temporary/cache
directories. Reuse the existing profile's loader and library policy. RV-specific
values are ELF machine 243, Rust target `riscv64gc-unknown-linux-musl`, Alpine GCC
triple `riscv64-alpine-linux-musl` and loader `ld-musl-riscv64.so.1`.

Then require an offline crate build/run, a real Six Build action, LSP diagnostics
that appear and clear after save, and close/reopen cleanup of the helper,
analyzer and proc-macro children. Measure disk use and guest memory in that
cohort. The CLI results above do not establish any of those UI/lifetime checks,
release packaging or U74 hardware support.
