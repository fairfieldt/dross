# Private damage experiment and host diagnostics

Full-frame source b27aebd4 is rejected, not adopted. Root native62 completed all
1440 CPU updates (1468 callbacks, app/supervisor 0), while the same GPU workload
without verification timed out after 118 callbacks. CPU acceptance SHA256 is
7958b827eab6353c9a19a606cf85dddf77c3ae073c05d84fc990e598e8ca9f72.
GPU rejection SHA256 is
100feb5f171d17d535b1dfb0defa84f1b3fdee32bd3a88bb44ae13419d6ba588.
The original receipts/logs in primary composition-next/{cpu-native-2,gpu-native-1}
are preserved. No new hardware measurements were made by this task.

The structural reason to test damage is concrete: one cell previously forced
4,096,000 output pixels, at least five serial draw submissions plus full 16,384,000
byte readback and publication at 2560×1600. Removing verification did not rescue
the full-frame renderer. This does not establish a damage-path gain. The candidate
remains separate, private, and absent from production/default backend selection.
There is no new runtime/backend switch, public GPU ABI, import right, factory,
display/device grant or DCP assumption. Delete the candidate if Root's native
correctness or matched repeatability gates fail; do not retain a default-off
production option. Git retains the rejected baseline and diagnostic history.

## Diagnostics first

Commit ad76c57b splits the existing full-frame Renderer host wall time into:

| Field | Boundary |
| --- | --- |
| pack_ns | CPU serialization and its vector allocation/zeroing |
| resources_ns | wgpu buffer/staging allocation and bindings (driver work included) |
| upload_fill_ns | CPU writes into mapped staging |
| encode_ns | Encoder/pass creation, bindings, draws/copy recording |
| finish_ns | encoder.finish, separated from submit |
| submit_ns | queue.submit, including synchronous native driver/RPC/JIT work |
| wait_ns | Existing bounded completion polling and callback processing |
| map_ns | Mapping requests/availability, completed mapping view acquisition |
| decode_ns | Completed bytes to CPU words/retained patch, including allocation where applicable |
| unmap_ns | View release/unmapping, including staging unmap |
| retire_ns | Full-frame transient resources destroyed after proved completion |
| renderer_total_ns | Whole renderer call; distinct from callback total_ns |

Counters report submissions, dispatches, active upload/readback bytes and the
largest host-inclusive finish/submit/wait interval. Reference painting is timed
separately, outside callback total as before. These are not shader timestamps or
sustained clocks. Allocation can include security zeroing and driver calls; a
large submit interval does not prove GPU execution was long. Each stage has host
timer overhead; unclassified bookkeeping can remain in renderer_total_ns.

The existing oscar-windowd-compute/compute-verify images now serve diagnostics
only. Do not relabel their known failing workload as a pass. They buffer
composition-stages rows until shutdown, including when the client fails:

```sh
python3 dross/desktop/wgpu/tools/summarize-composition-stages.py /cohort/full-diagnostic.log
```

This accepts partial/failed diagnostic samples and explicitly labels session
completion. It never produces an adoption verdict. A GPU/device/pipeline creation
before the event loop is outside per-frame stages; lazy work at finish/submit is
inside them.

## Damage design

A hidden in-process RetainedPaint cursor keys the server's screen identity and
paint epoch. New/replaced targets, CPU rendering, another painter consuming the
scene, or explicit invalidation force a complete redraw. Subsequent calls consume
the existing server damage list. Existing CPU render_damage/present_damage and
all wire protocols/signatures remain intact. The new Rust adapter is private to
the compositor experiment, not a GPU/capability ABI.

record_damage paints the existing ordered scene inside each dirty rectangle.
It deliberately does not copy the CPU occlusion optimization; the final pixels
and damage regions match CPU semantics. Each region starts with its own opaque
scene, so overlap cannot accumulate alpha. Frame clips every operation and owns
its clipped source/mask words. No client pointer reaches GPU work. A failed
record/submit stops the child rather than silently advancing a failed frame.

The output storage buffer, tight CPU Canvas and readback buffer persist for the
fixed output size. GPU source/uniform buffers and host-map staging buffers persist
and grow only within explicit budgets, between proved-complete frames. CPU packing
vectors retain capacity; bindings persist until buffer replacement. Actual changed
regions are snapshotted afresh, avoiding stale source-ID/dimension assumptions.

