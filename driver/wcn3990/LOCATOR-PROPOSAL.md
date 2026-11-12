# Fixed WLAN domain locator proposal

Status: integrated and software qualified after parent review. The actual
registered AArch64 kernel and checker built with stable linked source hashes;
the first physical locator cohort completed a query/reply but requested no
file. A cached-query diagnostic is software qualified for the next cohort.
The123 ABI is unchanged. The first TFTP cohort
published service4096/raw1, received GLINK completion, and saw zero file
requests or WLFW45/v1. It returned to authorized Android automatically.

The matching public OEM firmware supplies a concrete earlier gate. This is
stronger than an inference that waiting longer might produce an RRQ:

- `modem.b17` descriptor0xc2be43f0 names `msm/modem/wlan_pd`,
  `wlan_process`, `wlanmdsp.mbn` and the three supported readonly paths.
- Loader0xc064ab40 constructs a locator context containing that domain,
  `kernel/elf_loader`, callback0xc064ad3c and its signal owner. It invokes
  locator registration0xc04c6fd0 and waits for signal bits1/4 before RFS stat.
- Worker0xc04c6edc asks for the context service through0xc04bfea8. The actual
  QMI request is0x21. It iterates returned domains and invokes success only
  when the fixed WLAN domain matches. Callback success sets bit1; failure
  sets bit4. The first RFS stat occurs only on the success branch.
- TFTP initialization0xc05cd104 writes service4096/raw1. Existing Dross
  TFTP namespace matches this default. The vendor daemon's bindings1..12
  therefore do not justify additional TFTP advertisements.

`tools/check-oem-locator.py` hashes the exact MDT/b12/b16/b17 and modemuw.jsn,
checks the real tables and disassembles unchanged executable bytes with LLVM
Hexagon. It checks twelve instruction sequences. No OEM code executes. Its
small temporary ELF section view is an analysis artifact, never a staging or
boot input. This establishes an actual firmware control-flow prerequisite;
it does not prove where the physical modem stopped or exclude earlier EFS/NV
requirements.

