# RV64 Linux tools investigation

Prebuilt RV64-musl Rust tools can compile and run a small crate through Dross
Unix. Rust-analyzer can report and clear a primitive type error through its CLI.
This is a separate experiment: current RV desktop releases still omit guest
Cargo and rust-analyzer. Six integration, complete standard-library analysis
and physical-board execution remain untested. OS self-hosting is outside scope.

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