Uploads occur before draws, then exact readback spans patch the retained Canvas.
Rows are clipped, sorted and unioned to avoid duplicate transfers. Sparse holes
remain untouched. More than 8192 source row spans conservatively falls back to a
full readback (not a hidden runtime option); publication still uses original
clipped damage. Copies are split to at most 4 MiB per submission; readback batches
also cap at 64 commands. Draw submissions retain at most 1,048,576 pixels and 64
passes, each dispatch at most 4096×64 pixels. These are work bounds, not a claim
that physical jobs meet a duration limit. Root must check observed durations.

Every submitted batch completes through the existing 500 ms polling policy before
host reuse or destruction. No GPU work waits on a host event. Reused upload staging
maps only between completed frames, with bounded polling; uncertain native polling
parks with the resource graph alive. Source/target replacement and teardown happen
after proved completion. No imported native Memory or physical DMA is introduced.

Only the original damaged pixels are published through unchanged
Display::present_damage, retaining inherited offset, stride, 10-bit conversion,
fences and volatile writes. Readback is not a display fence; no panel-visibility
or zero-copy enforcement claim follows. Output resize is rejected; a new fixed
output renderer gets a fresh retained cursor. Window resize/recreate is supported
through fresh scene snapshots and the server's damage semantics.

## Correctness and finite cohorts

CPU/model fixtures compare the incremental output against both production CPU
render_damage and independent full paint_reference. They cover overlapping and
clipped rectangles, alpha including zero/high bytes, odd rows, scissor, untouched
sentinels, span union/fallback bounds, source replacement, window resize/move,
CPU/GPU target handoff, new target/server identities, empty damage and wrong
geometry. A host test exercises exact partial 10-bit publication with prefix,
stride padding and untouched pixels through the actual Display adapter. The
unchanged WGSL is validated on CPU; models do not prove GPU execution.

Root must first run oscar-damagecheck via the unchanged apple-agx-run carrier.
It checks 48 frames across two target/device lifetimes, including actual partial
readback plus an independent full GPU audit every frame. It receives only a
restricted renderer, no physical display/factory. Then run the full-screen
verification cohort. It checks retained CPU output against paint_reference and
separately reads/audits the entire GPU output before publication on every frame,
catching corruption outside damage. Verification timings are not performance data.

A separate oscar-compositionverifyload executable sends 36 acknowledged primary
updates: three cycles of four cell, four whole, four recreate frames, with two
seconds idle per cycle and a recreate every two frames in that phase. This is a
bounded correctness fixture for expensive full-output audits, not a shortened
benchmark. Existing 2 s acknowledgments, 120 s client limit, 125 s supervisor wait,
150 s compositor guard and 30 s join/log limit remain. A failure stays a failure.

The performance client oscar-compositionload remains exactly 1440 primary updates
with the original three 120/240/120 phases, offered periods, source patterns,
window geometry, two-second idle periods and 120 s limit. It is shared unchanged
between CPU and damage timed runs; no verification reference/audit occurs there.
No private option makes a failing timed run pass by reducing work or raising time.

Root's concrete init fragments use the accepted agx factory and seat mapping:

```text
# Headless damage correctness: separate owner epoch.
native-check apple-agx-run 0 @+agx=factory @module/oscar-damagecheck=image %child=oscar-damagecheck %timeout-ms=120000
# Full-screen verification: separate owner/compositor epoch; short client only here.
native-check oscar-compositionsession 0 @+agx=factory @display=display @seat=input @module/oscar-windowd-damage-verify=module/windowd @module/oscar-compositionverifyload=module/client %mode=verify %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
# Timed A: same current source, CPU, no owner/factory grant.
native-check oscar-compositionsession 0 @display=display @seat=input @module/oscar-windowd-compose-cpu=module/windowd @module/oscar-compositionload=module/client %mode=cpu %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
# Timed B: damage, original full benchmark client.
native-check oscar-compositionsession 0 @+agx=factory @display=display @seat=input @module/oscar-windowd-damage=module/windowd @module/oscar-compositionload=module/client %mode=gpu %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
```

Choose one per epoch, never all concurrently. tools/build-damage-cohort.py builds
fresh native actors, true init, a normal Image and a PT_LOAD-identical metadata
build for the actual-ELF Low audit. It assembles six complete bundles from the
hash-pinned corrected routing receipt: two headless pixel probes, 36-update
damage verification, matched 1440-update CPU/damage, and a full-frame diagnostic
control. Only the experiment command changes from the corresponding accepted
graph. Root owns display/seat resource provisioning, capsule custody, watchdog,
console capture, physical recovery and retirement observers. Preserve any real nonzero offset. Do NOT add boot-epoch: native
init already injects it and duplicate rejection intentionally remains strict.
Factory stays in the trusted supervisor; exactly one existing CONNECT yields the
compositor's restricted renderer. Only window reaches the app. Mode/image checks
and authority rejection are unchanged. No application carrier is widened.

