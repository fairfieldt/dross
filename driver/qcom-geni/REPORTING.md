# S3706B configuration and polling

`rmi4::reporting`, run by qcom-touchd after discovery: one configuration with its seed frame, then a poll every
12.5 ms for as long as the run lasts. `FixedBus` keeps the wire to exactly these reads and the two F01 writes.

The cached descriptor must match a panel's maxima (1079/2279 on the 6, 1079/2339 on the 6T), 10 objects,80-byte Data1,
Ctrl23 at1b/3bytes and Ctrl28 at1d/1byte. Before any control write, the session
reads those two packets plus Ctrl8 and Ctrl20. Finger-enable/max10/report-maskff
and unchanged geometry/normal mode are mandatory; unexpected bytes are cached
and refused. No F12 control is written. There is no default-mask substitution.

Configuration writes only F01Ctrl0 at0d as(old&~3)|84 and F01IRQmask06 at0e,
with exact documented readbacks. Configured bit7 is a write event and reads0
(RMI4 Rev.E3.2.1/page31); the expected whole read byte is the written value
with only that bit cleared. The actual byte is never masked. It waits at most100ms for Unconfigured to clear, reads old
attention at07, verifies current status/prerequisites, and reads one complete
80-byte seed regardless of IRQ. There is one attempt; a failure ends the run,
without retry or rollback, and the next run starts the sensor from reset.

Polling reads the source-qualified F01 status/IRQ word
at06; absoluteIRQbit04 triggers a complete80-byte Data1 read and post-read
status check. Otherwise it returns NoFrame. Code0/1 with Unconfigured clear is
valid; a new80 flag, bootloader40 or other status code ends the session (the
run exits and init starts the next). Complete empty frames are lift and differ
from NoFrame. A failure never exposes partial contacts.

Coordinates use the exact S3706 R11 expressions: X=((b2&0f)<<8)|b1 and likewise
Y from b4/b3. Forward only finger1/glove6 and validate their inclusive geometry;
known inactive/nonfinger slots may contain stale unused coordinates. Stable
hardware slots0..9 survive motion and lift. Generic16-bit decoding is unchanged
and is not substituted for this sensor's expression.

Source/physical evidence is under
`results/oneplus-6/port-20261111/touch/ownership/`. The reporting tests inject
failure at every wire operation, verify prerequisite refusal before controls,
reset/status semantics, seed/lift and exact fixed bus gates. The compiled C
oracle compares actual pinned S3706 coordinate expressions, DSX object/report
bits and F01 policy with Rust. Host models are not physical reporting evidence.
