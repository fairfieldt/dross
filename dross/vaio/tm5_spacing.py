#!/usr/bin/env python3
"""Tightest producer-to-consumer spacing that the captured CMS itself uses.

The functional emulators have no pipeline. This lint supplies a separate
bound: hand-written native code may not place a consumer closer to its
producer than some straight-line pair of the same kinds in the Sony image.
It is evidence from a working compiler, not a statement of the interlocks.
"""

from __future__ import annotations

import struct

from tm5 import Stop, decode

BASE = 0x8E000
CODE_END = 0x179AB0
WINDOW = 8
LINK_READS = (0x00000000, 0x01000000, 0x02000000)


def bundles(data, base, start, end):
    """Linear decode. Skip a word at a time across zero padding."""
    pc = start
    while pc + 8 <= end:
        a, b = struct.unpack_from("<2I", data, pc - base)
        if a == b == 0:
            yield pc, None
            pc += 8
            continue
        words = (a, b)
        if (b >> 29) & 3 == 0:
            if pc + 16 > end:
                return
            words += struct.unpack_from("<2I", data, pc - base + 8)
        try:
            item = decode(words)
        except Stop:
            item = None
        yield pc, item
        pc += 4 * len(words)


def branch_targets(data, base, start, end):
    out = set()
    for _, b in bundles(data, base, start, end):
        if b and b.branch is not None and b.branch >> 29 in (4, 5, 7) and not b.branch >> 23 & 1:
            out.add((b.branch & 0x7FFFFF) << 3)
    return out


def uses(b):
    """(produces, consumes), each a set of (resource, kind)."""
    made, used = set(), set()
    for slot, raw in b.alu:
        atom = raw if slot == "alu1" else raw & 0x1FFFFFFF
        op, d, x, y = atom >> 20, atom >> 14 & 63, atom >> 8 & 63, atom >> 2 & 63
        low = op & 0x1FF
        if op >= 0x200:
            # Special-register forms seen in ordinary CMS code.
            if op & 0xFF8 in (0x460, 0x4E0, 0x560, 0x5E0) and atom & 255 == 3:
                made.add((d, "special"))
                if (op, x) == (0x460, 58):
                    used.add(("link", "read"))
            elif op & 0xFF8 in (0x468, 0x4E8, 0x568, 0x5E8) and atom & 3 == 3:
                used.add((y, "special"))
                if (op, x) == (0x468, 58):
                    made.add(("link", "special"))
            elif atom in (0x45000000, 0x45800000):
                made.add(("mode", "special"))
            continue
        if atom in (NOP, 0x14800003):
            continue
        check = low < 0x40
        if not check:
            made.add((d, "alu"))
        used.add((x, "check" if check else "alu"))
        if not low & 3:
            used.add((y, "check" if check else "alu"))
        if 0x170 <= low < 0x178 or 0x160 <= low < 0x168 or 0x1E0 <= low < 0x1E4 or 0x1F0 <= low < 0x1F4:
            made.add(("flags", "alu"))
    if b.memory is not None and b.memory & 0x1FFFFFFF != 0x03B00600:
        atom = b.memory & 0x1FFFFFFF
        op, d, x, y = atom >> 20, atom >> 14 & 63, atom >> 8 & 63, atom >> 2 & 63
        if atom == 0x02C00003:
            used.add(("mode", "sync"))
        elif op == 0x24:
            used.add((y, "sync"))
            used.add(("mode", "sync"))
        elif op in (0x40, 0x50):
            made.add((d, "load"))
            used.add((y, "address"))
        elif op in (0x43, 0x53):
            made.add((d, "load"))
        elif op == 0x44:
            used |= {(x, "store"), (y, "address")}
    if b.branch is not None:
        if b.branch in LINK_READS:
            used.add(("link", "branch"))
        if b.branch >> 29 == 5 and not b.branch >> 24 & 1:
            used.add(("flags", "branch"))
    return made, used


NOP = 0x14B00000


def pairs(items, joins=()):
    """Yield (kind, distance, producer pc, consumer pc) along straight-line code."""
    live = {}
    for i, (pc, b) in enumerate(items):
        if b is None or pc in joins:
            live.clear()
        if b is None:
            continue
        made, used = uses(b)
        for resource, how in used:
            if resource in live:
                j, where, source = live[resource]
                if i - j <= WINDOW:
                    name = resource if isinstance(resource, str) else "reg"
                    yield (name, source, how), i - j, where, pc
        for resource, source in made:
            if resource not in (62, 63):
                live[resource] = i, pc, source
        # Control leaves here. A conditional branch may fall through.
        if b.branch is not None and b.branch >> 29 not in (1, 3, 5, 7):
            live.clear()


def survey(cms):
    """Minimum distance and an example for every kind."""
    joins = branch_targets(cms, BASE, BASE, CODE_END)
    best = {}
    for kind, distance, a, b in pairs(bundles(cms, BASE, BASE, CODE_END), joins):
        old = best.get(kind)
        if old is None or distance < old[0]:
            best[kind] = distance, a, b, 1
        elif distance == old[0]:
            best[kind] = *old[:3], old[3] + 1
    return best


def lint(code, base, best):
    """Violations in a hand-written fragment."""
    bad = []
    for kind, distance, a, b in pairs(bundles(code, base, base, base + len(code))):
        if kind not in best:
            bad.append((hex(a), hex(b), kind, distance, "never seen"))
        elif distance < best[kind][0]:
            bad.append((hex(a), hex(b), kind, distance, f"CMS uses {best[kind][0]}"))
    return bad


if __name__ == "__main__":
    import sys
    from pathlib import Path
    from cms_frontend import baseline
    from tm5_boot import Board
    for kind, (distance, a, b, count) in sorted(survey(Board(baseline(Path(sys.argv[1]))).cms).items()):
        print(f"{kind[0]:6} {kind[1]:8} -> {kind[2]:8} {distance} bundle(s), {count} times, first {a:x} -> {b:x}")
