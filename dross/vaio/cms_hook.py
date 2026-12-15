#!/usr/bin/env python3
"""Add one ring-0 native-code door to the captured Sony CMS, offline.

The x86 opcode 0F 0A is undefined on the TM5800. Both operand sizes and both
address sizes reach the #UD stub at N F5998. This module points those four
interpreter cells at a small handler placed in two runs of alignment padding:

  ECX 0   EAX = native word at ESI
  ECX 1   native word at EDI = EAX
  ECX 2   make the 64-byte code line at EDI executable
  ECX 3   jump to the published code at EDI, guest registers in r0..r7
  other   #UD, as before

CMS compiles a hot undefined opcode into a direct jump to its exception entry,
which would skip that handler. Vector 6 therefore goes back to the interpreter
first. A genuine #UD is then raised by the interpreter's own stub.

Outside CPL 0 the handler raises #GP, with the same test that HLT and WRMSR use. The
translation arena also gives up its top 60 KiB, [EF0000, EFF000), for the
uploaded code. Nothing here reaches the laptop or writes flash.

Payload contract: run at a 64-byte-aligned address inside the buffer, keep
r8..r33 and r47, and finish with RETURN. An event before that rolls back to the
last commit and runs the x86 instruction again, so code that commits must be
able to start over from there, with the caller's r0..r7 unchanged.
"""

from __future__ import annotations

import argparse
import gzip
import io
import json
from pathlib import Path
import struct
from typing import Any

from cms_flash_inspect import decompress_envelope, envelope_at, sha256, NORMAL_START
from cms_flash_plan import NORMAL_SLOT_BYTES
from cms_frontend import baseline, check

LOAD = 0x8E000
NOP = 0x14B00000
UD = 0xF5998
INTERPRET = 0x109A50      # Re-derive guest state, commit, fetch at r24.
ENTRY, ENTRY_END = 0x111B60, 0x111C00
CALL, CALL_END = 0x11B550, 0x11B600
COMPILED_FAULT = CALL + 48
RAISE = 0x91558           # Compiled code raises the vector in r40 here.
RAISE_LITERAL = 0xC3CE0   # The only place that names it.
RESUME = 0x10B4C0         # Interpret at r8 after leaving compiled code.
CELLS = (0x17E6EC, 0x17EAEC, 0x17EEEC, 0x17F2EC)
BUFFER, BUFFER_END = 0xEF0000, 0xEFF000
OPCODE = b"\x0f\x0a"
PEEK, POKE, PUBLISH, CALL_NATIVE = range(4)


def aa(alu1, alu0=NOP, commit=False):
    return struct.pack("<2I", alu1, alu0 | 0x40000000 | commit << 31)


def ab(branch, alu0=NOP, commit=False):
    return struct.pack("<2I", branch, alu0 | 0x60000000 | commit << 31)


def la(lsu, alu1=NOP, commit=False):
    return struct.pack("<2I", alu1, lsu | 0x20000000 | commit << 31)


def imm(literal, alu0, commit=False):
    return aa(literal, alu0, commit)


def jump(target, condition=0x80000000):
    check(not target & 7, "branch alignment")
    return condition | target >> 3


def rr(op, d, a, b):
    return op << 20 | d << 14 | a << 8 | b << 2 | 3


def ri(op, d, a, n):
    return op << 20 | d << 14 | a << 8 | n & 255


def load(d, address):
    return rr(0x050, d, 4, address)


def store(address, value):
    return rr(0x044, 12, value, address)


EQUAL, NOT_EQUAL = 0xA8000000, 0xAA000000
LINK_BRANCH = 0
RETURN = ab(jump(INTERPRET))


def entry():
    peek, poke, publish = ENTRY + 72, ENTRY + 88, ENTRY + 104
    code = b"".join((
        aa(NOP, rr(0x170, 62, 1, 63)),                  # compare ECX with 0
        aa(0x4609E103),                                  # r39 = CPL word
        imm(0xC0000000, 0x1A39A700),                    # r38 = r39 & literal
        ab(jump(peek, EQUAL), 0x020366FF),              # #GP unless CPL 0
        aa(NOP, ri(0x173, 62, 1, POKE)),
        ab(jump(poke, EQUAL), ri(0x173, 62, 1, PUBLISH)),
        ab(jump(publish, EQUAL), ri(0x173, 62, 1, CALL_NATIVE)),
        ab(jump(CALL, EQUAL)),
        ab(jump(UD)),
        # peek
        la(load(0, 6)), RETURN,
        # poke
        la(store(7, 0)), RETURN,
        # publish: the sequence at N 8E280..8E2A8
        aa(0x72800003, commit=True),
        la(0x02C00003, ri(0x123, 38, 7, -64), commit=True),
        aa(0x46803A9B, ri(0x103, 39, 38, 32), commit=True),
        la(0x0243009B, commit=True),
        la(0x0243009F, commit=True),
        aa(0x44800000, commit=True),
        RETURN))
    check(len(code) == ENTRY_END - ENTRY, "entry size")
    return code


