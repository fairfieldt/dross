# Fixed volatile server-check proposal

Status: source-only follow-up, not implemented or activated. The first locator
cohort retains WRQ refusal and records the actual bounded request metadata.
An observed matching request is required before this proposal is applied.

The unchanged public OEM binary provides these facts:

- WLAN loader waits for a matching `kernel/elf_loader` locator response before
  RFS stat. Stat at0xc05cc8ec calls server-check0xc05caee4 first and requires its
  successful return before continuing.
- The check passes `/readwrite/server_check.txt` (literal0xc13f5ae8) to
  helper0xc05ceb04. It calls0xc05d16b4, whose actual instruction selects
  TFTP opcode2 before the common packet encoder0xc05d1474.
- The later DATA sender takes the literal `hello` at0xc13f5b04 and its actual
  strlen, five bytes, at0xc05cb2d4..0xc05cb2f4. No NUL is part of the payload.
- Its inspected WRQ option descriptors contain blksize, timeoutms and wsize.
  The following stat RRQ descriptors contain blksize, timeoutms, tsize0 and
  wsize, with no explicit rsize0 in that caller. The actual modem option-name
  table at0xc13f6c70 is checked, rather than inferring enum numbers.

`tools/check-oem-locator.py` verifies the pinned actual file bytes and these
instruction/data paths without executing OEM code. Primary evidence is
`results/oneplus-6/port-20261111/wifi/oem-locator-and-server-check-proof-final.json`.
This qualifies a precise possible next request. It does not replace the
planned physical request observation or establish the exact requested numeric
block/window/timeout values.

If the actual request matches, the proposed implementation is one private
volatile object in the existing retained MSS/TFTP session:

1. Admit only the exact pathname, octet mode, current peer, disjoint private
   transfer port and source-qualified bounded options. Reuse the existing
   private never-reused transfer-port allocator; unknown WRQ paths remain
   refused. Do not grant general file writes, user-selected filenames or NV,
   UFS, persist, modemst or filesystem access.
2. Negotiate real bounded options in an actual OACK. Require the successful
   last-fragment receipt before accepting DATA. Retain the exact request,
   OACK, peer/port and transfer ownership across pending publication.
3. Accept only DATA block1 carrying the exact five bytes `hello`. Commit those
   bytes to the session-owned RAM buffer first. The buffer's committed state
   is the prerequisite for preparing ACK1; a merely received packet or a
   success counter cannot manufacture the write receipt.
4. Retain bytes and ACK custody through queued/publishing/sent states. An
   exact duplicate DATA1 may be answered only from the same committed bytes
   under bounded retry policy. A different block, peer, content or partial
   publication quarantines/refuses; it never rewrites the committed object
   or replays unknown effects.
5. No readback of this pathname is established by the inspected check's
   control flow. If the actual client requests it and source review confirms
   that path, expose only the committed five bytes through a separate bounded
   readonly transfer. Never synthesize a successful read from an uncommitted
   buffer. Preserve the buffer until reset in case an actual readback is
   required; do not treat this prospective route as accepted yet.
6. This object records a volatile host write only. Ready continues to require
   real WLFW45/v1 and drained locator/TFTP queues under the same6s guard. It
   is not firmware authentication, PD-UP, NV persistence or Wi-Fi readiness.

Before activation, execute the actual pinned tqftp WRQ/OACK/ACK primitives
beside the fixed Rust state machine, test premature DATA/ACK, wrong peer/path/
block/content, duplicate DATA, uncertain OACK/ACK and retained committed bytes,
then review a separate minimal integration diff against the observed request.
There is no generic writable TFTP mode or compatibility switch in this design.
