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
and reclaims the kernel pin. Physical host-DMA validation passed as recorded below. Shader/CP firmware, classic Radeon DRM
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
pass (`results/rv64/cedar-20261105/present-headless-2.log`). Physical GART and compositor validation and the first before/after pair are
recorded below. Temporary 16-update startup and serial timing instrumentation
have been removed.

## Physical coherent upload and compositor validation

`results/rv64/cedar-20261105/cedar-gart-2.log` records upstream GART setup,
1 MiB coherent host upload and complete readback, then engine halt, PCI BME
off, explicit DMA pin reclamation and successful system halt. Source
`3075666`, Image SHA-256
`9b2f7a6e870f7e0fbb5ee95ad773967f09fbfde76492c1335e8ca01149c16f39`,
verified RAM CRC32 `add66fdf`.

The first matched desktop pair used source `b56b4d7` and the same 16 alternating
320x200 window updates, shared-frame snapshots and physical scanout samples.
The CPU image differs only by temporarily passing `None` to staging setup;
there is no retained performance switch. Both runs presented 22 frames and
20,645,200 changed bytes, started USB HID using the shared PCI broker, then
halted and reclaimed USB/compositor resources. The staged run also verified
GPU halt, BME off and coherent DMA reclamation.

| Measured work | Direct CPU scanout | Coherent staging + GPU |
|---|---:|---:|
| 16 window updates with scanout samples | 555,434 us | 237,827 us |
| Compositor presentation total, 22 frames | 279,156 us | 149,903 us |

This pair measured 2.34x lower total update time and 1.86x lower presentation
time for this workload. It does not measure input latency, display refresh
latency, a bandwidth upper bound, or every damage pattern. The GPU copied
43,495,424 bytes (page rounding includes unchanged pixels) in 29,455 us of
command completion time; this is a diagnostic aggregate, not an end-to-end
throughput claim. Independent repeat pairs and actual clock sampling are
being prepared. ROM defaults of 650/500 MHz are not sustained measurements.

Evidence and exact snapshots are `present-cpu-1.{log,Image,openocd.log}` and
`present-staged-1.{log,Image,openocd.log}` in that results directory. CPU Image
SHA-256 `33a1c2825513f5b8c20ffa6895be7c06471de87c834ab9bb8a7b858c299fc6ac`,
RAM CRC32 `c45bab88`; staged Image SHA-256
`f6e005557cd3968e853ed3d9740b7ce43098b72622b458445da4070b1edfa068`,
RAM CRC32 `aa3ebb49`. The archive's `compare-autostop.py` is the normal RAM
runner with automatic Ctrl-D on terminal-ready; it performs ordinary USB/GPU
shutdown. Temporary startup loops and timing counters were removed after
capturing this pair. The production source passes all six engine tests,
15 native desktop tests, RV64 linking and four-hart headless QEMU acceptance.

Still outside this port: CP/shader firmware and execution, classic Radeon
DRM/GEM/winsys and Mesa r600/OpenGL, hardware cursor, and system suspend/reset
recovery. No amdgpu API or D700/Van Gogh engine code was changed.

`Framebuffer::clock_sampler()` now supplies lifetime-safe read-only live clock
queries through this card's v1.1 ATOM GetEngineClock/GetMemoryClock tables.
The platform wrapper allows only PLL-block reads, rejects every register write
and delay before IO, and retains the interpreter's execution bounds. A host
trace of the actual ROM accessed 0x600/0x608 and 0x61c/0x624 with zero writes;
physical values remain unverified until the repeat comparison window. This is
not a clock policy or DPM interface.
