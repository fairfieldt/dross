# Muted deny refusal diagnostics

Native81 stopped before enrollment: all four complete captures reported
DenyAdvance,54 advances, last phase1, kernel FaultRetained/error5, no IRQ and
no store attempt. In the unchanged kernel engine, error5 is Admission and
advance54 validates the first full54-word frame. `before[]` remains unaccepted;
only `observed[]` contains that refused frame. The actual failed register/value
was absent from the old log and remains unknown.

After the same existing best-effort QUERY, PMGR now decodes that cached frame
only for exact snapshot version/scope/epoch, Admission failure and a known scan
origin. The private712-byte reply is unchanged. The requester prints one bounded
`cached-admission` line with origin phase, rule, word, mask, masked expected value
and full raw value. The mask/expected pair explains a predicate; it is never a
replacement register value or a fresh hardware observation. Unsupported metadata,
other faults and unavailable/expired QUERY produce no invented refusal word.
No new QUERY, read, store, deadline, retry, grant or kernel runtime operation is
introduced. Success/poisoning/custody remain unchanged.

`deny_admission.rs` mirrors the existing validator solely to explain its first
failed predicate. Tests compare it with the actual validator for all54*32 bit
changes in both scan modes. Coupled tests run the real kernel controller and
PMGR deny loop, including the54-advance failure, second/final scans, the zero
unaccepted before image, exact masked rule and no subsequent read/store.
Fixture mutations are hypothetical controls, not Native81 measurements.
Evidence: `results/apple-m2/20261110-preflight/audio/sio-refusal-next-260069705d/`.

ABI118 and its off-state predicate, clock/deadline rules and permanent failure
retention are unchanged. Enrollment and fresh capture have not been physically
qualified. DART publication/translation, DMA backing/leaves/start, codec/clock/
reset/High and transport/playback remain unavailable.

`tools/check/cached-reply.conf` is a QEMU-only channel fixture. The ordinary
`pmgr-cache-reply-cpu` actor sends a hypothetical712-byte refusal to the actual
newly built requester, with matching AMW source binding. Its only two grants
are Channels. One/four-CPU guests must print the specific cached error-mask
rule and retained failure, then exit successfully through production init.
The hypothetical raw0x80 is never reported as Native81's measured value.
This fixture/configuration is excluded from the native hardware packet.