The [pinned PD mapper](https://github.com/linux-msm/pd-mapper/blob/5ecd2fe926aca7abfe40724177f63b942cff3947/pd-mapper.c)
publishes service64/version257/instance0 and answers GET_DOMAIN_LIST0x21.
Crucially, the [actual libqrtr body](https://github.com/linux-msm/qrtr/blob/29e36ae164389580a0f8ea7a7fdb728140ae978d/lib/qrtr.c)
computes `(instance << 8) | version`, without masking version. The resulting
NEW_SERVER raw instance is **0x101**, decoded as QRTR version1/instance1.
It is not raw1. `tools/check-servreg.py` executes that body, the actual PD
handler and complete libqrtr QMI decoder/encoder. Five response vectors
match the isolated Rust handler byte for byte, including unknown service
and offset1. The pinned handler ignores offset; this finite map has at most
one entry. Malformed/duplicate/uncorrelated/oversized Rust requests fail. Five host tests
and an isolated no_std AArch64 compile pass, including bounded pending custody.
The pure ledger retains8 request/response slots, permits at most4 known-complete
replies per exact peer/port/transaction/request, changes its opaque ticket on
a completed duplicate, coalesces pending duplicates, and quarantines unknown
publication without releasing retained bytes. It is now connected to the existing fixed123 session.

The unchanged official OTA's `modemuw.jsn` is713B, SHA256
`e75d94b61df3e86c5b3f7a976d93f726cb85f2b897a8ea80a0924b9bb9c1a3bf`.
It maps `kernel/elf_loader`, `tms/servreg` and `wlan/fw` to `msm/modem/wlan_pd`, instance180,
with service_data_valid0/service_data0. The isolated handler exposes only
all three sourced entries; unknown queries return a successful empty list.
It reports database revision1, following the actual handler. This metadata
locates a domain; it says nothing about that domain's current state. No
PD-UP, remote firmware authentication or network readiness is fabricated.

The reviewed integration:

1. Keep the current fixed123(authority, immutableWlanmdsp) input contract,
   immutable exact asset verification before effects and actual retained
   MSS/process/power/current-epoch session. Reuse the same nonrenewable6s
   discovery guard. No new authority, user protocol operand or timing option.
2. After accepted peer HELLO, publish the fixed locator from a privately owned
   listener67, disjoint from TFTP listener2 and transfer ports3..66. Preserve
   real NEW_SERVER whole-packet publication receipt. No locator reply before
   its advertisement has completed, and no port reassignment within the epoch.
3. Demultiplex only current peer data addressed to67. Parse bounded QMI
   requests and answer only the source-qualified GET_DOMAIN_LIST. Retain
   private peer/port/transaction/request bytes and response custody through
   queued/publishing/sent states; duplicate requests correlate to retained
   exact bytes, and unknown publication quarantines rather than replaying.
   QMI responses have no invented acknowledgement: their receipt is the
   actual final successful GLINK fragment, just like current TFTP packets.
4. Bound request slots, replay count and aggregate queue bytes. Keep control
   replies ahead of data. Existing remote-restart checks invalidate the whole
   edge. Pending resources remain pinned under the same kernel session until
   reset. No raw QRTR/SMEM/PA/VMID/epoch interface becomes public.
5. Ready still requires actual WLFW45/v1 plus drained protocol/locator/TFTP
   queues and completed transfers. Install the opaque handle before healthy
   guard handback. A locator reply alone never makes Ready.

The applied diff registers only this metadata handler and its
private transport state. RMTFS/NV, WRQ/server_check compatibility, SCM, MSA,
PD-state notifications and broad service registries remain separate work
requiring their own actual source/request evidence. The source-qualified
locator gate is the causal change proposed for the next cohort; there is no
reason to extend the guard or blindly publish other services.

Durable qualification records live under primary
`results/oneplus-6/port-20261111/wifi/`:
`oem-locator-and-server-check-proof-final.json`, `servreg-three-entries.log`,
`wlfw-causal-source-inputs.json` and `pd-source-extra-inputs.json`.
The parent retains the actual first TFTP camera/return evidence under
`wlfw-tftp-1/`.

The complete registered executor passes12 tests with real OEM bytes
and actual Endpoint/Router code: it publishes both fixed services, serves the
actual locator request before the modeled RFS request, completes a full signed
asset transfer, and requires an actual45 advertisement. Failure tests cover
both locator advertisement and reply publication uncertainty, retained peer
identity, restart and source-qualified WRQ refusal. Its cached diagnostics
classify only the three fixed firmware paths or server_check and record numeric
rsize/seek/tsize/opcode without arbitrary filenames or extra device reads.
The current RRQ and WRQ predicates are unchanged.

The OEM RFS stat path first invokes a server check. The exact WRQ pathname is
`/readwrite/server_check.txt`; its encoder explicitly chooses opcode2, and its
actual payload is the five bytes `hello` (strlen of the literal at0xc13f5b04).
The first post-locator diagnostic cohort deliberately retains WRQ refusal so
an actual request can verify this source-qualified next gate. No volatile
write service is included in this candidate. The RFS stat option table uses
blksize, timeoutms, tsize0 and wsize in the inspected caller; it does not supply
rsize0 there. Cached diagnostics will distinguish actual requests instead of
relaxing a parser speculatively.

Immutable native artifacts, commands and linked-source hashes are recorded in
primary `wifi/locator-native-acceptance.json`; the root application record is
`wifi/locator-root-application.json`. No physical locator request, server-check
write, domain state or WLFW endpoint is established by these software tests.

The first actual locator cohort (`wlfw-locator-1/`) physically completed both
advertisements and one locator query/reply, but observed zero TFTP requests,
no file bytes and no45 endpoint before the fixed deadline. Android authorized
ADB returned automatically in40.13s. Its first instrumentation did not retain
the query name, so this does not prove that the WLAN loader was unblocked.
The query-only diagnostic now caches the known name or an8-byte SHA256 prefix,
actual transaction/peer/offset, encoded domain count/instance, and a sent flag
set only by the matching response's actual final-fragment receipt. Response
bytes, fixed mappings, readiness predicates, guard and WRQ refusal are unchanged.
