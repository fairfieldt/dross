# Native A630 Turnip provider

This finite AArch64 provider links Mesa 26 Turnip/IR3 directly to the actual
OnePlus 6 GMU/CP owner. It uses the same explicit firmware, power, MMIO and
separate stream 0/5 DMA capabilities as `adreno-cpcheck`. `initialize` performs
GMU/HFI startup, signed kernel PAS13 authentication, SQE/CP initialization and
an owned write/fresh-fence/readback before Vulkan device enumeration is admitted.
There is no software renderer or simulated DRM completion.

Build the private CPU archives with
`driver/adreno630/tools/build-turnip.py --build-root TASK_TARGET/turnip --out PRIMARY_RESULTS/new-build`.
Use explicit absolute `DROSS_TURNIP_ROOT` and `DROSS_TURNIP_RECORD` inputs for
this crate. `plan.py` checks archive/member identities and reconstructs the
actual shared-ICD object boundary. Cargo supplies one real native C runtime/std;
do not additionally link the standalone archive used for CPU qualification.

The target is the private SDK's `aarch64-unknown-dross.json`, with
`-Zjson-target-spec -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem`
and the native `dross/user/user.ld` linker script. Build example
`adreno-rendercheck`, then compact it with `dross/rv64/module.py` for RAM boot.
No new kernel graphics ABI is required beyond the accepted fixed 118/120/121
and scoped DMA/owned NC memory APIs.

The renderer has one serialized context/ring. BO IDs name actual owned Normal-NC
allocations, with CPU NX mappings and GPU executable mappings. A bounded trusted
IB list must refer to live owner extents. Every submission waits for a fresh
device-written cache-flush fence before Vulkan sync signaling or completion
receipts. This is a trusted driver boundary, not untrusted-client PM4 validation.
TU BO references are decremented by the backend; only the final reference may
logically retire storage. Backing/domain mappings stay pinned until reset, and
storage can be reused only after synchronous completion. No live-GX unmap is
pretended to succeed.

Only actual NC memory is advertised as host coherent. Cached memory types,
external FD import/export, sparse mappings and presentation are unavailable.
Private Unix file/device calls report their lack of authority; GPU operations
use the typed owner interface. Native stream parsing uses real C streams.

`adreno-rendercheck` draws a 16×16 procedural vertex/fragment checkerboard and
copies it to a readback buffer poisoned with 0x5a. It checks all 256 RGBA pixels
with volatile reads against `[xParity*255,yParity*255,255,255]`. Initial zero
backing, the clear color, a constant color and unchanged poison cannot pass.
It prints pixel acceptance before destroying objects, then separately proves
CP halt and GMU slumber/reset. Uncertainty parks the process and resource graph
until the independent whole boot 15/18 second guard resets the board.

This provider currently requires the trusted finite-image watchdog admission;
it does not yet supply long-lived runtime recovery. The fixed client aperture
is 24 MiB, backed by the shared 32 MiB kernel NC pool. The capacity follows
the actual panel requirements query, rather than a user-tunable setting.

Hardware Raster 2 passed: all 256 poisoned-readback pixels matched, all eight
BOs retired with the owner still Ready, CP halted, GMU slumber/reset completed,
and the checker exited0. Android's authorized ADB returned automatically in
40.68 seconds. Raster 1 had an ambiguous cleanup failure caused by the missing
TU final-reference gate; Raster 2 fixes that ownership bug. CPU builds and QEMU
startup/refusal tests remain separate from this physical rendering evidence.

`adreno-panel-requirements` queries the actual 1080×2280 image and linear
readback requirements without allocating the large surfaces or submitting a
full-panel draw. Both RGBA/BGRA images required 10,031,104 bytes; the private
linear allocation rounded to 9,850,880 bytes. Image plus linear therefore
requires 19,881,984 bytes, before command/control BOs. The fixed 24 MiB client
aperture covers that pair plus the measured 172,032-byte device/empty-command
demand and 5,111,808 bytes of drawing headroom. Admission tests reject wrapping,
misalignment, low addresses, zero extents and overflow past the aperture.

`adreno-panel-present` renders a real 1080×2280 BGRA target with 64-pixel
checker cells. It poisons every linear destination word, waits for actual GPU
completion and checks all 2,462,400 pixels. Only after that does it copy the
completed pixels through the kernel's existing display Memory capability. The
checked copy preserves offset and row padding; the mapping retains the normal
console claim for a fixed two-second visible hold, then explicitly returns it.
Firmware DPU scanout remains in place and its memory is never mapped for GPU
DMA. This is accelerated rendering with CPU presentation, not a new DPU driver.

Hardware full-panel present 1 passed: the checker pattern was visible, every
BGRA pixel matched, all eleven BOs retired with owner Ready, CP halt and GMU
slumber/reset passed, and the program exited0. Authorized Android ADB returned
automatically in 41.08 seconds. Evidence is in
`results/oneplus-6/port-20261111/gpu-panel-present-1/`. The printed `copy_ns` in
this first cohort spans verify-to-visible handoff, including logging and mapping;
it is not an isolated copy-throughput measurement.

Primary source, compile, C-body ownership/synchronization, wire-oracle and
hardware evidence is under `results/oneplus-6/port-20261111/graphics/` and the
parent's corresponding `gpu-cp-*`/`gpu-raster-*` captures. Acceptance manifests
are immutable per checker version and include exact source, archive, firmware
and module hashes. Rebuildable outputs remain in the task's own `target/`.
