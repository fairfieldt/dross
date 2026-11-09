# Van Gogh clock diagnostics

These tools help distinguish execution cost from SMU-reported clock targets.
They run a single-invocation dependent scalar hash with exact CPU checksum and
buffer-guard checks. They own no display and make no SMU, MMIO, clock, voltage
or power-policy writes. The probe itself submits GPU work and can activate a
workload profile; it does not measure passive idle frequency.

`oscar-clockcheck` uses 1,024 iterations. `oscar-clockslope` uses the four fixed
counts 256/512/768/1024 in palindromic blocks, fitting RTC ticks against observed
shader cycles with a separate constant edge term. Both report shader-cycle
rate in MHz-equivalent units. Neither establishes physical PLL frequency,
graphics throughput, memory/fabric performance or full DPM recovery.

## Build and run

From `dross/desktop`, the existing `gpu/build-musl.sh` builds, strips, checks
the dynamic ELF interpreter and prints hashes for both tools. Supply the
existing shared musl loader using `DROSS_MUSL_LIBC` when needed. Cargo also
builds either binary directly:

```sh
cargo test -p oscar-desktop-gpu --bin oscar-clockcheck --bin oscar-clockslope
cargo build -p oscar-desktop-gpu --bin oscar-clockcheck --bin oscar-clockslope
```

`gpu/build.rs` requires `glslc` and generates these shaders in `OUT_DIR`:

| Source | Compiler arguments | Output |
|---|---|---|
| `clockcheck.comp` | `--target-env=vulkan1.1 -O` | `clockcheck.comp.spv` |
| `clockslope.comp` | `--target-env=vulkan1.1 -O -DITERATIONS=N` | `clockslope-N.comp.spv`, N=256/512/768/1024 |

The Rust binaries include only those generated outputs. The build integration
was checked against all five exact native-validated SPIR-V byte sequences with
glslc 2026.4, plus `spirv-val --target-env vulkan1.1`. The original frozen
binaries/images remain separate. Exact compiler versions, generated hashes,
CPU checks and integrated musl build results are archived in
`results/deck-20261104/gpu-clock-source-repro-1/`.

On the Deck's existing gpud/RADV root filesystem, from an init.conf line that
gives it a gpud channel as `@NAME=gpu` (see `../../README.md`), use:

```sh
env GPUD_CHANNEL=bootstrap LD_PRELOAD=/usr/lib/libgpud_drm.so \
    LD_LIBRARY_PATH=/usr/lib:/lib \
    VK_DRIVER_FILES=/usr/share/vulkan/icd.d/radeon_icd.x86_64.json \
    /usr/bin/oscar-clockcheck --bus 4
```

Replace the executable with `oscar-clockslope` for the four-count diagnostic.
For a final ACO capture, add `RADV_DEBUG=shaders,nocache` and retain complete
stdout, stderr and original exit status. Capture separately from the primary
timed graphics workload when measuring end-to-end throughput. Diagnostic fits
are not an init or suspend success gate.

## Bounds and interpretation

The tools require Vulkan shader-clock capabilities and validate the documented
20-bit same-wave counter layout. Each submission has a 500 ms fence timeout;
the admitted GPU RTC interval is below 100 us, far below the driver's 2 s job
limit. Visible wrap, nonadvance, backward/zero RTC, excessive duration, invalid
checksum/guards and implausible counter rates are rejected. The fixed RTC is
calibrated against bounded host time, with no queued GPU work during the host
calibration pause. Work has a fixed upper bound; there is no loop-count or
policy tuning option.

The slope tool also rejects excessive sample spread, nonlinearity, unstable
block slopes and inadmissible intercepts. Preserve rejected data and original
errors. A client HELLO or Vulkan initialization failure is distinct from a
timing/model refusal. No rate should be inferred from either failure.

Final machine code is part of applicability. Check all four real loop bounds
0x100/0x200/0x300/0x400, with RTC/getreg/dependent work/getreg/RTC in that order.
Shader source, SPIR-V and compiler scheduling metadata alone do not prove this
placement. `S_MEMREALTIME` is asynchronous; its completion wait follows the
clock reads. A fitted constant term models edge overhead rather than proving
it absent, and an intercept below one RTC tick is not a resolved hardware
latency. Other ASICs or compiler outputs require their own validation.

## Native evidence

The frozen `18605f9d…` clockcheck passed native89–91 exact checks. Native90's
final ACO brackets the intended 1,024-iteration scalar loop. Native91 paired
cold-loaded and resumed-loaded samples had the same 24,573 shader-cycle work
but median RTC intervals of 1,644 versus 2,344 ticks, alongside 9,036 versus
6,687 exact rendered frames in 15 s. This supported a real execution-rate
deficit after the retained GPU cycle; fixed edge costs and scope still limited
physical-frequency attribution. Raw evidence is in
`results/deck-20261104/boot90/` and `boot91/`.

The earlier 128/256/512/1024 slope experiment is invalid. Native94 ACO fully
unrolled the 128 case and moved its arithmetic after all clock reads. Its
zero/short intervals were correctly refused. That source/bytecode is archived
in `results/deck-20261104/gpu-clockslope-2/`; the 128 variant is absent from
the current build. A separate HELLO status -12 initialization failure is kept
in `results/deck-20261104/gpu-client-handshake-94/`.

The frozen v3 `31ec2cda…` uses 256/512/768/1024. Native101 passed 32 exact
checks with no rejected intervals. All four actual ACO variants have 30 static
instructions and the same real dependent loop/bracket structure except count
constants. Observed cycles were 6,141/12,285/18,429/24,573; median RTC ticks
were 590/1,180/1,770/2,360. The admitted standalone scalar slope was
1040.1–1042.1 MHz-equivalent. Its fitted 2.9 ns intercept is below one roughly
10 ns RTC tick. This capture occurred after the primary rendering tests and
retained cycle; it is not another cold-loaded/resumed-loaded comparison.
Exact final ISA and qualifications are in
`results/deck-20261104/boot101/slope-v3-actual-isa-review.md`.

Primary definitions: AMD RDNA2 ISA 70648 Table 16 (`SHADER_CYCLES`, 20-bit,
same-wave deltas) and section 7.2.3 (`S_MEMREALTIME`, a constant-frequency RTC),
plus exact Mesa 26.1.6 ACO shader-clock lowering. Source snapshots, URLs and
compiler evidence are retained with the diagnostic archives. Current source
builds preserve the validated shaders; a new build is not itself a new
hardware acceptance result.
