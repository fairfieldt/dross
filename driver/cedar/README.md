# Cedar acceleration

`cedar-engine` is a freestanding `no_std` host for selected **unchanged Linux
Radeon C function bodies**, extracted at build time from the checksummed
v6.12 import. It uses Radeon device/ring definitions, separately from the
existing `amdgpu_device` ABI. D700 and Van Gogh engine code is unchanged.

The port runs upstream R600-style DMA ring setup, pointers and ring test,
Evergreen copy/fence emission and GART/TLB setup, and rs600 PTE helpers (also
used by Evergreen in Linux). `gpud cedar` also runs the CP, GFX ring, IH ring
and evergreen_cs checker from this crate for Mesa r600; see `rv64/DESKTOP.md`.
The adapter owns one synchronous queue. Each
submission is at most 1 MiB and polls a fence/read pointer within 100 ms;
timeouts disable and poison the ring. It does not load firmware, tune clocks,
use GPU interrupts, or wait on host events. The native owner enables PCI bus
mastering only after a valid coherent RAM/GART mapping exists. Failures
disable device BME and quarantine backing; reclamation requires a successful
engine halt and BME off.

The native display owner reserves a 16 KiB ring at VRAM +16 MiB, followed by
a 4 KiB writeback page and a 32 KiB GART table. Correctness tests use +20 MiB
and +21 MiB; scanout starts at +32 MiB. One explicit coherent contiguous
below-4G RAM allocation maps at GPU aperture 0x10000000. These fixed placements
are owned by this display process; no general allocator or DRM winsys is
implied. The existing ATOM path initializes the ASIC and memory first.

One process-owned `PciBroker` retains the sole Host/DBI/config mappings and
serializes iATU transactions for GPU/USB. USB alone owns the MSI receiver;
GPU fences remain polled. Windowd receives only coherent staging RAM and a
presentation channel. It writes changed pixels and submits merged page ranges;
a GPU owner worker validates all ranges, uploads bounded chunks, and
acknowledges completion. Missing staging authority or failed pre-BME setup
preserves CPU scanout. USB and the compositor stop before the GPU worker is
joined and pins are reclaimed. Other bus masters sharing the bridges must
also stop before final GPU bridge-command restoration.

## Verification

```sh
cargo test --manifest-path driver/Cargo.toml -p cedar-engine -p gpud-platform
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-desktop-native --lib
CC_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/clang \
AR_riscv64gc_unknown_none_elf=/opt/homebrew/opt/llvm/bin/llvm-ar \
    dross/rv64/build.sh rv-desktop
```

Use LLVM with a RISC-V backend; Apple's system clang lacks it. Other hosts
can supply suitable tools through the same target CC/AR variables. These
commands do not touch hardware.

Six engine tests execute emitted packets in a host emulator: ring/fence/copy,
40-bit addresses, ring wrapping, GART upload/readback, protected ranges and
bounded failures. The 35 platform tests include a guard that rejects clock
writes/delays/unrelated reads before IO. All 15 native desktop tests pass,
including two presentation-protocol tests for clipping, stride, page merging,
malformed requests and overflow. RV64 linking and four-hart QEMU headless
window/terminal/resource-reclamation acceptance also pass. Emulation is
separate from the physical results below.

All physical evidence is archived under
`results/rv64/cedar-20261105/` outside the branch. Exact Image snapshots,
UART transcripts and OpenOCD logs are retained.

| Physical correctness check | Source | Evidence | Image SHA-256 / RAM CRC32 |
|---|---|---|---|
| Upstream ring test and complete 1 MiB local GPU copy/fence/readback | `9b60d95` | `cedar-dma-1.*` | `e77a21dc1fdf8b915a8e2ca54d3f38602f503b9482608f4f191bd19df3b5ce76` / `ae9a29d4` |
| Upstream GART, coherent host upload and complete 1 MiB readback | `3075666` | `cedar-gart-2.*` | `9b2f7a6e870f7e0fbb5ee95ad773967f09fbfde76492c1335e8ca01149c16f39` / `add66fdf` |

Both halted successfully; the host-DMA test also verified engine halt, PCI
BME off and explicit DMA pin reclamation.

## Matched compositor measurements

Each image performs the same 16 alternating 320x200 window updates,
shared-frame snapshots and physical scanout samples, then starts the native
terminal and USB HID and exits through normal cleanup. Each run presented
22 frames and 20,645,200 changed bytes. CPU variants differ only by temporarily
passing `None` to staging setup. No performance switch, startup benchmark,
or timing counters remain in production source.

