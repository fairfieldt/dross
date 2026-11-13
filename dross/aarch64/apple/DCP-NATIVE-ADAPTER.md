# Root executable metadata adapter

`dcp_native_capture.py` wraps `dcp_handoff.capture_normal_ram` for the next
reviewed Root cohort. This task has not opened a port or run it on hardware.
Root alone owns the fresh installed-proxy session and hallow lease. No capture
is valid while a guest or another host actor owns that serial session.

## Scope and source checks

The worker checks `--tools/host-tools.json` against m1n1 source
`cf37927d6bf47c502136e7d2c9e61f946b0b8745` and installed binary SHA-256
`8c195ff8442e1b897d0630699094394117a5cecdba125f2ac3da3feb713033b3`.
It hashes the actual binary and the eight pinned source files in
`dcp-handoff-sources.json`, verifies the imported proxy module path, and copies
Root's session receipt privately. Source/build pin verification is **not**
runtime build attestation. Root must bind its reviewed chainload to this exact
session. `--source-identity` records Root's source commit, not a target API.

First, one bounded **transport feature handshake** calls
`UartInterface.nop()` (`REQ_NOP`) with debug/TTY disabled. It synchronizes
`enabled_features` with the target's returned feature mask before metadata or
RAM reads. It is distinct from proxy `P_NOP` and initializes no hardware.

Then three proxy RPCs are called, once each and in order:
`p.nop()`, `p.get_chipid()` (must return T8112), `p.get_bootargs()`.
There is no runtime-version query, get_bootargs_rev/read8, setup, ProxyUtils,
heap allocation, prepare/boot, DCP/RTKit helper, scanner, DCP ACK, MMIO,
firmware write or reset. The pinned UartInterface constructor opens the supplied
exact host port and flushes its host serial buffers. This is why Root must
start from a fresh admitted proxy, not attach alongside live firmware/service
traffic. No target mailbox is read.

The previous adapter skipped transport negotiation. Root's native54 report
observed `UartChecksumError` on the first revision-header read, with zero
header bytes returned, after all three proxy RPCs succeeded. A prior host can
leave target `DISABLE_DATA_CSUMS` enabled while a newly constructed host
interface starts with features zero. Proxy `P_NOP` does not synchronize those
flags. The transport handshake now stores the returned mask on the interface; pinned
`readmem()` then accepts the negotiated checksum sentinel and drains the extra
data-end sentinel. Checksummed peers returning feature mask zero still work.
The handshake is journaled separately as `transport_operation: feature-nop`,
gets the same 3-second call limit and whole-worker deadline, and is never
retried. A failed handshake prevents all proxy RPCs and RAM reads.

`debug=False` is passed to both transport constructors; interface debug and
TTY output are explicitly disabled. Serial read/write timeouts are 3 seconds.
Each open/metadata/chunk/close operation additionally has a 3-second SIGALRM
limit; a separate parent supervises the whole worker for 20 seconds by default
(maximum 60). Thus continuous/dribbled serial input cannot defeat the call
limit, and blocked imports/open/close cannot defeat the independent deadline.
The supervisor kills/reaps only its worker process group on deadline or
interruption. Killing this host reader is not a firmware cancellation or a
DCP stop proof. No retry/recovery/device mutation follows a failure.

## Exact memory operations and retained failures

`--normal-ram BASE:BYTES` is mandatory and has no default. Root's supplied
review history identifies the 24 GiB RAM envelope
`0x800000000..0xe00000000`; expressing it requires
`--normal-ram 0x800000000:0x600000000`. This is an independently reviewed
physical envelope, not a claim that all its bytes are usable/free. The prior
usable-memory observation ending `0xdfffbc000` is not substituted for
mem_size_actual. The BootArgs mapping and ADT extent still must pass the
hook's checks against the supplied envelope. Another board requires its own
review; do not infer a RAM envelope from an unchecked pointer.

After validating the returned BootArgs address, the adapter reads exactly a
2-byte revision header, then uses only the hook's four expected logical reads:
BootArgs, ADT, repeated BootArgs, repeated ADT. Unknown revisions, wrong chip,
invalid addresses, changed snapshots, extra/reordered requests and bad sizes
stop capture. Full BootArgs and its ADT pointer are independently checked by
the hook and adapter before advancing the schedule. Every physical read is
at most 64 KiB. The maximum is **67 physical RAM reads**, **4 MiB + 2306
requested bytes**, plus one transport feature handshake and the three metadata RPCs. There are no FDT reads in
this adapter, no FDT pointer option, and no prepared-FDT inference.

