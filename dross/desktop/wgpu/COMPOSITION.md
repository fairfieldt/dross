# Composition comparison candidate

This branch is an unevaluated experiment, not an adopted backend. The launcher,
bootstrap ABI, Painter API, native Memory rules and display ownership are unchanged.
Do not merge it into production as an unused/default-off performance option.
Root must either qualify an end-to-end improvement and integrate it, or remove the
candidate executables, private module/shader and their extra dependencies.

## Source findings

- `core/src/server.rs::paint` provides the complete ordered Painter scene and
  snapshots shared client surfaces through existing server policy. It invalidates
  the CPU screen cache, so subsequent CPU composition must rebuild it.
- `gpu/src/lib.rs::Frame` already supplies bounded owned upload recording and
  generation-aware partial uploads for D700. Its Vulkan shader uses UNORM
  floating-point fixed-function alpha blending. That is not evidence of Canvas's
  exact integer `/255` truncation on another backend.
- `wgpu/src/gpu.rs` selects the existing native Honeykrisp or RADV provider.
  AGX currently lacks the optional external-host-memory import. The allowed
  path is completed GPU-owned readback, then a CPU copy to the present adapter.
- `native/src/windowd.rs::Display::present_pixels` retains the inherited display
  mapping, pitch, fences, pixel-format conversion (including 10-bit) and existing
  presentation channel. Completion of a readback is not a display fence.

## Candidate

`oscar-windowd-compute` is a separate experimental replacement executable using
private `composition.rs` and `composition.wgsl`. It accepts the existing windowd
bootstrap plus the existing per-renderer `gpu` capability. Root owns delivery of
that capability through the existing broker; this branch adds no broker wiring.
Missing admission fails before device creation. No DCP/DMA or raw GPU ABI is added.
It requires unrotated, scale-one output and dimensions no larger than 4096².

The recorder snapshots clipped sources and masks into owned words. Integer
compute dispatches implement fills, opaque blits (preserving the unused high
byte), stipple and coverage masks in painter order. Zero coverage preserves the
entire destination word; nonzero coverage truncates each RGB channel as Canvas
does. Separate compute passes establish dependencies for overlapping draws.
Text uses the same font and missing-glyph path. Window resize/replacement changes
the next owned snapshot; the renderer does not retain client pointers or IDs.
Output dimensions are fixed per process; changed output geometry is rejected.

Every dispatch covers at most 4096×64 pixels; each submission covers at most
1,048,576 pixels and 64 dispatches. This bounds work, not elapsed hardware time.
Root must measure that jobs stay well below 2 seconds on supported GPUs.
Every submission uses the existing 500 ms completion policy. On native AArch64,
an uncertain completion parks with the complete resource graph alive. Only
proved-completed readback can reach Display; ordinary teardown has no pending
submissions. There are no imported mappings to retire. No lifecycle service files
or provider ABI/version checks were changed (Honeykrisp 13.5 remains the cohort).

Recording currently uploads all visible sources and allocates source/parameter
buffers per dirty frame. Presentation copies the full screen. Both may make it
lose badly to the CPU damage path, especially for typing. Neither an isolated
compute result nor faster full-scene rasterization justifies adoption.

## CPU checks

From the supplied source tree, with a private target directory:

```sh
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-wgpu \
  --lib --bin oscar-windowd-compute --features wgpu/vulkan-portability \
  --target-dir target/composition
cargo check --manifest-path dross/desktop/Cargo.toml -p oscar-wgpu \
  --bin oscar-windowd-compute --bin oscar-compositioncheck \
  --features wgpu/vulkan-portability --target-dir target/composition
```

The portability feature is needed by the existing Vulkan host imports on macOS.
These commands never request a GPU. The recorder model and WGSL validator do not
prove actual GPU execution or storage ordering. `oscar-compositioncheck` is the
separate Root-only physical probe: 16 changing frames at 513×337, full word-for-word
comparison to Canvas, masks, all alpha values, text, clipped windows, source drop
and repeated reset. It intentionally reports no throughput claim.

