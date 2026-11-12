# SSH progress measurement

Run this host tool while a watchdog-bounded Hallow guest is already running,
using the lease that owns that guest. Leave at least 20 seconds before reset.
It does not boot a guest or request a lease.

**Prerequisite:** bind the active guest to a reviewed pack and matching FSD/
Unixd source and artifacts. FSD must use its default read-only mount, with no
`%writable` argument. The reviewed Unix `mount_root` then keeps `/tmp` in its
RAM tree. Record that pack's hash with the capture. This shell does not perform
a filesystem-type check; writable-root and unreviewed guests are unsupported.

```sh
python3 -B dross/aarch64/apple/network-progress.py \
  --ticket ID --kind fixture \
  --out /Users/fairfieldt/dev/dross/results/apple-m2/20261110-preflight/network-progress-1/native-1
```

`fixture` selects a fixed 128 KiB zero file. `kmsg` selects one bounded log
snapshot. In the required cohort both use one new private RAM directory and file, make the file
read-only, report its length and SHA-256, then stream that same file. No caller
file path is accepted. A shell exit trap removes the private file; cleanup after
a disconnected SSH session is not independently verified.

The observation stops at 16 seconds. It records the state at the original
eight-second cutoff without stopping there. TERM/KILL draining adds at most
three seconds, apart from host scheduling and bounded process-table calls.
The separate `capture-network.py` wrapper retains its eight-second limit and
uses the compressed transport described below.

The internal `observe(command, out, nonce=None, kind='raw', bounds=...)` call
also serves the Wi-Fi capture wrapper. Optional internal per-stream byte limits
stop after preserving the limit plus one excess byte, report the stream and
forced closure, and fail the observation. There is no new CLI choice. It preserves
bytes and the same bounded
drain/cleanup, with `frame: null` and no marker parsing. Its `passed` means only
transport completion and observed-process cleanup, never AWOT or hardware
acceptance. The wrapper uses `Bounds(original_ns=8000000000,
observation_ns=8000000000)` to retain its eight-second observation limit.
Raw mode is not a CLI choice and creates no remote file.

`result.json` records monotonic chunk offsets/times, first protocol markers,
byte counts, payload integrity, EOF, exit status and process cleanup. Marker
times describe when the host finished reading them. They are not wire or guest
timestamps. Raw bytes are in `stdout.bin` and `stderr.bin`; the payload's offset
and length identify the selected file inside stdout. Payload bytes are never
printed to the development console.

Cleanup targets observed descendant groups with matching start identities and
rejects groups containing unknown members. Unknown orphans are not adopted.
Read cleanup errors and remaining PIDs before treating a capture as complete.
A successful stream after eight seconds diagnoses an observation bound; it
does not establish a networking fix. A bounded passive TCP trace can supply
wire timing, but this tool does not start one or request administrator access.

CPU qualification uses fake local children, including a real 8/16-second
timeout, partial output, TERM drain and a separate descendant process group:

```sh
python3 -B dross/aarch64/apple/test-network-progress.py -v
```


`capture-network.py` now selects one private read-only RAM kmsg snapshot, reports
its length and SHA-256, and streams `/bin/busybox gzip -c "$file"` over SSH with
PTY allocation disabled. This replaces the plain stream without changing the
snapshot, diagnostics, native packet, four capture times, or eight-second bound.
The gzip wrapper retains its read-only RAM snapshot and private directory until
the authorized guest reset. It deletes no guest log on shell exit or disconnect.
Each run schedules at most seven snapshots, each at most 1 MiB + 16 KiB.
A nonce header, one CRC-checked gzip member, exact decoded length/hash and an
exact end marker are required. Extra members, trailing bytes, corruption,
truncation, nonzero exit, timeout or unverified cleanup fail capture. A stream
completed during TERM/KILL drain remains failed. Cleanup adds the same bounded
three seconds; it does not renew the eight-second observation.

