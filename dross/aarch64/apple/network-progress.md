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
The existing `capture-network.py` eight-second observations are unchanged.

The internal `observe(command, out, nonce=None, kind='raw', bounds=...)` call
also serves the Wi-Fi capture wrapper. It preserves bytes and the same bounded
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
