# Native GL/GLES through Zink and Honeykrisp

This prepares a coherent AArch64 Mesa 26.1.6 C/C++ closure for the existing
shared native GL context interface. It compiles the real Mesa GL state tracker,
GLSL compiler, Gallium, Zink, Honeykrisp and private offscreen frontend, then
links them with the actual capability-backed AGX adapter. A successful CPU
link does not establish accelerated rendering or a native boot contract.

The source cohort uses only this new directory. Existing GL, Vulkan/wgpu,
launcher, workspace, SDK and kernel source are unchanged. Root owns the shared
Rust frontend/backend selection and actual owner/delegation integration.

## Inputs and staging

`imports.json` pins selected Servo files at
`2c7d6ac31f67fdf17208f3d8637837a87f383017`, including every blob and SHA256.
That commit is on the port branches, not main, so the files are kept here in
`frontend/` at exactly those contents; the build checks each SHA256.
The public `Context` methods and lifecycle remain the integration interface.
The frontend/header are copied from `frontend/` into the private target
prefix, then `frontend-honeykrisp.patch` selects actual Honeykrisp entrypoints
and a private explicit backend value. No whole-directory import or modification
of the active Servo checkout occurs.

The four imported patches supply static Zink loading, checked drain/custody,
correct host-visible heap fallback, and portable software-screen one-time
initialization. The loader/drain code is independent of RADV; the frontend
backend's process screen ownership is reused with `hk_GetInstanceProcAddr` and
Mesa's actual common device dispatch. All source/license attribution is retained.
Software contexts remain explicitly selected; hardware creation never falls
back to software.

The qualified source has the common native platform and Asahi patches but
needs additional GL patches. `build.py` extracts the same pinned Mesa archive
into `target/apple-m2/native-zink/source/`, applies the identity-checked base
patches followed by the four GL patches, and uses a separate Meson build. This
avoids shared source/.wraplock mutation and generated-header collisions.

GL, Zink and Honeykrisp use one Meson configuration and one common NIR/util/
Vulkan closure. Do not mix this build's objects with the older Asahi-only
configuration, or link both Mesa providers in a renderer. This coherent build
can supply both native Vulkan/wgpu and GL in the eventual shared integration.

Qualified Asahi host shader tools, their dynamic dependencies, libdrm headers/
archive, the native C++ archive and prepared SDK/runtime are read-only inputs.
Their hashes are verified. Zink uses Mesa's NIR-to-SPIR-V generators and needs
no extra glslang build. Target LLVM, X11/Wayland, EGL, GBM, GLX, dynamic loading,
file cache and external fd/placed-memory features stay outside this path.

## CPU qualification

```sh
python3 dross/toolchain/mesa/zink/build.py \
  --mesa-root target/apple-m2/mesa-integration \
  --mesa-record /absolute/primary/results/qualified-mesa-build.json \
  --build-root target/apple-m2/native-zink --jobs 4 \
  --out /absolute/primary/results/new-build-directory

python3 dross/toolchain/mesa/zink/test.py \
  --build-root target/apple-m2/native-zink \
  --out /absolute/primary/results/new-test-directory
```

Programs link GL and Zink from this tree without Honeykrisp
(`../../native-gl`, `../../native-honeykrisp/plan.py --gl-only`); Zink renders through the program's Vulkan
driver module, which carries Honeykrisp (`../../vulkan-module`). The `link-2` record below is from before that,
when one program linked both.

The initial results live in primary
`results/apple-m2/20261110-preflight/native-zink/`:

- `build-2`: all 1,161 original Ninja steps completed, 34 Mesa archives plus the
  actual C frontend; no unprefixed private GPU OS symbols.
- `archive-audit`: all 1,034 unique thin objects and two frontend objects are
  AArch64 ELF.
- `cpu-tests-1`: pinned fixtures execute actual production drain states, all
  four late destructor failure paths, and actual heap/resource selection.
- `link-2`: complete GL/GLES/Zink/Honeykrisp/capability transport link with zero
  unresolved symbols and real GL, state tracker, Zink, HK and AGX entrypoints.

The CPU carrier's failure hook performs real native sleep forever while
retaining its resources. It is a carrier-only substitute for the shared Rust
owner's existing noreturn custody callback, not a successful drain substitute.
It is excluded from `libdross_gl_frontend.a`. The carrier must not be launched.
The final link retains whole `libhk.a` and extracts ordinary dependencies;
it uses the AGX adapter's canonical C runtime/Rust std exactly once.

The native adapter archive used here predates the new owner sync-engine module;
the wire remains identical. Root still needs a combined owner/renderer build
and actual native transport/hardware qualification before deployment.

## Shared API integration

After the real owner hardware gates pass, root can reuse the committed native
GL crate and Surfman adapter with an explicitly selected Honeykrisp backend.
Initialize one delegated AGX connection before Vulkan enumeration; share its
process-owned screen across independent GL contexts, preserve creating-thread
ownership, and keep first creation/last destruction outside the screen mutex.
No ambient device discovery, separate GPU connection, Linux fd import or new
application-facing GL/presentation API is needed.

Keep GPU-owned readback resources and copy completed pixels into Oscar Memory.
Honor FrameDone before writing the next window frame. The pinned Surfman
`unbind_surface_from_context` currently calls `glReadPixels`, `glFinish` and
`glGetError` before detaching a surface; its checked native drain is only used
at context destruction. Use the existing `NativeContext::drain` before handing
that readback snapshot to presentation, leaving attachments/context owned and
propagating failure. Zink treats an observed device-lost fence as finished, so
GL finish/error state alone does not prove hardware retirement. Keep the same
checked drain and noreturn custody rules for context/screen destruction.

Actual acceptance should run the existing GL 3.2 core and GLES 3.0 shader,
uniform/discard, FBO/readback, resize and repeated/concurrent-context fixtures
through the native hardware backend. Require every expected pixel and reject
fd imports without selecting software. No such hardware acceptance was run by
this preparation task.

The small deterministic first-compute packer in [FILL.md](FILL.md) is a separate
CPU fixture for root's current firmware/queue bring-up. Its bounded module has
source/address/length hashes and no hardware operations. Keep that active
payload intact while the owner consumes it.
