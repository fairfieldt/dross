# Native graphics prototypes

This branch prototypes both process hosting changes on x86_64. It does not switch the desktop launcher or the production graphics backend.

| Component | Implemented and checked | Remaining |
| --- | --- | --- |
| gpud | Full native executable, imported AMD C driver core, native bootstrap, channel/Memory transport, native PCI/DMA/IRQ backend; imported GMC address tests execute in a VM without unixd | Supervisor launch wiring, delegated firmware/VFCT, real GPU bring-up, rendering, drain and shutdown on hardware |
| Mesa | Mesa 26.1.6 RADV/ACO static build; native executable generates fragment epilogs for Tahiti, Navi21 and Navi31 without unixd | Native device-access adapter to gpud, complete Vulkan runtime linking, resource/sync/presentation integration, hardware validation |

The Mesa fixture checks deterministic machine code, changed code for changed shader operations, and generated diagnostic text. It also checks C++ global constructors/destructors, strings/vectors, and contended static initialization. It compiles shader parts; it neither executes those shaders on a GPU nor renders a frame. RADV's static-library build alone does not prove that every Vulkan runtime path has its C dependencies implemented.

The existing Unix-hosted Mesa service remains the usable graphics backend. The earlier gpud transport port is reused: this prototype changes the executable's runtime, rather than replacing that protocol or its imported Linux driver code.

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

Native gpud reads its bootstrap once through dross-host and installs it in gpud-platform. A supervisor must delegate `pci`, the existing client/supervisor channels, and a filesystem containing firmware. Its native VBIOS source is a Memory handle named `vfct`, containing the exact ACPI VFCT table; existing validation still selects the exact PCI function and IDs. This replaces the Linux sysfs lookup in the native build. Native clients use per-buffer Memory objects; Linux socket/memfd and signal code remains behind Linux cfgs.

## Limits

This is a partial C/C++ runtime, not a general POSIX environment or a stable native C SDK. Cancellation, process signals, C++ exceptions/RTTI, a dynamic loader, arbitrary fd/ioctl compatibility, and the complete C library are outside this prototype. Mesa's CLRX subprocess disassembler is unavailable; its existing IR diagnostic fallback is used. Per-thread CPU profiling is unavailable, rather than substituted with wall-clock time.

No physical GPU, clocks, throughput or frame-rate claim follows from these VM tests. x86_64 is the tested starting point. C runtime types use pointer-width definitions and native syscalls, but the Mesa build wrapper currently targets x86_64 explicitly; ARM/RV ports and tests remain required. Hardware validation must retain the existing bounded submissions and drain/quarantine rules before releasing DMA backing.

Inputs and licenses are recorded in [PROVENANCE.md](PROVENANCE.md).