The exact source58b accepted rootfs (`90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318`)
contains BusyBox ELF SHA-256 `46bc1c3fa7d0ca0a1225c0ae46f146b35619d6cd9c4d54e6b356101d6fd8c1f1`.
CPU-only virt qualification executed gzip `-c`/`-dc` on a 120,056-byte binary
fixture and real kmsg, then executed the exact remote script and decoded its
original gzip bytes. Evidence is in
`results/apple-m2/20261110-preflight/joint-main-20261112/native-kmsg-capture/`.
This verifies applet/input compatibility; wired SSH throughput remains physical
work for Root. A different rootfs needs matching compatibility qualification.

Each `network-N/` retains original `stdout.bin` and `stderr.bin`, their lengths
and hashes, the raw observer `result.json`, and `capture.json`. The decoded
bytes and hash live in `kmsg.log` only on complete success; failed capture uses
`kmsg.partial.log` even when its integrity checks passed during late drain.
The wrapper copies decoded bytes to `network-log-N.log` or
`network-log-N.partial.log` and records explicit capture errors. Failed or
unstarted captures make the wrapper fail independently of the boot result.
Transport completion does not accept a native receipt or establish hardware
behavior.

Decoded output is capped at 1 MiB + 16 KiB, matching the existing kmsg final-read
bound. Raw stdout is capped at that bound + 64 KiB (room for incompressible gzip
and framing); stderr is capped at 64 KiB. An oversized stream preserves the
exact observed prefix through one excess byte and its hash, records forced
closure, and never claims a complete raw stream. A compressed expansion beyond
the declared size stops after one excess decoded byte. No diagnostic filter or
compression/budget option is introduced.

```sh
python3 -B dross/aarch64/apple/test-kmsg-transport.py -v
```


The normal capture wrapper also records bounded failure-localization milestones.
SSH `-vvv` diagnostics now pass through the observer's stderr pipe instead of an
untimed `-E` file. Original stderr bytes, hashes and chunk offsets/times are
retained; `ssh-N.debug.log` is an exact compatibility copy after the attempt.
The existing 64 KiB stderr cap applies to both SSH diagnostics and guest stages.
The guest emits six nonce-bound stderr stages: EXEC, SNAPSHOT_DONE, HASH_DONE,
GZIP_BEGIN, GZIP_DONE and END. Each reads the existing Unixd `/proc/uptime`, whose
source rounds its monotonic clock to 10 ms. The exact Native78 BusyBox/Unixd
components ran this script in a CPU guest before adoption. No guest binary or
native owner interface is changed.

`capture.json` and `network-log-N.json` include `timing`: SSH milestones, complete
header-read times, guest uptime stamps, gzip chunk sizes/times and silence to the
unchanged cutoff. A line's host timestamp is when the pipe read containing its
last byte completed. Split lines retain the final chunk's time. Guest uptime is
a separate clock; there is no clock synchronization or wire-time claim. Missing,
malformed, out-of-order or regressing guest stages make the new capture nonpass.
A complete late trace cannot promote a timeout. The original raw bytes and
failed/partial files remain the evidence; there is no retry or renewed budget.

Existing Native78 evidence distinguishes awaiting the SSH key-exchange reply
(capture 2) from post-snapshot/hash gzip truncation after 8 KiB (capture 3).
Native67's initial timeout progressed through key exchange into the pre-auth
service exchange. Native79 separately has an awaiting-key-exchange timeout, a
post-exec truncation, and a final success close to the gate. These records do not
establish one cause. Missing gzip completion can reflect compression, blocked
output, transport delay or other scheduling; it does not establish CPU slowness.
The new timing records localize observations without asserting a transport fix.
See `results/apple-m2/20261110-preflight/wifi-cold-topology-next/capture-failure-localization/`.
The extra bounded diagnostic bytes can change near-cutoff outcomes; those remain
failures under the same eight-second rule.
