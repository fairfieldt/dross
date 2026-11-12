> Full-frame candidate `b27aebd4` was rejected by native62. The existing
> compute executables now serve diagnostics only. The separate unqualified
> damage experiment and current packet recipe are documented in `DAMAGE.md`.

# Private native composition cohort

This is an experiment branch, not an adopted backend. No launcher selection,
public GPU ABI, app carrier or physical ownership policy changes. Retain the
candidate only if Root measures a repeatable relevant end-to-end benefit. Delete
inconclusive/losing candidate programs, adapters, shader and dependencies instead
of keeping a disabled production option. Direct DCP ownership is separate work.

## Rendering and correctness

The existing `Server::paint` supplies the ordered Painter scene and owned client
snapshots. The private recorder captures clipped words, glyphs and masks; integer
compute implements Canvas's exact per-channel `/255` truncation, including alpha
zero preserving the whole destination word. Separate compute passes establish
storage dependencies between overlapping draws. Neither shared client pointers
nor imported native mappings enter GPU submissions. Window replacement/resize
changes the next snapshot. Physical output size is fixed for the process.

D700's existing Vulkan recorder caches partial uploads and uses floating-point
UNORM blending. Its measurements do not prove exact integer alpha behavior or an
AGX benefit. The candidate uses the existing shared wgpu native provider;
Honeykrisp 13.5 and existing admission/quiescence rules remain unchanged. AGX
currently lacks optional host-memory import. Completed GPU-owned readback reaches
`Display::present_pixels`, which retains inherited format/stride, volatile writes,
fences and existing 10-bit conversion. No display DMA or new scanout is assumed.

Every dispatch covers at most 4096×64 pixels, and a submission at most 1,048,576
pixels/64 dispatches. These bound work, not physical duration. Actual completion
uses the existing 500 ms wait policy, which parks native AArch64 with the complete
resource graph alive on uncertainty. Only successful completion permits readback
and publication. Each frame reports the largest observed submit-through-wait
interval, including host submission overhead. Root must establish actual queue
jobs stay well below the supported 2 s boundary. No hardware timings/clocks were
measured by this task.

Current costs include full visible snapshot uploads, per-frame source/parameter
allocation and full-screen publication. Small-damage CPU composition may beat
this substantially. An isolated compute result is not an adoption criterion.

## Trusted factory boundary and native child graph

The current Root `dross/user/apple-agxd/src/run.rs` uses exactly one
`dross_rt::protocol::gpu::connect(factory)` to obtain a restricted renderer. Its
acceptance carrier forwards only window/file handles; it must not gain display
or module-child authority. This branch does not modify that file or the owner.
The private `oscar-compositionsession` instead receives the trusted factory
itself, calls the same CONNECT helper exactly once, and moves only the returned
renderer into its compositor. The factory remains in the trusted supervisor and
is never passed to either child. There is no direct `gpu` supervisor input.

The supervisor requires exactly one `mode` value: `cpu`, `gpu` or `verify`.
CPU rejects all factory/GPU handles and never connects. GPU/verify require exactly
one nonzero `factory` and reject any `gpu` input. Duplicate mode, factory,
required module/display/input handles, or geometry values fail before CONNECT.
It requires 320≤width≤4096, 240≤height≤4096, stride≥width, and format `rgb`, `bgr`
or `x2r10g10b10`. Optional `offset` is 4-byte aligned; optional `boot-epoch` is an
unsigned integer. Rotation/scale keys are rejected; output is unrotated scale one.

Required supervisor handles:

| Handle | Meaning |
| --- | --- |
| `module/windowd` | Matching CPU/GPU/verify image below |
| `module/client` | `oscar-compositionload` image |
| `display` | Existing inherited display Memory, existing mapping/transfer rights |
| `input` | Existing trusted seat channel, existing read/bind/transfer rights |
| `factory` | GPU/verify only: trusted native AGX CONNECT factory |

Required values are `mode`, `width`, `height`, `stride`, `format`. Preserve any
actual existing offset. The supervisor creates client/lifetime channels and
builds the compositor bootstrap from an explicit allowlist: display, input,
client/workload, control, and GPU/verify's one fresh renderer as `gpu`. It passes
`composition-mode` to the child. Each compositor checks its exact image/mode and
renderer count, and rejects any factory, before native GPU initialization.
The app child receives only `window`. The trusted display grant is specific to
the compositor; no raw display or factory authority is added to applications.

Fresh renderer/server/lifetime owners use the existing native spawn adapter.
A failed bootstrap send closes retained owners; a successful send commits MOVE
owners before another syscall can reuse their slots. Failed spawn closes the
restored bootstrap. No stale numeric handle owner closes a replacement object.
The focused fixtures exercise these failures and immediate slot reuse.

Root's proposed native-check graph can use these exact lines (with its accepted
owner service supplying the existing `agx` factory):

```text
native-check oscar-compositionsession 0 @display=display @input=input @module/oscar-windowd-compose-cpu=module/windowd @module/oscar-compositionload=module/client %mode=cpu %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native-check oscar-compositionsession 0 @+agx=factory @display=display @input=input @module/oscar-windowd-compute=module/windowd @module/oscar-compositionload=module/client %mode=gpu %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native-check oscar-compositionsession 0 @+agx=factory @display=display @input=input @module/oscar-windowd-compute-verify=module/windowd @module/oscar-compositionload=module/client %mode=verify %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
```

Run one variant per compositor epoch. Do not place all three lines in one live
cohort or concurrently share the factory with another launcher. Owner factory
CONNECT calls are serialized by their sole trusted caller. Root retains its
separate stable-VM owner epoch, owner retirement observations and external
watchdog/recovery. This task supplies fixture executables, not a complete kernel,
init/owner/seat/firmware bundle. Root supplies those from its accepted J413 base.
No filesystem/game/font/shader asset or dynamic loader is needed by these static
fixtures: font and WGSL data are embedded. Owner firmware/assets remain required.