def call():
    # CMS never branches through the link less than five bundles after setting it.
    code = aa(0x46803A03 | 7 << 2) + aa(NOP) * 4 + ab(LINK_BRANCH)
    check(len(code) == COMPILED_FAULT - CALL, "call size")
    return code


def compiled_fault():
    code = b"".join((
        aa(NOP, ri(0x173, 62, 40, 6), commit=True),
        ab(jump(RAISE, NOT_EQUAL), commit=True),
        # The two bundles CMS uses to leave compiled code, N B55E0 and B55F0.
        struct.pack("<2I", 0x45000000, 0x24777F6F),
        ab(jump(RESUME), 0x14800003)))
    check(len(code) <= CALL_END - COMPILED_FAULT, "fault size")
    return code


def patches():
    """(native address, original bytes, new bytes)."""
    word = struct.Struct("<I").pack
    out = [(at, word(UD), word(ENTRY)) for at in CELLS]
    for at, code in ((ENTRY, entry()), (CALL, call()), (COMPILED_FAULT, compiled_fault())):
        out.append((at, bytes(len(code)), code))
    out.append((RAISE_LITERAL, word(RAISE), word(COMPILED_FAULT)))
    # N ED640 rounds the arena bounds to pages. Round them to 64 KiB instead.
    out += [(0xED650, word(0xFFFFF000), word(0xFFFF0000)),
            (0xED660, word(0x00000FFF), word(0x0000FFFF))]
    return out


def patch(cms):
    """A same-size hooked copy of the decompressed CMS."""
    data = bytearray(cms)
    check(len(cms) == 0x11C821, "CMS size")
    for at, old, new in patches():
        offset = at - LOAD
        check(len(old) == len(new) and bytes(data[offset:offset + len(old)]) == old,
              f"CMS bytes at {at:x}")
        data[offset:offset + len(new)] = new
    return bytes(data)


def words_not_sum(data):
    """The envelope word at 0x14: NOT of the u32 sum from offset 8, itself as zero."""
    body = bytearray(data[8:])
    body[0x0C:0x10] = bytes(4)
    body += bytes(-len(body) % 4)
    return ~sum(struct.unpack(f"<{len(body) // 4}I", body)) & 0xFFFFFFFF


def envelope(normal, payload):
    """Wrap a payload of the original size like the Sony normal-CMS container."""
    old, details = decompress_envelope(normal, "baseline normal CMS")
    check(len(payload) == len(old), "payload size")
    check(struct.unpack_from("<I", normal, 0x14)[0] == words_not_sum(normal), "envelope sum")
    stream = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", compresslevel=9, fileobj=stream, mtime=0) as out:
        out.write(payload)
    data = bytearray(normal[:details["header_bytes"]] + stream.getvalue())
    struct.pack_into("<I", data, 0x0C, len(data))
    struct.pack_into("<I", data, 0x14, words_not_sum(data))
    data = bytes(data)
    check(len(data) <= NORMAL_SLOT_BYTES, "normal slot size")
    check(decompress_envelope(data, "hooked normal CMS")[0] == payload, "round trip")
    return data


def hooked_flash(flash):
    """The first 512 KiB banks with only the normal container replaced."""
    normal, cms, _ = envelope_at(flash, NORMAL_START, "normal")
    data = envelope(normal, patch(cms))
    end = NORMAL_START + max(len(normal), len(data))
    slot = data + b"\xff" * (end - NORMAL_START - len(data))
    return flash[:NORMAL_START] + slot + flash[end:]


def describe(flash) -> dict[str, Any]:
    _, cms, _ = envelope_at(flash, NORMAL_START, "normal")
    data = patch(cms)
    return {"baseline_payload_sha256": sha256(cms), "hooked_payload_sha256": sha256(data),
            "changed_bytes": sum(a != b for a, b in zip(cms, data)),
            "patches": [{"native": f"{at:x}", "bytes": len(new), "old": old.hex(), "new": new.hex()}
                        for at, old, new in patches()]}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("directory", type=Path, help="captured flash directory")
    args = parser.parse_args()
    print(json.dumps(describe(baseline(args.directory)), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
