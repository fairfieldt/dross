# wgpu graphics

This crate uses wgpu 30.0.1 over Mesa RADV/Vulkan or Mesa OpenGL/GLES and Oscar's existing GPU services.
It is separate from the compositor. wgpu is the graphics API for Oscar's own apps and toolkit, on the platform's
Vulkan driver-module interface (`dross-native-vulkan`); ported programs keep their native API on the same modules,
vkQuake on Vulkan and Servo's GL through Zink ([../gpu](../gpu/README.md#which-graphics-api-a-program-uses)).
The current source uses OSCR3 and is integrated with the target-aware game
catalog. The initial port used d99e85df; later production integration uses the
common370 platform baseline. Build a matching release cohort, not a mix of
historical executables.
See [INTEGRATION.md](INTEGRATION.md) for packaging, retained evidence and gates.
This shared API does not imply every application/backend is hardware-accepted.

The scene uses WGSL, an indexed draw, a sampled RGBA texture and a depth
attachment. A near textured quad is drawn before a larger cyan quad; the later
quad must fail the depth test where they overlap. The demo rotates the geometry.
It requests no optional wgpu features and uses downlevel device limits.

- `oscar-wgpucheck --backend vulkan --bus 6`: hardware-only offscreen check. Three device lifetimes,
  four target allocations per lifetime (480x320, 513x337, 320x480, 480x320), eight
  frames per target. `--backend gles` exercises the same scene through EGL and
  OpenGL; select that adapter with Mesa's `DRI_PRIME` environment rather than
  `--bus`. Exact interior samples check texture quadrants, occlusion,
  background, BGRA channel order and row pitch. Software adapters are rejected.
- `oscar-wgpudraw`: interactive Oscar shared-window application, with resize and
  close support. Receives `window`, optional `gpu-bus` for Vulkan, and
  `gpu-backend=vulkan` (default) or `gpu-backend=gles` bootstrap values. Vulkan
  imports native Memory when supported; other devices use completed readback
  for Window::present.
- `oscar-wgpuaccept`: finite hardware fixture. Receives `display`, private
  `scanout` and `windowd` image capabilities, display geometry, `gpu-bus` and the
  usual Mesa environment values. Launches GPU windowd, checks pixels in imported
  native Memory and FrameDone acknowledgements, resizes through trusted pointer
  input, clicks close and requires windowd to exit after restoring scanout.
  Synthetic input belongs only to this test process.
- `oscar-wgpurun`: boot-fixture launcher for both checks. It supplies Mesa loader
  variables at process creation; init bootstrap values alone cannot set musl's
  library search path or preload the gpud adapter.

## Build

From the repository root:

```sh
# Build the rootfs first if its dynamic musl loader is absent.
NO_DRIVERS=1 sh dross/build-linux.sh
sh dross/desktop/wgpu/build-musl.sh
```

For RV64 Cedar clients, see [CEDAR.md](CEDAR.md) and `build-cedar.sh`.
The LCD Deck uses the same x86-64 binaries, bus 4, and its existing rotated
Vulkan window server; `../../deck/build-wgpu.py` builds a finite test image
from retained matching boot inputs.

`DROSS_MUSL_LIBC` may name a retained x86-64 musl loader instead. The binaries
are under `dross/desktop/target/wgpu-musl/bin`. Like the existing Vulkan apps,
these use Linux compatibility for Rust std, dynamic musl, Mesa and libdrm;
window IPC and Memory sharing use native Oscar capabilities.

For a Linux D700 check, build `oscar-wgpucheck` for the host and run it under
that machine's gpuq lease, with `scripts/with-clocks.sh`. Native checks use the
existing `LD_LIBRARY_PATH`, `LD_PRELOAD` and `VK_DRIVER_FILES` configuration and
a `gpu` channel, as documented in `../gpu/README.md`. All D700 GPU work and reboots
require a lease.

## Shared application API

`Gpu::new(Backend, bus)` supplies a public wgpu Device and Queue.
`Gpu::request` accepts an application's required features and limits, which
are checked against the selected adapter. Vulkan enables host-memory import when available;
GLES uses the public wgpu device request without that extension. Software
renderers are rejected. `output::Output` supplies a BGRA render target, padded
GPU transfer, optional native destination and explicit CPU readback. Existing
application targets can use `encode_from_texture` directly.
The [Quake port](../quake-wgpu/README.md) exercises this API with Richter's
world renderer, native input, and a separate original-engine local server.

## Presentation boundary

Drawing and copying use public wgpu APIs. `native.rs` imports an independent
alias of the native window Memory through `VK_EXT_external_memory_host` and
wraps that Vulkan buffer with wgpu's HAL interop. Device creation enables the
extension after checking availability. No Mesa or Vulkan types enter the native
window protocol, and no wgpu fork or X11/Wayland surface is needed.

A padded GPU transfer buffer handles wgpu's 256-byte texture-copy row alignment.
GPU buffer copies repack rows into the window's tightly packed BGRA surface.
The interactive demo selects import only when the created device enabled it.
Other Vulkan devices and GLES use explicit CPU readback/native-window transfer.
The checkers also read pixels for verification. This still involves GPU copies and windowd's
existing composition/presentation path; it is not a zero-copy scanout claim.

Only one render submission is in flight. Each completion wait is bounded to
500 ms. A render-completion failure aborts before destructors can free imported
backing while GPU work might still reference it. Successful resize/close retires
Vulkan buffers and allocations before dropping their retained native Memory
aliases. gpud retains its existing independent safety checks during process loss.
Intentional GPU hangs and recovery are outside this feasibility test.

The Vulkan interop and host-memory extension are specific to that backend.
Cedar's GLES backend has separate [native acceptance](CEDAR.md), using the
already integrated classic Radeon/Mesa driver path. These checks establish
neither full WebGPU conformance nor a graphics performance improvement.

Hardware evidence and exact tested inputs are retained outside the branch in
`results/wgpu-d700-20261107/`.

On Indite's D700 (PCI 06:00.0), the Linux run passed 30 repetitions of the
96-frame check (2,880 frames). The clock wrapper recorded 850/1370 MHz core/VRAM
in 31 of 32 samples on the active GPU; the first sample was idle at 300/150 MHz.
The native Oscar boot passed the 96-frame check through gpud/RADV, followed by
32 imported-window frames, 32 FrameDone acknowledgements, three real resize
Configure events and close. Windowd recorded 39 completed physical display
flips and acknowledged firmware restore. The boot reported all checks passed.
These establish feasibility and correctness, not a performance improvement or
full API conformance. See the retained report for exact sources and commands.

The shared device/output refactor also passed 96 exact frames through Vulkan
and 96 through surfaceless hardware OpenGL on the Linux D700. Native Cedar
passed 32 exact offscreen frames and 32 animated native-window frames, with
independent physical scanout verification. Evidence is retained under
`results/wgpu-multigpu-20261107/`. All GPU and whole-device tests require gpuq.
