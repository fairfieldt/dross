# Native Honeykrisp preparation

`build-asahi.py` prepares an isolated AArch64 Honeykrisp closure. It builds no
kernel, prepares no Rust SDK, and performs no GPU operations. The AGX owner and
client transport are separate work; the AMDGPU transport in `native-mesa` is
not used here.

The sources are Mesa 26.1.6 and libdrm 2.4.131, using the same archive pins as
the existing native RADV work. Target C/C++ code uses Zig 0.14.1, the canonical
native pthread/FILE ABI and native C/C++ archives. Target LLVM is disabled.
The private OS-facing GPU symbols use `native-gpu/symbols.map`.

The macOS host shader tools are built from that Mesa source. Their qualified
dependency cohort is LLVM 20.1.8, libclc's pkg-config version 0.2.0,
LLVMSPIRVLib 20.1.0.0 and SPIRV-Tools 2025.2.1. The build records real library
paths and hashes, including libclc SPIR-V. LLVM and the SPIR-V translator must
use the same LLVM installation: loading both Homebrew `llvm` and `llvm@20`
caused `mesa_clc` to crash during helper generation, even though both reported
20.1.8. These dependencies are host tools, never target runtime libraries.

Use an existing AArch64 native C runtime archive from a completed SDK build.
SDK preparation within one checkout must be serialized with other SDK users.
The Mesa builder does not acquire that window or invoke the SDK itself.

```sh
python3 dross/toolchain/mesa/build-asahi.py \
  --build-root target/apple-m2/mesa-integration \
  --runtime-archive /absolute/path/to/libdross_c_runtime.a \
  --out /absolute/path/to/primary/results/apple-m2/asahi-build-1
```

`--host-tools-only` qualifies the host shader tools before an SDK archive is
available. Each invocation requires a new evidence directory. Source copies,
host tools, objects and archives stay under the disposable build root. The
record includes thin-archive member hashes, not just archive headers.

The native patch provides a source/runtime build identity for the static entry,
empty loader-layer enumeration and internal image modifier storage. It leaves
Linux fd import/export and placed-map extensions unavailable.
`mesa-26.1.6-asahi-host-memory.patch` adds `VK_EXT_external_memory_host` on
dross: Honeykrisp imports a host pointer through the native adapter's private
ioctl, which hands the owner the caller's Memory to pin (whole, aligned,
contiguous 16 KiB granules; `minImportedHostPointerAlignment` is 16384). Display WSI and
KMS are not enabled. `mesa-26.1.6-asahi-batch.patch` submits up to 64
commands per ioctl on dross (Linux keeps `HK_PERFTEST=batch` opt-in): agxd runs
a submission's render commands one at a time and compute in ring order, as it
does separate submits, so batching only removes per-command owner round trips. `mesa-26.1.6-asahi-lost-device.patch` lets a command
buffer keep recording after the GPU owner restarts or faults: when no upload BO
can be made or mapped, the command buffer is put in error and recording goes on
into host memory that never runs, instead of through a null pointer, until the
application makes a new device.
Native device admission accepts Asahi; virtio's socket
transport is unavailable. GPU-owned staging readback followed by a CPU copy
into Oscar Memory is the first presentation path. Wait for successful GPU
completion before copying and honor `FrameDone` before reusing window pixels.

After the archive build, use the link fixture to identify the remaining native
boundary without substitute implementations:

```sh
python3 dross/toolchain/mesa/link-asahi.py \
  --build-root target/apple-m2/mesa-integration \
  --build-record /absolute/path/to/asahi-build-1/build.json \
  --runtime-archive /absolute/path/to/libdross_c_runtime.a \
  --out /absolute/path/to/primary/results/apple-m2/asahi-link-1
```

An unresolved boundary fails the link and is recorded in `link.json`. The
carrier has no native startup contract and must not be booted. A successful
archive or link check does not establish GPU initialization, rendering,
isolation, completion/error handling or supported GL/Vulkan versions.
The link fixture includes `libhk.a` whole to retain actual dispatch, then links
its dependencies normally. Converting the public shared ICD to a static
aggregate and including it whole repeats generated helper definitions.

The [native AGX adapter](../native-agx/README.md) now supplies that OS boundary
with actual capability RPC and strong platform discovery. Its qualified full
Honeykrisp link has no unresolved symbols, and host fixtures execute the real
C-to-wire projection. Use its `check.py` with the qualified Mesa archives and
adapter staticlib. The adapter already includes the canonical C runtime/Rust
std; do not also link the older standalone C-runtime archive. This carrier is
still a CPU/link gate, with no native GPU or boot acceptance.

The shared compiler boundary checks are `test_gpu_namespace.py`; they include
real x86 and AArch64 ELF objects and preserve C++ member names. Set
`DROSS_TEST_OBJCOPY` to the qualified absolute `llvm-objcopy` path and
`DROSS_TEST_BUILD_ROOT` to the task's disposable directory. The numeric C fixture
is `c-runtime/tests/numbers.c`. Its parsing, classification and four FP rounding
modes passed on the native C runtime under eight-core AArch64 HVF; evidence is
`results/apple-m2/20261110-preflight/c-numbers-vm-1/`. This VM gate does not
exercise the GPU or the AGX adapter.

Native Oscar wgpu selects the [coherent Honeykrisp provider](../native-honeykrisp/README.md)
on AArch64. It owns one attenuated alias of the explicitly delegated `gpu`
connection, requires a real owner Hello before enumeration, and retains resources
on unknown completion. x86 retains RADV and RISC-V retains its remote path. All
six AArch64 fixtures pass static link checks. Native hardware wgpu now passes
96 checked frames, 12 target-size cycles and three device lifetimes; wgpudraw
also animates in an Oscar window through inherited scanout and CPU composition.
The copy-out permission and scoped device-ID fixes preserve owner admission.

The per-client UAT implementation now passes an idle native metadata gate with
two VMs at equal virtual addresses, distinct composed BOs, surviving ordinary
client Memory aliases and real FWCtl/handoff cache retirement. The actual
restricted service also passes its metadata/lifetime gate. A separate trusted
harness completes five real compute jobs through the general backend with
cross-VM store checks, foreign BO-ID rejection and intact full-page guards.
Its separate close gate then destroys queues/VMs/BOs and releases ordinary
aliases with all dynamic owner accounting zero. Hardware GL/GLES and Surfman
fixtures also pass shader/framebuffer/resize/thread/snapshot checks and dynamic
retirement after process exit. Per-device file retirement, physical table reuse,
whole-owner shutdown and longer workloads remain open. Evidence is in primary
`agx-client-vm-native-2/`, `agx-client-service-native-1/`,
`agx-isolation-native-1/`, `agx-close-native-1/`, `agx-wgpu-native-1/`,
`agx-discovery-native-1/`, `agx-wgpu-native-3/`, `agx-desktop-native-2/`,
`agx-gl-native-2/` and `native-gl/` under the same
M2 results root.
