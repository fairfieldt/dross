# Private native73 owner-latency diagnostic

Native73's strict614b trace passed both selected callbacks with1368 records and
zero dropped/foreign/stale events. The unchanged workload still timed out. The
whole callback contained87 Submit RPCs with326.863ms summed exchange round trip;
request preparation/copies/reply processing were small. These are nested host
intervals, never shader time. Primary evidence is composition-next/damage-next/
submit-trace/native-submit-1/{trace-summary.json,run/network-log-7.log}.

The source enqueues new calls after polling a connection, then unconditionally
waits1ms between owner passes. This is an avoidable structural gap, but native73
cannot partition it from publication/dependency waiting or external scheduling.
This successor measures first. It changes no scheduling, GPU commands, checks,
workload, timeout or custody. The original1440-update client/120s limit, exact
native73 kernel, compositor614b, supervisor, recovery actors, grants/configuration
and opaque rootfs are retained. Only the owner ELF is rebuilt with the private
build feature private-owner-latency; no runtime or public GPU ABI is added.

The fixed observer captures realm2 request IDs1280..1470 and5480..5880, margins
around the actual native73 windows1365..1397 and5602..5754. There are at most768
request rows and3072 pass rows. Any missing new selected ID/pass is a diagnostic
nonpass, rather than guessed correlation. Rows contain receive/decode interval,
enqueue, first dispatch, ready and send timestamps, pass ordinals, four nonnested
host-active scope aggregates (dispatch/job progress/reply preparation/send) and
six polled pending reasons: sync wait, earlier submit, VM mutation, input fence,
backend unpublished-busy, generic defer. No payload/address/handle is recorded.
Owner thread identity is checked internally and never printed; scope guards are
!Send/!Sync. Foreign calls, malformed data and overflow invalidate analysis.

Pass rows preserve the preceding sleep and all passes while a selected request
is open, with owner/broker/sleep and actual wake timing. No lock is held across
original operations. Observation stops after the last fixed window drains.
Output waits for the existing successful renderer retirement proof. Sequence-
numbered base64 chunks encode bounded unsigned varints with a whole-stream SHA256.
The192KiB inclusive dump budget leaves64KiB within the unchanged256KiB per-process
log burst; chunks are below the8KiB line cap. Budget exhaustion is explicit and
must fail analysis. The kernel ring remains unchanged at1MiB.

check-owner-latency.py tests the real broker/service sources, codec/buffer bounds,
foreign owner, and a fresh-process caller discriminator that proves dispatch is
still on the next pass with exactly one reply. It also checks feature-off host
and feature-on A64 libraries. The fresh process matters because realm IDs never
reset. summarize-owner-latency.py first requires the strict614b client trace,
then correlates every selected request with complete owner/pass coverage. It
reports a combined external channel/scheduling interval bound; the client lacks
an absolute anchor to split directions. Pending observations are polled logical
states, not GPU execution duration. Failed workloads remain failed.

build-owner-latency.py links only apple-agxd from immutable source, preserves
real depinfo/source/command hashes and static ELF identities, then replaces only
that module in checked own-cache native73 donors. It asserts source equality for
kernel/ABI/runtime/GPU lifecycle/rendering/provider paths and byte equality for
all other modules. No SDK/Mesa build/copy is needed: the exact qualified614b
compositor/provider ELF is reused. Root owns all hardware activation and recovery.
There is no performance or compositor adoption claim.