## Root physical comparison cohort

1. Pin baseline `feaf0aa1c8ca9d7b54451b90908b08628ec54c75` and this branch's
   commit. Build both from source in separate task-owned build directories with
   identical qualified SDK/Mesa/Honeykrisp 13.5 inputs and record their hashes.
   Follow `toolchain/native-honeykrisp/README.md`; build only the two candidate
   bins via `--bin oscar-windowd-compute --bin oscar-compositioncheck` rather than
   changing the launcher. No other checkout's target is an implicit dependency.
2. Root first runs the pixel probe with an existing admitted renderer capability.
   Require exact equality. Exercise two overlapping windows, masks/glyphs,
   move/occlusion, window resize/destroy/recreate and pointer clipping in a
   diagnostic cohort comparing every completed frame to `paint_reference` before
   touching Display. Hash both preconversion RGB and captured inherited 10-bit
   output; compare CPU and candidate on identical scenes. No diagnostic reference
   painting belongs in the timed cohort.
3. Use the same existing owner, inherited scanout, output resolution/stride/format,
   client binaries and input trace. Only replace the windowd executable and route
   its existing GPU capability. Keep DCP ownership, USB/displays and audio out of
   this cohort. Do not reuse another renderer's owner connection.
4. Run CPU A, candidate B, B, A, then A, B, B, A. Warm each for 10 seconds; collect
   60 seconds per case: idle desktop; one 8×16 typing cell at 10 Hz in a 640×480
   terminal; overlapping 640×480 scrolling windows at 60 Hz; a 1280×720 animated
   app at 60 Hz; repeated resize/close/reopen. Use the same deterministic input
   trace and content for both. Idle must submit nothing. Count client FrameDone,
   completed presentations, late frames, errors and CPU time, plus wall latency.
5. Instrument the common windowd render callback for both variants: callback entry
   through `Display` return. Separately record snapshot/record, GPU completion plus
   readback, conversion/presentation, and packet-to-FrameDone latency. Report median,
   p95 and total frames for each run, not shader timestamps alone. Keep identical
   instrumentation and account for it. On D700 use `scripts/with-clocks.sh`; record
   sustained clocks and source/commands for all hardware. M2 clock evidence must
   come from an actual supported observer, never assumed clocks.
6. Repeat lifecycle quiescence/owner retirement checks with the same source cohort.
   Abort qualification on wrong pixels, uncertain completion, or unbounded jobs.
   Adopt only a repeatable relevant end-to-end gain without material small-damage
   or lifecycle regression. If inconclusive or slower, delete the candidate; do
   not leave a disabled backend. Direct DCP ownership is separate work.

Evidence: primary `results/apple-m2/20261110-preflight/composition-next/`.
No physical action, GPU lease, native admission or hardware measurement was
performed by this task. Native linking and the physical cohort remain Root's work.

## Native linked cohort (continuation)

The original two programs and the four additions below link as static native
AArch64 executables against the current dev-id-build coherent receipt. Linking
and host tests do not establish GPU execution. No hardware action was taken here.

The copied original receipt hashes to
`eac006960dd5281105bb8d9213808c327f70887f03bd9e6190cbde2f7c3552f7`.
`native-link/cache-provenance.json` records the manual APFS clone sources. The
build script changes only `build_root` and `qualified_root` in a derived receipt;
all qualified archive, thin-member, libdrm, C++ and compiler/header hashes remain
checked by the existing provider. The old native-zink/build-2 receipt is not used.
Copied host-tool symlinks were retargeted to the copied mesa-integration prefix.
No build script reads Root's target. The cache-local SDK has its own file manifest.

From an owned source checkout, after manually copying these two prefixes and the
current receipt into that checkout's `target/composition-cache/`:

```sh
python3 dross/desktop/wgpu/tools/build-composition.py \
  --cache target/composition-cache --out target/composition-native \
  --evidence /absolute/primary/results/apple-m2/20261110-preflight/composition-next/native-link \
  --branch "$(git -C "$PWD" branch --show-current)"
```

The cache must contain `mesa-integration/`, `native-zink/`, and
`coherent-original.json`. Run from the owned repository root. The script only
links; it does not spawn, load, probe or run a device. It produces six binaries in
`target/composition-native/bin/`, each audited as AArch64 ELF64 ET_EXEC without
PT_INTERP or PT_DYNAMIC. Its manifest records the exact source, flags, inputs,
SDK digest, binary hashes and sizes. It does not assert graphics conformance.
Do not point it to another checkout's target. Manually copy and hash-check needed
inputs instead; preserve the original receipt beside its relocated copy.

### Root-only runtime wiring

`oscar-compositionsession` is a private native test supervisor, avoiding the
existing AArch64 session's Linux-compat GPU selection. Root supplies:

| Bootstrap handle | Meaning |
| --- | --- |
| `module/windowd` | One of the three windowd variants below |
| `module/client` | `oscar-compositionload` |
| `display` | Existing inherited display Memory, with its existing rights |
| `input` | Existing trusted seat channel |
| `gpu` | GPU/verify only: one freshly delegated native AGX renderer connection |

Supply existing `width`, `height`, `stride`, `format`, and optional `offset` and
`boot-epoch` values unchanged. Do not supply a Linux gpud connection, reuse a
connection already initialized by another renderer, or use `gpu::connect` to
synthesize an AGX connection. Root must obtain this capability through its
already qualified native owner wiring. This is a fixture bootstrap, not a new
public GPU ABI. No raw display DMA address, DCP access, PCI authority, disk,
external display or audio capability is requested.

The supervisor moves display/input and a single optional GPU endpoint into the
compositor, creates only ordinary lifetime/client channels, and starts the
workload with a window channel alone. It never initializes a GPU itself. It
waits for the client (125 s deadline), closes the compositor lifetime channel,
then joins the compositor (30 s deadline, including buffered log flushing).
A failed wait retains custody and parks for Root's external recovery; it does
not terminate an unknown renderer or pretend resources have retired. The
compositor also has a 150 s event-loop deadline and an 8192-sample cap, both
failures. An uncertain GPU completion retains the existing native park policy;
Root's already qualified external watchdog remains necessary for recovery.

Choose the windowd image by module identity, not a production performance switch:

| Phase | `module/windowd` |
| --- | --- |
| Pixel verification | `oscar-windowd-compute-verify` |
| CPU baseline | `oscar-windowd-compose-cpu` |
| GPU timing | `oscar-windowd-compute` |

For the CPU baseline omit `gpu`; it creates no GPU device. For GPU/verify the
same bootstrap path delegates one fresh connection for that run. All variants
use the same native window loop, inherited format/pitch and lifecycle channel.
Root maps these images in its existing native module configuration; this task
has not prepared an image or guessed a machine-specific owner endpoint name.

First run `oscar-compositioncheck` independently with one fresh native `gpu`
capability. Require `composition exact pixels: PASS (16 frames)` and clean
owner retirement. Then run the supervisor with the verification image and the
same workload. Require full word equality to `Server::paint_reference` on every
completed scene, client PASS, compositor PASS and supervisor PASS. Never use
verification timings as performance evidence. Wrong pixels exit with failure
before publication of that frame.

### Repeatable workload and comparison

Each supervised run starts the same `oscar-compositionload`, which opens a
640×480 shared window and an overlapping window via `Window::connection(true)`.
The title mask contains all 256 coverage values. In each of three cycles it sends
120 cell updates at a 100 ms offered period, 240 full-window updates at a
16,666,667 ns offered period (also updating the overlapping window), then 120
full updates with the second window destroyed/recreated every 30 frames,
alternating 420×280 and 320×240. Each cycle ends with two seconds without
client presents. The client waits for FrameDone before writing a shared surface
again and acknowledges all 1440 primary presents before dropping its windows.
It fails after 120 seconds or a two-second frame acknowledgment timeout. Offered
periods include measured work; late frames reduce achieved rate, rather than
starting a new unbounded backlog. The same title/font/content/positions, input
silence, display mode and wall-clock setting must be used for every run.