Root supplies a new `--private-out` below an existing trusted private parent.
The new directory is 0700; every created file is 0600. Imports/transport stdout,
stderr and exception traces go to `transport.log` before any worker transport
import. Each returned raw chunk is written unbuffered before interpretation:

- `revision-header.bin`, `bootargs.bin`, `adt.bin`, and repeat copies;
- `operations.jsonl`, including requested extents and successful chunk sizes;
- `worker.json`, `caller-session-receipt.bin`, `identity.json`;
- `descriptor.json` and `result.json` only after full validation succeeds.

A parse failure retains the raw received metadata for offline correction.
A short read retains the available partial chunk and its requested/received
sizes. Bytes never returned by the transport (e.g. an interrupted in-progress
chunk) cannot be preserved. Do not delete a failed directory or dump its data
publicly. Raw BootArgs/ADT and logs can contain serials, command lines, MACs
and calibration. Full hashes/addresses/source/session identity stay private.
Only a freshly constructed allowlist of booleans and fixed status strings is
printed publicly. Public success means stable metadata was parsed; it never
grants ownership or proves DMA quiescence. ADT stays distinct from FDT.

## Root command after integration and review

Set `DCP_TICKET` to Root's newly granted hallow lease, `DCP_PROXY_PORT` to its
exact verified fresh proxy port, and `DCP_SESSION_RECEIPT` to its private
chainload/session evidence file (at most 64 KiB). No port scan is needed.
The source receipt should identify the reviewed source commit, admitted
chainload input hash, lease/cohort and session timing honestly; the adapter
stores it verbatim without treating its claims as runtime measurements.

```
DCP_ROOT=/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110
DCP_TOOLS="$DCP_ROOT/target/apple-m2"
DCP_PRIVATE_PARENT="$HOME/.config/dross/apple-m2-20261110/dcp"
install -d -m 700 "$DCP_PRIVATE_PARENT"
gpuq --on hallow run "${DCP_TICKET:?Root must supply its granted lease}" -- \
  "$DCP_TOOLS/venv/bin/python" -B "$DCP_ROOT/dross/aarch64/apple/dcp_native_capture.py" \
  --tools "$DCP_TOOLS" \
  --port "${DCP_PROXY_PORT:?Root must supply its verified proxy port}" \
  --normal-ram 0x800000000:0x600000000 \
  --source-identity "$(git -C "$DCP_ROOT" rev-parse HEAD)" \
  --session-receipt "${DCP_SESSION_RECEIPT:?Root must supply its private session receipt}" \
  --private-out "$DCP_PRIVATE_PARENT/capture-native-${DCP_TICKET}" \
  --deadline-seconds 20
```

Use the pin's existing venv interpreter. Root may save the single stdout JSON
receipt in public results. The adapter obtains no lease and does not attest
queue state. It refuses an existing output directory rather than overwrite it.
Root retains all raw failure evidence and decides the next physical action;
this command does not prepare a new FDT or acquire native display ownership.

## Host verification

```
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_native_capture.py -v
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_handoff.py -v
```

Tests execute the actual adapter body and supervisor with fake transports,
including maximum-size ADT, transport-handshake/proxy-RPC order, chunk/read/byte limits, invalid
address rejection before reads, unexpected-read rejection, raw parse-failure
retention, partial-read retention, per-call alarm and whole-process kill,
constructor timeout/debug/TTY flags, private permissions, and redaction of
worker stdout/stderr/import diagnostics/exceptions. No test opens a port.


The discriminating wire regression runs the **actual hash-pinned proxy.py**
with an in-memory serial peer, including fragmented frames, command/reply
checksums, negotiated feature masks and data-end sentinels:

```
"$DCP_TOOLS/venv/bin/python" -B dross/aarch64/apple/check_dcp_transport_wire.py --m1n1 "$DCP_TOOLS/vendor/m1n1"
```

Its negative control omits only the feature handshake and reproduces the
first-header checksum failure, zero returned header bytes and queued end
sentinel despite successful proxy metadata RPCs. With negotiation enabled,
the first header drains its sentinel and the following proxy command succeeds.
Full adapter captures are checked against both feature masks zero and one;
a corrupt data-end sentinel still fails closed. All RAM and serial data in
these tests are synthetic; the checker never opens a port or imports setup.
