# Raw snapshot diagnostic

`kmsg_raw_snapshot.py` is separate from the existing gzip collector. It targets
the unobserved post-snapshot interval in Native82. It does not change capture
policy, Wi-Fi code, deadlines, images or actors, and does not justify a core
retry or identify a Wi-Fi failure cause.

The fixed guest script uses builtin printf for EXEC and RAW, invokes the
existing `/usr/bin/kmsg` with stdout directly, then uses builtin printf for
KMSG_DONE and END. The helper already bounds its snapshot to at most
1,064,960 bytes. No guest file, mkdir, read loop, chmod, wc, hash, gzip, cat,
command substitution, external cleanup trap or other child process is needed
after snapshot return. Shell variables never hold or rewrite payload bytes.

Each control line includes the private nonce. The host rejects NUL, incomplete
LF records, marker order/nonce errors, incomplete framing, oversize input,
trailing bytes and reserved control-marker text in payloads. Raw stdout/stderr
are retained; incomplete captures expose only complete received LF records as
explicitly partial evidence. UTF-8 is not required or decoded. Byte/line counts
and hashes are computed only on the host; there is no guest count, guest-file
SHA, independent selected-file proof or gzip qualification.

The API `capture(observer, argv, out, nonce)` uses the existing
`network-progress.py` raw process observer unchanged. Production observation
and original deadlines are both 8 seconds, with its existing bounded cleanup
and stdout/stderr limits. A frame arriving during timeout cleanup still fails.

The CLI accepts `--command-json ARGV.json --out RESULTS --nonce NONCE`. The JSON
must be a string argv containing exactly one `@KMSG_RAW_SCRIPT@` argument,
which the CLI replaces with the fixed remote script. The caller supplies an
authenticated SSH command and owns its authorization. Omitting `--nonce`
generates a fresh nonce. No guest path, program, byte cap or deadline option is
exposed. The same source-qualified guest and unchanged helper remain required.

This is a late snapshot exporter, not a pre-established reader or readiness
barrier. Linux RPC, kernel log reads, scheduling, SSH and output delivery remain
dependencies. Output must go through the SSH pipe, never back into the kernel
log, where a reader could consume its own output.

An earlier read-loop candidate was rejected by actual guest ASH CPU tests.
`read -d ''` and `read -d Z` ignored the custom delimiter, stopped at newline
and silently skipped NUL; the RAM fixtures themselves compared unchanged.
The failed guest runs and initial local-test results remain under
`results/apple-m2/20261110-preflight/wifi-cold-passive1-next/native82-diagnostic/raw-export/`.
The direct-stdout design removes this lossy shell operation entirely.

Run `python3 dross/aarch64/apple/test-kmsg-raw-snapshot.py` for local CPU tests.
They cover the actual local Bash shell with a preprepared snapshot-helper
fixture, a post-snapshot command-denial trap and an injected external-command
failure, plus exact byte/framing/deadline/cleanup cases. These local tests do
not execute the retained guest BusyBox ASH binary or real helper, authenticated
SSH, hardware or the full guest export path.

`test-kmsg-raw-guest-ash.py` separately runs the exact donor normal Image,
true init, Unixd, BusyBox ASH and kmsg helper under QEMU-HVF with1 and4 CPUs,
no network or Apple capabilities. The real helper executes LOG_READ and writes
its frame to a RAM file, preventing console feedback. Separate checks verify
its markers and nonempty data. Fixture producers plus guest cmp verify exact
non-UTF-8, NUL and partial-record bytes; host decode rejects invalid inputs.
A disabled PATH rejects injected post-helper commands. An intentional legacy
post-helper false command reproduces KMSG_DONE without later publication,
showing that this symptom alone is insufficient to infer a kernel stall.
These CPU results do not establish Native82 phase or cause, authenticated SSH
availability, pre-core readiness or physical qualification.