This exercises real native channels, native Memory, server snapshots, overlap,
coverage masks, window replacement, composition, readback and inherited scanout
publication. It is a controlled desktop workload, not a Quake/application FPS
benchmark or a replacement for Root's interactive resize/move checks. Clipped
negative-origin blits/text and all-alpha behavior additionally belong to the
standalone pixel probe and host fixtures. Do not infer untested application wins.

Run the complete supervisor cohort as A B B A A B B A, with A=CPU and B=GPU.
Use a fresh native renderer connection and the same admitted owner/source cohort
for each GPU run. Save complete native console logs as `cpu1.log` … `cpu4.log`
and `gpu1.log` … `gpu4.log`; save probe and verification logs separately. Keep
Root's normal external watchdog/recovery and owner retirement checks. A native
configuration fragment has this shape (Root substitutes its *actual* capability
names rather than copying placeholder endpoint names):

```text
native oscar-compositionsession @module/windowd=module/CHOSEN-WINDOWD @module/client=module/oscar-compositionload @display=EXISTING-DISPLAY @input=EXISTING-SEAT %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
```

GPU/verify also receive `@gpu=ROOT-FRESH-NATIVE-RENDERER-CONNECTION`; CPU does
not. Existing offsets must be carried as `%offset=...` when applicable. There
are no new init parser directives. Preparing/running that machine-specific
cohort remains Root's action; the placeholders are not executable authority.

After Root has collected the logs, the exact host comparison command is:

```sh
python3 dross/desktop/wgpu/tools/compare-composition.py \
  --pixels /cohort/pixels.log --verify /cohort/verify.log \
  --cpu /cohort/cpu1.log /cohort/cpu2.log /cohort/cpu3.log /cohort/cpu4.log \
  --gpu /cohort/gpu1.log /cohort/gpu2.log /cohort/gpu3.log /cohort/gpu4.log \
  > /cohort/comparison.json
```

The summarizer refuses incomplete runs, missing/duplicate sample sequences,
source mismatches, dirty/unrecorded sources and absent or ≥2 s submission timing.
Its CPU and GPU callback distributions include composition/readback and actual
`Display` return; client distributions separate cell, whole and recreate phases.
The callback begins after source packet handling. Client timing begins before
copying to shared Memory and ends at FrameDone. These complement one another;
neither claims a physical display-completion fence. GPU timing includes CPU
queue submission plus the actual existing completion wait, giving a conservative
submission-duration observation rather than isolated shader timing.

Samples are buffered until normal compositor/client shutdown so per-frame serial
printing does not perturb timed work. Source commits are stamped into both
programs by the builder. The host scanout test independently checks all channels
and padding through the same `Display::present_pixels` used by the candidate,
and compares it with CPU `present_damage`; it does not inspect a real panel.
Root must still verify the inherited 10-bit publication visually/capture-wise
using its existing accepted observer. Clocks were not measured here. On D700
retain `scripts/with-clocks.sh` evidence; on M2 report actual available clock
observations or explicitly say unavailable. No throughput or adoption verdict
is produced by linking, correctness fixtures or the summarizer.

After Root copies the hash-checked binaries into its own build cache, this task's
remaining handoff binaries can be deleted. The SDK/Mesa clone and Cargo build
outputs have no runtime consumer after linking and should be removed. Keep only
the six handoff binaries while Root's physical qualification consumes them; log
and source evidence stays in primary results/Git. If the physical comparison is
inconclusive or loses, remove the entire private candidate and its dependencies,
rather than keeping any variant as a disabled production option.
