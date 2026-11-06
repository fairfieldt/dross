# Cedar local VRAM DMA

This freestanding `no_std` host runs selected **unchanged Linux Radeon C
function bodies**. `build.rs` extracts only the listed functions from the
checksummed v6.12 import, avoiding both the Linux DRM/TTM runtime and the
existing `amdgpu_device` ABI. D700 and Van Gogh code is unchanged.

The first interface covers Cedar's R600-style DMA ring setup/read/write
pointers, bounded upstream ring test, and Evergreen copy/fence emission. The
upstream physical-address cache/TLB helper (`evergreen_agp_enable`) is used
without AGP/PCI configuration. The adapter restricts requests to disjoint,
page-aligned local VRAM, at most 1 MiB per synchronous submission. Ring,
writeback and CPU readback all live in local VRAM. Completion polls fences
and the read pointer, with a maximum 100 ms bound. Timeouts disable and
poison the ring. No operation enables bus mastering or device interrupts,
programs clocks, loads firmware, or waits on host events.

The native `rv-gpu` integration reserves a 16 KiB ring at VRAM +16 MiB and a
4 KiB writeback page immediately after it. It tests a complete 1 MiB copy
from +20 MiB to +21 MiB and verifies every dword. Scanout stays at +32 MiB.
These offsets are owned by the native display process; no allocator or DRM
winsys is implied. The owner initializes memory through the existing ATOM
path before starting this engine.

Host packet emulation checks emitted packet formats, 40-bit GPU addresses,
ring wrapping, range rejection, and bounded failure. It is not evidence
that physical DMA initialization works or that compositor performance has
improved. Hardware acceptance and timings must be recorded separately.

```sh
cargo test --manifest-path driver/Cargo.toml -p cedar-engine
CC_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/clang \
AR_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/llvm-ar \
    dross/rv64/build.sh rv-gpu
```

Use LLVM with the RISC-V backend; Apple's system clang lacks that backend.
On other hosts set the same conventional target CC/AR environment variables
to appropriate tools. No hardware access is performed by these commands.

Remaining: useful measured compositor integration. The upstream GART enable/TLB/PTE
helpers now map one explicitly pinned coherent below-4G RAM buffer; native
acceptance uploads and reads back 1 MiB, then halts the engine, disables BME
and reclaims the kernel pin. Physical host-DMA validation remains pending. Shader/CP firmware, classic Radeon DRM
ioctls/winsys, and Mesa r600/OpenGL remain separate work. The amdgpu winsys
cannot serve this pre-GCN GPU.

Physical local-VRAM acceptance passed on Unmatched/Cedar with source
`9b60d95`, Image SHA-256
`e77a21dc1fdf8b915a8e2ca54d3f38602f503b9482608f4f191bd19df3b5ce76`,
U-Boot CRC32 `ae9a29d4`: upstream ring write test, complete 1 MiB GPU
copy/fence/readback, successful native halt. Evidence:
`results/rv64/cedar-20261105/cedar-dma-1.log` and matching Image/OpenOCD
archive. This was a correctness check; no throughput or sustained-clock
measurement was taken.

Native compositor integration uses one `PciBroker` for GPU/USB configuration,
retaining the only Host/DBI/config mappings and serializing iATU transactions.
GPU fences remain polled, and USB alone owns the MSI receiver. A display
worker retains all GPU mappings and DMA pins. Windowd writes only changed
pixels to ordinary coherent staging RAM and submits merged page ranges; the
worker validates all ranges, uploads in bounded 1 MiB chunks, and acknowledges
completion. Missing staging authority or failed pre-BME setup preserves CPU
scanout. The supervisor stops USB and the compositor before joining the GPU
worker and reclaiming pins. Standalone USB entry points reuse the process
broker registry instead of making a second host claim.

Two host protocol tests cover clipping, stride/padding, page merging, malformed
requests and overflow; all 15 native desktop tests pass. Four-hart RV64 QEMU
headless startup, window snapshots, terminal startup and resource reclamation
pass (`results/rv64/cedar-20261105/present-headless-2.log`). Physical GART and
compositor acceleration are still awaiting exclusive board validation and
before/after measurement. The temporary 16-update startup acceptance and serial
presentation counters supply that comparison; they do not establish a speedup.