After correctness, Root runs matched A B B A A B B A, fresh source-matched binaries,
normal geometry/format, silence, epoch policy and offered workload. Inspect frame
counts, client/supervisor exits, stage/transfer data, callback/client latency,
idle submissions and owner quiescence. Require repeatable end-to-end gain without
material phase regression. One control is not repeatability. Failed/time-limited
runs cannot be mixed with completed CPU throughput. Record actual sustained clocks
(D700 scripts/with-clocks.sh); state unavailable M2 clocks honestly.

```sh
python3 dross/desktop/wgpu/tools/compare-damage.py \
 --pixels /cohort/damage-pixels.log --verify /cohort/damage-verify.log \
 --cpu /cohort/cpu1.log /cohort/cpu2.log /cohort/cpu3.log /cohort/cpu4.log \
 --damage /cohort/damage1.log /cohort/damage2.log /cohort/damage3.log /cohort/damage4.log \
 > /cohort/damage-comparison.json
```

The parser accepts plain or gzip logs, rejects incomplete client/session samples,
duplicate sequences, source/schema mismatch and ≥2 s observed host submission
intervals. It separates callback total from renderer total and does not infer
clocks, panel visibility or adoption. Keep every failed baseline/experimental log.

## Frozen source/build packet

All source stays on the supplied branch; the stage commit remains independently
reviewable. The final clean commit rebuilds all ten executables at one benchmark
source ID with the same qualified SDK/Mesa receipt. Manual hash-checked APFS copies
populate only the task's cache; build scripts read no other checkout's target.
Use the existing build-composition.py clean-source/dependency binding flow, with
--evidence in this task's sibling evidence/damage-next/native directory. It saves
SDK/coherent receipts, Cargo messages/depinfo/fingerprints, observed dependency
hashes/Git blobs, tools/commands, static ELF audits and source stamps before deleting
copied SDK/Mesa and Cargo output. No generated source snapshots/binaries go into
logs. Only hash-checked handoff executables remain while Root consumes them.

Latest task scope forbids primary writes, so this packet's new evidence stays at
~/.local/state/webb3/worktrees/webb3-3c1abf6f62/evidence/damage-next/. Existing primary
logs/receipts are read-only inputs. Root can copy the new evidence under its own
protocol. No hardware, leases, ports, remote mutation or production merge was done.

## Complete packet preparation

Use the owned tree and branch. Manually hash-copy the qualified SDK/Mesa receipt,
pinned public network source subset, rootfs.tar and touch firmware into this
tree's regenerable caches. No script reads another checkout target. Pin source
before linking; the native composition link helper requires a clean commit.

```sh
python3 -B dross/desktop/wgpu/tools/build-composition.py --branch "$BRANCH" --cache "$OWN/target/composition-cache" --out "$OWN/target/damage-cohort/composition" --evidence "$EVIDENCE/composition"
# Reuse these exact arguments for each separate action, preserving failure logs.
python3 -B dross/desktop/wgpu/tools/build-damage-cohort.py actors --branch "$BRANCH" --work "$OWN/target/damage-cohort" --evidence "$EVIDENCE" --composition "$OWN/target/damage-cohort/composition" --routing "$PRIMARY/composition-next/epoch-routing-fix/consumed-manifest.json"
# Then: kernel, audit, entry, assemble.
```

Only packets/kernel.Image, the six packet bundles and their manifest are retained
for Root's immediate consumer. The same Image embeds the exact compact production
init once; a 1/4 CPU guest verifies normal entry and single epoch injection with a
device-free child. Packet audit validates every native ELF, module inventory and
full bundle readback. This does not qualify Apple hardware or graphics execution.
Retain primary logs, commands, provider/dependency/source hashes and Low receipts;
remove temporary copies, Cargo outputs, raw ELFs and inactive worktree after their
last consumer. The packet manifest names that consumer and cleanup responsibility.

Correctness must precede timing. Run pixels-full/pixels-damage and verify-damage
in separate owner epochs. For timing run cpu/damage in A B B A A B B A order with
fresh epochs and lossless logs; invoke compare-damage.py with four logs per variant
and the successful damage correctness logs. GPU/verify logs require a strictly
positive maximum host-inclusive submission interval below two seconds. CPU timing
uses its existing parser. diagnostic-full is a separate stage-cost control, never
mixed with successful damage throughput. Preserve all failed controls. No clocks,
panel fences, performance gain or production adoption are inferred by packaging.
