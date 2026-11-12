# Receive before the one service poll

Private active evaluation on the native79/e3f62d52 source base. This candidate
changes broker ordering, not compositor rendering or production backend selection.
No public switch, protocol, authority, factory/display grant, Memory right or
custody rule is added. Root owns physical activation and recovery.

The native79 joined trace covered186 selected requests, all with first dispatch
on the next pass. Median receive-to-first-dispatch was1.034271ms. Whole-callback
Submit:87 requests,330.114ms summed client round trips,239.932..240.944ms owner
interval bounds,90.055ms receive-to-dispatch,68.344ms active service and162.218ms
owner-sleep overlap. These are nested host intervals and must not be added or
reported as GPU duration. The workload still failed its original120s limit.
Evidence: results/apple-m2/20261110-preflight/composition-next/damage-next/
owner-latency/native-owner-1/{owner-summary,grouped-timing}.json and
run/network-log-7.log. Hardware clocks were not measured by this source-only task.

Pending kind4 records Decision::RejectedUnpublished(-16) from publication. The
actual hardware path can return it for h.serial/engine busy, execution Publish::Busy
and other Error::Busy/ShouldWait mappings; the numeric trace does not distinguish
those branches. It is not an input-fence observation (kind3) or verified GPU
completion. The unchanged service releases only proven-unpublished preparation,
rolls back its output ticket, and retries with original FIFO sequence and absolute
deadline. This candidate does not change that policy or retry it in a new loop.

Each snapshotted peer gets at most one nonblocking receive, one Connection::poll
and one ordinary reply attempt per broker pass. Receive now precedes poll so a
ready call can dispatch and reply without the unconditional following sleep.
At the64-call cap, retain poll/reply-before-receive: delivery may free an admission
slot. New calls still append to the existing FIFO. New CONNECT children remain
outside the current peer snapshot; pending CONNECT publication/backpressure and
role checks are unchanged. The owner still progresses hardware once and waits
with the same1ms deadline per pass. Existing pending requests/jobs, cleanup callback
budget, completion checks, quiescence proof, owner retirement and failure custody
are unchanged. There is no drain loop, blanket busy-spin or Mesa batching shortcut.

check-owner-latency.py now runs the actual broker/service tests with the private
trace enabled and absent. Focused controls cover same-pass ready/FIFO behavior,
one receive/attempt per peer, pending sync dependencies, same-realm signal and
other-peer progress, reply backpressure/rotation/unchanged expiry, full-call-cap
admission, no duplicate replies, and failed-quiescence custody. Existing service
controls still exercise hardware-busy rollback, queue FIFO, input dependencies,
timeouts and genuine completion. A fresh-process trace caller proves same-pass
request correlation. The exact native79 broker fails the new ready-call control
for the expected missing-first-pass replies; its source lives only in own
regenerable test cache. This is a CPU discriminator, not native speed evidence.

build-ready-dispatch.py builds only apple-agxd from clean immutable source. It
uses only the three manually checked own-cache native79 inputs. It checks protected
source equality (including owner loop/trace/hardware/ABI/rendering/provider), the
single internal service capacity-query insertion, actual ELF feature/source stamp,
PT_LOAD normalization, full module readback and unchanged true init embedding.
All other actor/rootfs/config/Image bytes are reused exactly. Existing SDK/Mesa
receipts bind the unchanged qualified614b compositor/provider ELF; no SDK/Mesa
build or guessed display DMA is involved. Preserve all commands, depinfo/input
hashes and failed evidence in primary results. Only final complete packets remain
for Root's immediate checked-copy consumer.

## Controlled native evidence plan (Root)

1. Copy the frozen complete Image/bundle/manifest by fixed-file hash check. Use
   the native79 boot/init/recovery procedure, display resolution/format, RO UUID,
   factory boundary and module graph unchanged. Keep mode=gpu, all1440 acknowledged
   updates and the120s workload bound. No partial-count throughput comparison.
2. Capture complete lossless logs through app/windowd/supervisor exit and dynamic
   owner retirement. Run summarize-owner-latency.py LOG from the frozen source.
   It first requires strict614b client/native-path coverage, then every selected
   owner request/pass. Expect same-pass first dispatch except the intentional
   full-call-cap fallback. Missing fixed-window coverage is a nonpass, never a
   guessed association. Compare sleep/active/external bounds to native79; keep
   original captures, failure status and recovery evidence. Instrumentation is
   identical except its source stamp; no shader-time claim.
3. A timing improvement on selected requests alone cannot qualify the compositor.
   Require all1440 updates, clean app/windowd/supervisor and proven retirement,
   then repeat at least three complete candidate GPU and CPU-damage cohorts in
   alternating order with the same workload, assets, display and timeout. Bind
   unchanged compositor/client dependencies and owner-only delta for every packet.
   Keep failed epochs; report completed whole-workload time/callback distribution,
   publication and maximum submission interval (<2s), not ratios of incomplete
   work. Native79 timeout remains a failed reference, not a completed speed ratio.
   Any untraced comparison packet needs its own explicit instrumentation-equivalence
   binding; this handoff contains only the controlled traced candidate.
4. Keep production CPU damage unless repeatable relevant completed-workload gain
   and native correctness are established. If this still fails or loses to CPU,
   reject compositor adoption. Qualify the common broker change separately on an
   already accepted finite native application workload (Root supplies that exact
   accepted packet/command as a new named input). Both owner variants must finish
   identical work with the same correctness/completion/recovery checks before any
   common-provider gain claim. Do not retain a failed compositor as a product option.
