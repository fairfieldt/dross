# Integration handoff

The initial OSCR3 port used `d99e85df`. The current release integrates the
functional game/session/catalog changes on the common370 source, without the
private hardware-cursor candidate. See [current source and acceptance
boundaries](../../STATUS.md). Historical port/feasibility evidence below keeps
its original source pin; it is not a current full-platform pass.

## Source scope

- `desktop/wgpu`: wgpu 30.0.1 Device/Queue, hardware adapter selection, bounded
  completion, BGRA output/copy/readback, native Vulkan Memory import, scene and
  finite acceptance programs. It is a Cargo workspace member, outside the
  default member list.
- `desktop/quake-wgpu`: separate workspace for the MIT Richter renderer/client,
  migrated from wgpu 0.8. BSP/alias/sprite/particle rendering, HUD, demos,
  protocol15 networking, native input, resize and close are retained. The
  standalone GPL dedicated engine supplies QuakeC simulation in another process.
  Licenses and exact upstream pins are in both PROVENANCE.md files.
- `deck/build-wgpu.py` and `deck/WGPU.md`: explicit finite test-image builder.
  No normal desktop install, USB staging, firmware selection or automatic boot.
- Full x86/RV builders, shared target-aware catalog and launcher session ownership
  package a separate game entry with its client/server/runtime closure. ARM and
  software-only profiles retain classic Quake and hide hardware-only wgpu.

OSCR v3 uses physical KeyboardState reports for held game controls. Printable
console input comes from committed Text events; character Key events and releases
do not duplicate it. Nonprinting console controls honor press/repeat/release.
The tests cover composed text, key release, focus loss, merged keyboard/gamepad
holds, and the reliable-packet fragmentation fix needed by the original server.

## Build and packaging

Host requirements are Rust, the relevant musl targets, Zig, glslc, Python and
Rust llvm-tools. Run these from the repository root, supplying each target's
retained matching musl loader:

```sh
export CARGO_BUILD_JOBS=4
DROSS_MUSL_LIBC=/retained/ld-musl-x86_64.so.1 sh dross/desktop/wgpu/build-musl.sh
DROSS_MUSL_LIBC=/retained/ld-musl-x86_64.so.1 sh dross/desktop/quake-wgpu/build-musl.sh x86_64
DROSS_MUSL_LIBC=/retained/ld-musl-x86_64.so.1 sh dross/desktop/quake-wgpu/server/build-musl.sh x86_64
DROSS_MUSL_LIBC=/retained/ld-musl-riscv64.so.1 sh dross/desktop/wgpu/build-cedar.sh
DROSS_MUSL_LIBC=/retained/ld-musl-riscv64.so.1 sh dross/desktop/quake-wgpu/build-musl.sh riscv64
DROSS_MUSL_LIBC=/retained/ld-musl-riscv64.so.1 sh dross/desktop/quake-wgpu/server/build-musl.sh riscv64
```

Full clean builds run on Voyage under `/storage`, with jobs 4, nice 19 and
ionice class 3. Scripts use their own checkout's regenerable target directory.
Retain deliverables outside target. Outputs:

| Script | Output |
| --- | --- |
| wgpu/build-musl.sh | desktop/target/wgpu-musl/bin/ |
| wgpu/build-cedar.sh | desktop/target/wgpu-cedar/bin/ |
| quake-wgpu/build-musl.sh | desktop/quake-wgpu/target/bin/ (last requested architecture) |
| server/build-musl.sh | desktop/quake-wgpu/server/target/musl-ARCH/bin/ |

The initial OSCR3 port build passed wgpu bin checks, all three native input tests, the
reliable-fragment regression and all six cross-build scripts above. The 15
retained executables have the expected ELF architecture/interpreter and only a
musl DT_NEEDED entry. These retained Alpine loaders use the SONAMEs
libc.musl-x86_64.so.1 and libc.musl-riscv64.so.1; use the matching target runtime.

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

For supervised local singleplayer, provide window, server-image and client-image
to oscar-quake-wgpusession plus the Quake data path. The OS must register a fresh
UDP-capable Netstack3 service. The finite acceptance program can start a real
isolated loopback netd when given netd-image and a registered net-service
endpoint. It does not grant that netd physical NIC/PCI/DMA capabilities.

The Deck builder accepts a hash-verified, disk-free retained Ethernet image for
firmware/Mesa/SSH inputs, explicit current wgpu bins, gpud/windowd/preload, and
rebuilds native core modules. Preserve the private image's permissions. Reject
Wi-Fi credential images; do not include private rootfs/keys in a source commit.
No new full image or physical run is implied by an application build.

## Evidence and remaining gates

Original evidence remains outside this branch in:

- results/wgpu-d700-20261107/REPORT.md: initial native D700 scene/import proof.
- results/wgpu-multigpu-20261107/REPORT.md: Vulkan/GLES shared API and Quake scope.
- results/wgpu-multigpu-20261107/cedar/REPORT.md and cedar/quake/: hardware Cedar
  scene, actual Quake world, exact image/source manifests, physical capture and
  checked DMA/ring halt. These were RAM-only, without file service or NVMe writes.
- results/wgpu-multigpu-20261107/quake/local-session/REPORT.md: D700 local Quake
  singleplayer, 60 frames/51 world, 59 acknowledgements, authoritative movement
  54.4 units, two resizes, clean server/windowd exit, 66 flips, firmware and Linux
  restore. The older TCP-only netd failure and fixture shutdown race are retained
  separately; neither is counted as a pass.
- results/wgpu-multigpu-20261107/deck/STATUS.md: boot failures before graphics,
  including an unmodified boot99 control, and an unbooted newer retry image.
- results/wgpu-oscr3-port-20261107/: clean port build/test logs, exact source and
  artifact manifests. CPU builds run on Voyage; there is no new hardware claim.

The common370 private D700 scene later passed on bus06 with GPU release,
separately from the production game/menu/session changes. The latter passed
x86/RV builds and five CPU/KVM lifecycle checks: actual local-server New game,
unexpected server exit, nonzero client exit, launcher peer close and launcher
stop during restart. The CPU fixtures mock the renderer; they prove no GPU
rendering or gameplay. Exact commands, binaries and failed fixture attempts are
retained at `results/continuing-work-20261107/quake-wgpu-release/HANDOFF.md` and
`results/quake-wgpu-release-20261107/`.

Matching release OSCR3/game/native acceptance remains required on D700 and Cedar.
The Deck has a finite CPU recovery control but still needs its first successful
native wgpu run and current full-app storage/recovery acceptance. Original matched-cohort hardware results must
not be relabeled as tests of this port. Confirm text/key input, resizes,
frame acknowledgements, scanout restoration and safe driver teardown in the
combined image. A long gameplay/resource test remains useful after the baseline
Unixd growth fix; the current game integration does not establish full game coverage.

Audio is silent. No proprietary PAK is vendored. There is no software fallback,
WebGPU conformance, zero-copy scanout or performance improvement claim. No 6T
hardware support is established by these results.
