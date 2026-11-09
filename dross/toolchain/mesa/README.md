# Native graphics

The x86_64 desktop builder selects native gpud, the static RADV compositor and native applications linked directly to wgpu/RADV. Native backend/compositor builds pass; full desktop rendering, presentation and shutdown gates remain required before this replacement qualifies for deployment.

| Component | Implemented and checked | Remaining |
| --- | --- | --- |
| gpud | Full native executable, imported AMD C driver core, native bootstrap, channel/Memory transport, native PCI/DMA/IRQ backend; imported GMC address tests execute in a VM without unixd; native serving, Memory buffers, submissions/fences/readbacks and checked shutdown pass on Enlight D700 (source `1b69ba84`) | Mesa/service integration, further GPU/architecture validation |
| Mesa | Mesa 26.1.6 RADV/ACO static build; native epilog generation for Tahiti/Navi21/Navi31; native Vulkan GPU-fenced 64×64 triangle and independent read-only Memory import pass on Enlight D700 (source `6865b5fd`), followed by renderer exit, checked DMA shutdown, normal Linux return and exact restoration | Desktop WSI/presentation, service integration, broader GPU/architecture coverage and conformance |

The Mesa fixture checks deterministic machine code, changed code for changed shader operations, and generated diagnostic text. It also checks C++ global constructors/destructors, strings/vectors, and contended static initialization. It compiles shader parts; it neither executes those shaders on a GPU nor renders a frame. RADV's static-library build alone does not prove that every Vulkan runtime path has its C dependencies implemented.

The native path reuses the existing gpud transport and imported Linux driver core. Other architectures retain their supported backend; in particular Cedar requires r600 and is not covered by native RADV. Unix compatibility applications can still use the packaged compatibility libraries.

## Reproduce

Run from the repository root. Install the pinned Rust toolchain from `../README.md`, Zig 0.14.1, Python 3.12+, CMake, Ninja, pkg-config, bison, flex, QEMU x86_64, and e2fsprogs. The script creates a private Python environment with pinned Meson/Mako dependencies. Build tools execute on the development host; this is not native Cargo/rustc yet.

```sh
python3 dross/toolchain/mesa/build.py --clean
python3 dross/toolchain/mesa/test.py --out results/native-graphics/acceptance
```

The first command fetches hash-verified Mesa, libdrm and glslang archives, applies the checked-in patches, builds the native C/C++ runtime, compiles libdrm and RADV, and links the native Mesa fixture. The second builds gpud and the C fixture and runs all three native executables in separate VM boots, with kernel audits and unixd absent. It also runs the Mesa fixture with one CPU to exercise parked C++ initialization waiters. Filesystem checks include firmware reads and fsck.

Build intermediates and fetched sources live under `dross/toolchain/target/native-graphics/`. Commands, logs, input identities, ELF checks, manifests and source snapshots live under `results/native-graphics/` or the chosen test output. These artifacts can be large; they are not committed.

## Runtime boundary

`../c-runtime/` implements allocation, errno, emulated C TLS, pthreads, clocks, streams and formatting over native Rust std and dross syscalls. Its mutex and thread layouts belong to dross. Forced inclusion of its `pthread.h` prevents musl declarations from choosing incompatible layouts. Pure string/stdlib routines are compiled from Zig's bundled musl sources. The C++ subset comes from the same pinned Zig distribution, with native static initialization and destructor registration. No Linux libc, interpreter, dynamic loader or unixd is linked into the checked executables.

Zig's `*-linux-musl` target selects compiler types and headers only. Mesa compilation explicitly undefines `__linux__`, defines `__dross__`, and links with `-nostdlib` against the native archive. Reusing the DRM request numbers and wire structures does not require Linux ioctl syscalls; native device access still needs an adapter to the existing gpud protocol. The prototype deliberately has no fallback implementation that reports successful GPU work.

Native gpud reads its bootstrap once through dross-host and installs it in gpud-platform. A supervisor must delegate `pci`, the existing client/supervisor channels, and named firmware Memory handles with exact lengths. Its native VBIOS source is a Memory handle named `vfct`, containing the exact ACPI VFCT table; existing validation still selects the exact PCI function and IDs. This replaces the Linux sysfs lookup in the native build. Native clients use per-buffer Memory objects; Linux socket/memfd and signal code remains behind Linux cfgs.

## Limits

This is a partial C/C++ runtime, not a general POSIX environment or a stable native C SDK. Cancellation, process signals, C++ exceptions/RTTI, a dynamic loader, arbitrary fd/ioctl compatibility, and the complete C library are outside this prototype. Mesa's CLRX subprocess disassembler is unavailable; its existing IR diagnostic fallback is used. Per-thread CPU profiling is unavailable, rather than substituted with wall-clock time.