The client has a 120 s workload bound and 2 s FrameDone waits; supervisor waits
125 s for it, closes control, then waits 30 s for compositor exit/log flushing.
The compositor fails at 150 s or 8192 samples. An uncertain child wait or GPU
completion parks with custody retained; it does not terminate an unknown owner.
A normal client exit plus clean compositor exit is required for supervisor PASS.

## Root pixel and end-to-end comparison

First run `oscar-compositioncheck` through the unchanged accepted `apple-agx-run`
carrier with a fresh native renderer. It needs only `gpu`, no display/input or
child-module grants. Require `composition exact pixels: PASS (16 frames)` and
source stamp. Its 513×337 changing frames compare actual GPU words with Canvas:
negative-origin/clipped blits and text, all 256 alphas, overlap, source destruction
and repeated reset. Then run the supervisor's verify variant and require exact
`Server::paint_reference` equality before publication for every scene. Require
all client/compositor/supervisor PASS markers and owner retirement. Do not use
verification timings as performance evidence.

Each supervised workload uses a real 640×480 shared window and an overlapping
window through existing `Window::connection(true)`. Its title mask contains all
coverage values. Each of three cycles has 120 cell updates at a 100 ms offered
period, 240 full-window updates at a 16,666,667 ns period (both windows), then 120
full updates with the second window destroyed/recreated every 30 frames,
alternating 420×280/320×240. Each cycle ends with two seconds without client
presents. All 1440 primary presents require FrameDone before reuse. External
resize is rejected to preserve the deterministic trace. Root separately tests
interactive resizing/move and current real applications; do not infer their FPS.

For timing run A B B A A B B A, A=CPU and B=GPU, one native compositor epoch each.
Use identical resolution/format/stride, input silence, owner/assets, wall-clock
setting and source. Idle may still incur existing clock/input damage; record it.
Buffer samples until normal exit to avoid per-frame serial output perturbation.
Callback samples include actual inherited publication return; client samples
include Memory copy, request and FrameDone. FrameDone acknowledges snapshots,
not scanout completion. Neither interval proves panel visibility. Root must
capture/review the inherited 10-bit output using its existing accepted observer.
The native host fixture independently checks all channels/stride padding through
both actual Display publication methods; it does not inspect physical scanout.

Save full logs as pixels.log, verify.log and cpu1…4.log/gpu1…4.log, then run:

```sh
python3 dross/desktop/wgpu/tools/compare-composition.py \
  --pixels /cohort/pixels.log --verify /cohort/verify.log \
  --cpu /cohort/cpu1.log /cohort/cpu2.log /cohort/cpu3.log /cohort/cpu4.log \
  --gpu /cohort/gpu1.log /cohort/gpu2.log /cohort/gpu3.log /cohort/gpu4.log \
  > /cohort/comparison.json
```

The summarizer rejects incomplete/duplicate sequences, dirty/mixed/unrecorded
sources and absent/≥2 s submission observations. It reports per-run callback
costs and phase-specific client latency, without an adoption verdict. Retain
D700 clocks via `scripts/with-clocks.sh`; record an actual M2 observer or explicitly
state clocks unavailable. Judge repeatability and small-damage regressions over
the full workload, not shader/microbenchmark results.

## Reproducible native linking and evidence

Manually hash-copy the qualified mesa-integration and native-zink prefixes and
current `agx-discovery/dev-id-build/coherent-build.json` into this owned tree's
`target/composition-cache/` as `mesa-integration/`, `native-zink/`, and
`coherent-original.json`. Retarget copied host-tool symlinks to the local copy.
The current receipt SHA256 is
`eac006960dd5281105bb8d9213808c327f70887f03bd9e6190cbde2f7c3552f7`.
The old native-zink/build-2 libdrm receipt is stale. No script reads Root's target.

Commit clean source first, then:

```sh
python3 dross/desktop/wgpu/tools/build-composition.py \
  --cache target/composition-cache --out target/composition-native \
  --evidence /absolute/primary/results/apple-m2/20261110-preflight/composition-next/factory-fix \
  --branch "$(git -C "$PWD" branch --show-current)"
```

The builder rejects dirty or changed source, relocates only receipt root fields,
and uses the existing provider's archive/thin-member/compiler/header validation.
It links all six binaries at the same source ID and verifies each source stamp,
AArch64 ET_EXEC identity, and absence of PT_INTERP/PT_DYNAMIC. The SDK file
manifest, actual qualified Honeykrisp link plan, Cargo JSON artifact messages,
Cargo `.d` files/fingerprints/binary dep-info, dependency input hashes/Git blobs,
tool versions, exact commands/environment and ELF hashes are preserved in primary
evidence before cache deletion. Historical build paths in those records are
provenance, never runtime dependencies. The receipt/SDK/depinfo manifests bind the
observed build; linking alone does not prove GPU execution or conformance.

Host CPU checks (macOS requires the existing Vulkan portability feature):

```sh
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-wgpu \
  --lib --bin oscar-windowd-compute --bin oscar-compositionsession \
  --features wgpu/vulkan-portability --target-dir target/composition-host
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-desktop-native \
  --lib --target-dir target/composition-host
PYTHONDONTWRITEBYTECODE=1 python3 dross/desktop/wgpu/tools/test_compare_composition.py
```

Keep only the six hash-checked handoff executables while Root consumes them;
remove copied SDK/Mesa/Cargo outputs after linking and the source worktree after
committing. The worker retains responsibility for deleting handoff executables
once Root confirms consumption/cancellation. No Root merge, push, native image,
physical action, measured performance win or production adoption is implied.
