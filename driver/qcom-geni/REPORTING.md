# S3706B configuration and finite polling

This stage extends125 with CONFIGURE1 and POLL2, using the same actual retained
Cold5 owner. Controller-only profile4 never grants this authority. The kernel
serializes metadata/stage preflight through the actual guard and wire operation;
concurrent/repeated configuration cannot pass a stale preflight. Output remains
an exact4096-byte ordinary private writable Memory record, copied only after
healthy guard completion. The existing backing-kind limitation is unchanged.

The actual cached descriptor must match max1079/2279,10 objects,80-byte Data1,
Ctrl23 at1b/3bytes and Ctrl28 at1d/1byte. Before any control write, the session
reads those two packets plus Ctrl8 and Ctrl20. Finger-enable/max10/report-maskff
and unchanged geometry/normal mode are mandatory; unexpected bytes are cached
and refused. No F12 control is written. There is no default-mask substitution.

Configuration writes only F01Ctrl0 at0d as(old&~3)|84 and F01IRQmask06 at0e,
with exact documented readbacks. Configured bit7 is a write event and reads0
(RMI4 Rev.E3.2.1/page31); the expected whole read byte is the written value
with only that bit cleared. The actual byte is never masked. It waits at most100ms for Unconfigured to clear, reads old
attention at07, verifies current status/prerequisites, and reads one complete
80-byte seed regardless of IRQ. There is one attempt; failure retains/poisons,
without retry, reset or rollback. The actual short guard is fixed2s under the
independent18s boot watchdog, with no pets/disarm.

Polling has a fixed1s guard. It reads the source-qualified F01 status/IRQ word
at06; absoluteIRQbit04 triggers a complete80-byte Data1 read and post-read
status check. Otherwise it returns NoFrame. Code0/1 with Unconfigured clear is
valid; a new80 flag, bootloader40 or other status code faults the session.
Complete empty frames are lift and differ from NoFrame. A failure never exposes
partial contacts. Cached prerequisite/status/last complete packet diagnostics
perform no extra sensor reads.

Coordinates use the exact S3706 R11 expressions: X=((b2&0f)<<8)|b1 and likewise
Y from b4/b3. Forward only finger1/glove6 and validate their inclusive geometry;
known inactive/nonfinger slots may contain stale unused coordinates. Stable
hardware slots0..9 survive motion and lift. Generic16-bit decoding is unchanged
and is not substituted for this sensor's expression.

The TCC1/TCF1 semantic records carry version,epoch,kernel monotonic time, inclusive
geometry,status,seed,NoFrame/Frame,count and at most10 contact records; remaining
bytes are zero. `dross_abi::touch::Report::decode` validates that boundary.
The first native checker configures, returns the complete seed, and performs32
idle polls at12.5ms. It requests no human interaction and sends no GUI input.
A retained touch service/seat startup handshake and live interaction remain a
separate acceptance stage. No GPIO interrupt, calibration or firmware operation
is enabled here.

Source/physical evidence is under
`results/oneplus-6/port-20261111/touch/ownership/`. The reporting tests inject
failure at every wire operation, verify prerequisite refusal before controls,
reset/status semantics, seed/lift and exact fixed bus gates. The compiled C
oracle compares actual pinned S3706 coordinate expressions, DSX object/report
bits and F01 policy with Rust. Host models are not physical reporting evidence.