The native gpud hardware gate is described in [hardware acceptance](../gpu-hardware/README.md), separately from these Mesa VM tests. It passed on one Enlight D700 with a normal Linux return and exact restoration; the native Mesa frame/import gate passed on the same D700 at source `6865b5fd`. Production compositor and Quake application now link native Mesa; visible presentation and full-image Quake running on that replacement remain unproved. No clock-normalized throughput or frame-rate claim follows. x86_64 is the tested starting point. C runtime types use pointer-width definitions and native syscalls, but the Mesa build wrapper currently targets x86_64 explicitly; ARM/RV ports and tests remain required. Hardware validation must retain the existing bounded submissions and drain/quarantine rules before releasing DMA backing.

Inputs and licenses are recorded in [PROVENANCE.md](PROVENANCE.md).

The private `mesa-frame` fixture receives one fresh `gpu` connection explicitly. Its descriptor integers own native Memory capabilities and never call the Linux fd bridge. Device discovery, mapping and synchronization reuse the existing gpud contract. No filesystem or auxiliary executable directory is delegated: optional dump/capture access fails, drirc defaults are used, and diagnostic syslog output goes to the native log. A separate supervisor imports the completed RGBA8 readback as read-only Memory and checks pixels before acknowledging resource destruction. This remains a hardware acceptance fixture rather than a desktop WSI implementation.

RADV receives a deterministic build-id override derived from the pinned archives, patches, compiler/target configuration and native runtime sources. This replaces unavailable loader-based function identity; it does not substitute timestamps or a constant cache key. The native runtime VM check calls the actual RADV cache-UUID function through a native-only acceptance entry point; it performs no GPU execution. Hardware rendering remains a separate required gate.

The Vulkan fixture links the RADV archive whole, matching upstream Meson semantics for weak dispatch tables. The CPU runtime check verifies required Vulkan core entrypoints, including the physical-device properties callback used by WSI initialization. A confirmed renderer crash can request checked gpud drain after process exit; driver admission, outstanding-fence and DMA checks still decide whether return is safe. No owner is forcibly killed.

The physical frame checker verified 1,012 interior pixels and 2,796 clear pixels after the GPU fence. It rejected a writable mapping of the transferred grant. The RGBA8 frame SHA-256 was `d389dbeaf8ff045f48de011221861d862859e2e9af0fb1dec6eb06deea3a5651`. Evidence is retained in `results/native-graphics/mesa-hardware-frame-dispatch/`, separately from the earlier failed device-initialization attempts and their cold-power recovery. Ticket 246 completed a normal Linux return, exact restoration and lease release. This is correctness evidence, with no frame-rate or clock-normalized performance claim.

## Production integration

`desktop/tools/build-mac-desktop.py` and `deck/build-desktop.py` build the native
`gpud` and `oscar-windowd-gpu` executables through `toolchain/build.py`.
`desktop/quake-wgpu/build-native.py` links native x86 Quake directly against
wgpu and static RADV, with its own gpud connection. The x86 app manifest contains
no graphics service executable and the session creates no graphics RPC channel. `toolchain/native-mesa` owns the shared
static RADV/Memory adapter; the retained frame fixture imports its descriptor
implementation. The vendored wgpu patches enable dross Vulkan and use static
RADV entrypoints, without a dynamic loader or software fallback.

The ordinary image grants each driver its existing PCI/client/scanout channels,
exact firmware lengths, and read-only firmware Memory. Deck discovery is a
separate exact-length Memory grant. Init copies the live VFCT from its scoped
ACPI maps into a read-only table grant; no captured machine's VFCT is used.

Init retains private controls and Process capabilities for the launcher,
session and native gpud. A Unix reboot asks init to stop managed applications,
close/drain presentation, and request gpud's existing checked DMA shutdown.
Only acknowledged normal process exits permit reset. A failed or uncertain
close retains custody and backing; no graphics owner is forcibly killed.
The existing platform watchdog remains independent recovery, and a watchdog
return is not checked native graphics shutdown acceptance.

The ordinary `cargo xtask image deck` and `cargo xtask image indite` builders
accept `--check --data --quake-data DIRECTORY` together. That builds the full
application/data closure and runs the existing real launcher close/reopen test
with the production native compositor, direct RADV Quake and local server.
Each round requires 30 observed world frames before cooperative close and normal
reap. The existing physical presentation/terminal checks also run; init then
closes presentation and proves gpud DMA shutdown before normal return. Omitting
Quake inputs preserves the narrower presentation-only check. Neither a built
image nor this documented test contract is a passing hardware receipt.
