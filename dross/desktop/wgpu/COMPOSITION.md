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
