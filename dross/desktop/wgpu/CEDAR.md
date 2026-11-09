# Cedar / RISC-V

The same wgpu scene runs on Cedar through its GLES backend and Mesa r600.
`src/bin/oscar-wgpu-cedarcheck.rs` is a finite native-window acceptance program.
It checks exact texture/depth/channel/row-layout pixels at landscape, odd-width
and portrait target sizes, presents animated frames in an Oscar window, waits
for FrameDone, and exits. Drawing runs on Cedar. Presentation currently reads
the pixels back and calls `Window::present`; this CPU transfer is explicit.
It does not use Vulkan host-memory import or claim zero-copy presentation.

Build the RV64 graphics clients from the repository root:

```sh
DROSS_MUSL_LIBC=/absolute/path/to/retained/ld-musl-riscv64.so.1 \
    sh dross/desktop/wgpu/build-cedar.sh
```

The Rust `riscv64gc-unknown-linux-musl` target, Zig and Python are required.
The script builds only the wgpu clients and validates dynamic RISC-V ELF
outputs. It does not build the native driver, initialize the GPU or boot hardware.

Native Cedar deployment requires the already implemented `gpud cedar`, classic
Radeon DRM preload, and Mesa r600 path. Those sources are available on integrated
baseline `7d8a619d` and descendants; the older D700 feasibility baseline lacks
them. Relevant prior commits are `47016400` (CP, rings, IH/GART and command
checker), `cccaf5e7` (classic Radeon gpud/preload), `b325682a` (native display
handover/cursor integration), and `023eca1f` (Mesa/GL compositor and RV64 bundle).
Use an integrated baseline rather than assuming those commits can be applied
independently of their earlier native platform dependencies.

The parent process must supply actual environment variables when spawning:

```text
LD_PRELOAD=/usr/lib/libgpud_drm.so
LD_LIBRARY_PATH=/usr/lib
EGL_PLATFORM=surfaceless
DROSS_BOOTSTRAP=1
```

It also supplies the native `window` bootstrap handle, and `gpu`, a connection to
gpud from its own. Mesa's EGL, GLES, Gallium,
GBM, DRM and zlib shared libraries and the RISC-V musl loader must be in the boot
root. These are the same libraries used by the existing OpenGL compositor.
`Backend::Gles` requests the GL backend; Mesa chooses the hardware adapter.

Physical acceptance on Five on 2026-11-07 identified `AMD CEDAR`, GL 4.5 Core
Mesa 25.1.9 through Oscar's Radeon DRM 2.50.0 path. All 32 offscreen exact-pixel
frames and 32 animated native-window test frames passed. A final static frame
let the native supervisor independently verify the scene colors in physical
scanout. Ctrl-D then stopped USB/audio DMA, the compositor and gpud's rings,
and the system acknowledged a successful halt. This is correctness evidence;
there is no matched before/after performance comparison or conformance claim.

Exact image, seedless module bundle, tested wgpu source/lockfile, supervisor
patch and UART/JTAG/teardown logs are retained under
`results/wgpu-multigpu-20261107/cedar/` outside the branch. They use the matched
native window/protocol cohort from the integrated baseline. The shared-checkout
snapshot also cross-built, but was not the physical-test input.

A subsequent RAM-only native Quake demo run rendered 240 frames, including
231 world frames and 216 distinct images, with the world and HUD independently
verified in a physical USB3 Video capture. That test used the same Mesa/r600
path and explicit CPU readback transfer. Its source, capture, exact artifacts,
storage audit and checked-halt logs are retained in the `cedar/quake/` evidence
subdirectory. This establishes demo rendering; local-server gameplay has its
own validation.

All Five UART/JTAG/boot operations require a gpuq whole-device lease and the
existing `/tmp/unmatched-board.lock`. The board remains powered; no storage,
firmware settings or power controls are changed by this check.