| Measured work | Pair 1 CPU | Pair 1 staged GPU | Reverse pair CPU | Reverse pair staged GPU |
|---|---:|---:|---:|---:|
| 16 window updates with scanout samples | 555,434 us | 237,827 us | 559,342 us | 252,112 us |
| Compositor presentation total, 22 frames | 279,156 us | 149,903 us | 263,166 us | 150,574 us |

The measured update workload took 54.9–57.2% less time (2.22–2.34x ratio),
and compositor presentation took 42.8–46.3% less time. This is repeatable
end-to-end evidence for retaining coherent staging. It does not measure input
latency, display refresh latency, a bandwidth upper bound, or every damage
pattern. The GPU copied 43,495,424 bytes per staged run because page rounding
includes unchanged pixels; command completion totals were 29,455/29,432 us.
Those command totals are diagnostic aggregates, not throughput claims.

The reverse pair sampled live PLL-derived clocks before/after every update:
all 64 samples were SCLK 649,890 kHz and MCLK 499,500 kHz, with zero failed
queries. These are hardware-register-derived ATOM getter results, not ROM
defaults or an external frequency-counter measurement. No tuning/DPM writes
were performed. Both runs completed USB/compositor cleanup; staged runs also
verified GPU halt, BME off and coherent DMA reclamation. Every run ended in a
successful system halt.

| Image/evidence prefix | Source | SHA-256 | RAM CRC32 |
|---|---|---|---|
| `present-cpu-1` | `b56b4d7`, temporary CPU variant | `33a1c2825513f5b8c20ffa6895be7c06471de87c834ab9bb8a7b858c299fc6ac` | `c45bab88` |
| `present-staged-1` | `b56b4d7` | `f6e005557cd3968e853ed3d9740b7ce43098b72622b458445da4070b1edfa068` | `aa3ebb49` |
| `present-repeat-cpu-1` | `916280d` + `repeat-cpu.patch` | `f5ab2d07d37b77b943aa7e61c4196bf34df1cf64ba944314323b72307b200240` | `ee4f94d3` |
| `present-repeat-staged-1` | `916280d` + `repeat-staged.patch` | `122f118ad10f022528899bc2999425dad595ec26c8ed5113613a5376e452440e` | `740a95dd` |

Each prefix has `.log`, `.Image` and `.openocd.log` files. The archive's
`repeat-manifest.json` records source checksums, sizes and image hashes;
`repeat-{cpu,staged}.patch` retains exact temporary instrumentation.
`compare-autostop.py` is the ordinary RAM runner with automatic Ctrl-D at
terminal-ready so USB/GPU teardown remains part of acceptance.

`Framebuffer::clock_sampler()` supplies lifetime-safe read-only live clock
queries through the v1.1 ATOM GetEngineClock/GetMemoryClock tables. Its guard
allows only PLL-block reads and rejects every write and delay before IO,
while retaining interpreter execution bounds. This ROM reads 0x600/0x608
and 0x61c/0x624. It is not a clock policy or DPM interface.

Remaining: CP/shader firmware and execution, classic Radeon DRM/GEM/winsys,
Mesa r600/OpenGL, hardware cursor, general buffer allocation, and suspend/reset
recovery. The amdgpu winsys cannot serve this pre-GCN GPU.

The physical commands used for the coherent-DMA check and reverse pair were:

```sh
python3 dross/rv64/run-unmatched.py dross/target/dross-rv64-rv-gpu.Image \
    --port /dev/cu.usbserial-201201 \
    --log results/rv64/cedar-20261105/cedar-gart-2.log \
    --expect 'Cedar engine halted, PCI BME off and coherent DMA reclaimed PASS'
python3 results/rv64/cedar-20261105/compare-autostop.py \
    results/rv64/cedar-20261105/present-repeat-cpu.Image \
    --port /dev/cu.usbserial-201201 \
    --log results/rv64/cedar-20261105/present-repeat-cpu-1.log \
    --expect 'rv-desktop: compositor, terminal and surface reclamation PASS'
python3 results/rv64/cedar-20261105/compare-autostop.py \
    results/rv64/cedar-20261105/present-repeat-staged.Image \
    --port /dev/cu.usbserial-201201 \
    --log results/rv64/cedar-20261105/present-repeat-staged-1.log \
    --expect 'Cedar engine halted, PCI BME off and coherent DMA reclaimed PASS'
```

They require an exclusive Unmatched UART/JTAG window. The runner refuses to
overwrite evidence; a subsequent run must use a new log name and the intended
archived Image, rather than a mutable build output.
