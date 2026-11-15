# Integration handoff

The initial OSCR3 port used `d99e85df`. See [current source and acceptance
boundaries](../../STATUS.md). Historical feasibility evidence below keeps its
original source pin; it is not a current full-platform pass.

## Source scope

- `desktop/wgpu`: wgpu 30.0.1 Device/Queue, hardware adapter selection, bounded
  completion, BGRA output/copy/readback, native Vulkan Memory import, scene and
  finite acceptance programs. It is a Cargo workspace member, outside the
  default member list.
- `deck/build-wgpu.py` and `deck/WGPU.md`: explicit finite test-image builder.
  No normal desktop install, USB staging, firmware selection or automatic boot.

A wgpu Quake port (Richter's renderer with a separate original-engine server)
was built on this crate and has since been retired: vkQuake is the one Quake.

## Build and packaging

Host requirements are Rust, the relevant musl targets, Zig, glslc, Python and
Rust llvm-tools. Run these from the repository root, supplying each target's
retained matching musl loader:

```sh
export CARGO_BUILD_JOBS=4
DROSS_MUSL_LIBC=/retained/ld-musl-x86_64.so.1 sh dross/desktop/wgpu/build-musl.sh
DROSS_MUSL_LIBC=/retained/ld-musl-riscv64.so.1 sh dross/desktop/wgpu/build-cedar.sh
```

Full clean builds run on Voyage under `/storage`, with jobs 4, nice 19 and
ionice class 3. Scripts use their own checkout's regenerable target directory.
Retain deliverables outside target. Outputs:

| Script | Output |
| --- | --- |
| wgpu/build-musl.sh | desktop/target/wgpu-musl/bin/ |
| wgpu/build-cedar.sh | desktop/target/wgpu-cedar/bin/ |

These retained Alpine loaders use the SONAMEs libc.musl-x86_64.so.1 and
libc.musl-riscv64.so.1; use the matching target runtime.

Stage clients with windowd built against the same OSCR v3 core/native sources.
Rebuild the platform and Unixd from the integration baseline, including its
shared-memfd growth fix. Historical binaries from another desktop protocol
cohort are evidence inputs, not binaries to mix into a current image.

Vulkan needs the platform's Mesa/GPU runtime and real loader environment at
process creation. Native Memory import requires enabled external-memory-host
support; devices without it use completed staging readback. Import and readback
both retain bounded completion before resize/close retires GPU backing.
D700 uses bus 6,
LCD Deck bus 4 and windowd rotation 90. GLES needs the existing classic Radeon
preload, Mesa r600, EGL_PLATFORM=surfaceless and gpu-backend=gles; omit gpu-bus.
GLES presentation explicitly reads pixels back to CPU memory. CEDAR.md lists
the native driver/Mesa dependencies already included in integrated platforms.

The Deck builder accepts a hash-verified, disk-free retained Ethernet image for
firmware/Mesa/SSH inputs, explicit current wgpu bins, gpud/windowd/preload, and
rebuilds native core modules. Preserve the private image's permissions. Reject
Wi-Fi credential images; do not include private rootfs/keys in a source commit.
No new full image or physical run is implied by an application build.

## Evidence and remaining gates

Original evidence remains outside this branch in:

- results/wgpu-d700-20261107/REPORT.md: initial native D700 scene/import proof.
- results/wgpu-multigpu-20261107/REPORT.md: Vulkan/GLES shared API.
- results/wgpu-multigpu-20261107/cedar/REPORT.md: hardware Cedar scene, exact
  image/source manifests, physical capture and checked DMA/ring halt. These were
  RAM-only, without file service or NVMe writes.
- results/wgpu-multigpu-20261107/deck/STATUS.md: boot failures before graphics,
  including an unmodified boot99 control, and an unbooted newer retry image.
- results/wgpu-oscr3-port-20261107/: clean port build/test logs, exact source and
  artifact manifests. CPU builds run on Voyage; there is no new hardware claim.

The common370 private D700 scene later passed on bus06 with GPU release.

Matching release OSCR3/native acceptance remains required on D700 and Cedar.
The Deck has a finite CPU recovery control but still needs its first successful
native wgpu run. Original matched-cohort hardware results must not be relabeled
as tests of later sources. Confirm resizes, frame acknowledgements, scanout
restoration and safe driver teardown in the combined image.

There is no software fallback, WebGPU conformance, zero-copy scanout or
performance improvement claim. No 6T hardware support is established by these
results.
