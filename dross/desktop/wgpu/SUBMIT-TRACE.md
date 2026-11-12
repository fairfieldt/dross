# Private native68 submission diagnostic

This is an observation delta from194bf0e1, after the damage candidate failed its
unchanged120s workload. It is neither a renderer redesign nor an adoption option.
The existing production CPU compositor is unchanged. Keep historical failed logs.

Only the private build-time feature `private-submit-trace` enables hooks. There is
no new bootstrap key, runtime switch, native GPU ABI, authority, command, wait or
deadline. The exact native68 Image/owner/recovery/client/supervisor/opaque rootfs
are reused. Only oscar-windowd-damage is replaced in its hash-checked bundle.
prepare-submit-trace.py requires immutable source, verifies protected source
identity, every donor module hash, static ELF loads, inherited grants/config,
true-init embedding and full bundle readback. Scripts read only owned cache.

Selection uses existing recorded damage geometry. After compositor callback4,
skip two eligible callbacks independently for the8x16 cell and640x480 whole case,
then record one callback of each class. Initialization, other geometry and empty
callbacks do not qualify. The unchanged client still performs1440 updates with
its120s limit. Failure remains failure. No workload phase/geometry is altered.

One fixed8192-record static buffer serves at most two samples. Events contain
only sample/submission/span IDs, numeric kind/opcode, existing RPC request ID,
and relative monotonic start/end times. No payload, pointer, descriptor, address,
credential, body or user string is captured. Overflow increments a saturating
counter and never changes the caller result; analysis rejects overflow or missing
phases/samples. Two eligible warmups per class also avoid first pool growth.

CoreSubmit spans the existing wgpu submission. RawVkSubmit brackets the existing
vkQueueSubmit. Maintenance brackets the existing post-submit device.maintain(Poll).
The parser reports disjoint preparation=core-start..vk-start, raw Vulkan, and
post-submit=vk-end..core-end, with maintenance nested within post-submit. All
existing validation, transition, lifetime, callback and completion paths remain.
Submission tags are1source upload,2parameter upload,3compute,4readback and span
existing finish/submit/wait. Each existing native ioctl gets one outer span;
RPC spans retain existing operation and request ID. Nested RPC prepare/reply and
exchange preparation/send-to-reply/reply processing distinguish projection,
wire/snapshot work and round-trip delay. No owner lifecycle source changes.

Active tracing uses clocks and a short fixed-buffer mutex; it allocates no trace
storage, logs nothing and holds no trace lock across original operations. Output
occurs after windowd returns and renderer teardown, alongside the existing finite
CSV output. Trace collection adds host overhead and consumes the original budgets;
it does not subtract overhead, infer shader time or establish physical clocks.
The two observed callbacks cannot establish end-to-end improvement.

Build with build-composition.py --private-submit-trace using the exact qualified
SDK/Mesa receipt and manual checked own-cache copies. The helper refreshes the
source-matched Rust overlay and binds link/dependency/SDK hashes. Then assemble
with prepare-submit-trace.py from the two authorized native68 donor files.
Run summarize-submit-trace.py on Root's later complete lossless log. It reports
workload/session failure independently of trace completeness and never emits an
adoption verdict. Missing captures, overflow, missing samples or request phases
are diagnostic nonpasses. Root reviews the immutable pin with2009 before hardware.

The successor format is version2. Each selected callback binds a monotonically
numbered context token to its exact owner ThreadId and thread-local token. Scope
and callback guards are !Send/!Sync. Every scope creation/completion and submission
ordinal checks that binding. Foreign-thread attempts never enter the owner's
records or advance its submission count; foreign/stale counters make analysis
fail. There is no implicit worker-thread attribution or token propagation.

Each selected sample must include native ioctl and existing Submit RPC coverage
inside every raw Vulkan submission, with all five correlated nested RPC phases.
Missing all native records, orphan phases, foreign/stale counters and context-token
mismatch are explicit rejection controls. A concurrent CPU discriminator verifies
foreign calls preserve their result while recording no owner-attributed event.
