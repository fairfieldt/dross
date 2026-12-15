"""A small scheduling assembler for TM5800 native code.

Operations are written in program order. Each region between labels is list
scheduled into bundles. The slot and spacing rules come from what the captured
CMS does (tm5_spacing.py), because the instruction set has no public manual:

* register shifts and selects only in ALU1, long literals only in ALU0
* one memory operation per bundle, kept in program order
* four-word bundles on 16-byte addresses
* a result reaches an ALU one bundle later, an address or stored value two
  later, and a branch through the link register five after the link write
"""

from __future__ import annotations

from dataclasses import dataclass, field
import struct

NOP = 0x14B00000
LSU_NOP = 0x03B00600
MASK = 0xFFFFFFFF
ZERO, SINK = 63, 62
EQ, NE, LO, HS, LS, HI, LT, GE, LE, GT = 4, 5, 2, 3, 6, 7, 12, 13, 14, 15
LATENCY = {"alu": 1, "select": 1, "flags": 1, "store": 2, "address": 2, "link": 5}
REWRITE = 2          # Distance between two writes of one register.
SETTLED = 2          # A result must be ready for any use in the next region.


class AsmError(ValueError):
    pass


def rr(op, d, a, b):
    return op << 20 | d << 14 | a << 8 | b << 2 | 3


def ri(op, d, a, n):
    return op << 20 | d << 14 | a << 8 | n & 255


@dataclass
class Op:
    slot: str                                   # alu, alu1, literal, lsu, branch, commit
    atom: int = 0
    reads: tuple = ()                           # (resource, how)
    writes: tuple = ()
    literal: object = None                      # An integer or a label.
    target: object = None                       # A label or a native address.
    plain: bool = False                         # CMS never puts it beside a branch or literal.
    last: bool = False                          # Control never falls through.
    at: int = field(default=-1, compare=False)


@dataclass
class Slots:
    alu0: Op | None = None
    alu1: Op | None = None
    lsu: Op | None = None
    branch: Op | None = None
    commit: bool = False

    def take(self, op):
        ops = [x for x in (self.alu0, self.alu1, self.lsu, self.branch, op) if x]
        if any(x.plain for x in ops) and any(x.slot in ("literal", "branch") for x in ops):
            return False
        if op.slot == "commit":
            self.commit = True
        elif op.slot == "lsu":
            if self.lsu:
                return False
            self.lsu = op
        elif op.slot == "branch":
            if self.branch or self.alu0 and self.alu0.slot == "literal":
                return False
            self.branch = op
        elif op.slot == "literal":
            if self.branch:
                return False
            if self.alu0:                       # Move a flexible operation over.
                if self.alu0.slot != "alu" or self.alu1:
                    return False
                self.alu1 = self.alu0
            self.alu0 = op
        elif op.slot == "alu1":
            if self.alu1:
                if self.alu1.slot != "alu" or self.alu0:
                    return False
                self.alu0 = self.alu1
            self.alu1 = op
        elif not self.alu1:
            self.alu1 = op
        elif not self.alu0:
            self.alu0 = op
        else:
            return False
        return True

    def words(self, resolve):
        """Use the shortest form that holds the bundle."""
        if self.branch and not self.lsu and not self.alu0 and self.alu1 and self.alu1.slot == "alu":
            self.alu0, self.alu1 = self.alu1, None
        sign = int(self.commit) << 31
        a0 = self.alu0.atom if self.alu0 else NOP
        a1 = self.alu1.atom if self.alu1 else NOP
        wide = self.alu0 and self.alu0.slot == "literal"
        first = resolve(self.alu0.literal) if wide else None
        if self.branch:
            first = resolve(self.branch)
        if not self.lsu and not (self.alu1 and (self.branch or wide)):
            if self.branch:
                return first, a0 | 0x60000000 | sign
            return first if wide else a1, a0 | 0x40000000 | sign
        if self.lsu and not self.alu0 and not self.branch:
            return a1, self.lsu.atom | 0x20000000 | sign
        lsu = (self.lsu.atom if self.lsu else LSU_NOP) | sign
        if self.branch:
            return first, a0 | 0x80000000, a1, lsu
        return first if wide else NOP, a0, a1, lsu


class Asm:
    def __init__(self, base, slack=0):
        if base & 63:
            raise AsmError("base must start a code line")
        self.base, self.slack = base, slack
        self.regions = [(None, [])]
        self.symbols = {}
        self.tables = []

    # Program text

    def label(self, name):
        if name in [n for n, _ in self.regions]:
            raise AsmError(f"duplicate label {name}")
        self.regions.append((name, []))

    def table(self, name, labels):
        """Addresses of labels, placed on a code line after the code."""
        self.tables.append((name, list(labels)))

    def emit(self, slot, atom=0, reads=(), writes=(), **more):
        clean = tuple((r, how) for r, how in reads if r not in (ZERO, SINK))
        self.regions[-1][1].append(
            Op(slot, atom, clean, tuple(w for w in writes if w not in (ZERO, SINK)), **more))

    def _alu(self, op, d, a, b, slot="alu", flags=False):
        self.emit(slot, rr(op, d, a, b), ((a, "alu"), (b, "alu")), (d,) + (("flags",) if flags else ()))

    def add(self, d, a, b): self._alu(0x100, d, a, b)
    def sub(self, d, a, b): self._alu(0x130, d, a, b)
    def and_(self, d, a, b): self._alu(0x120, d, a, b)
    def or_(self, d, a, b): self._alu(0x138, d, a, b)
    def xor(self, d, a, b): self._alu(0x118, d, a, b)
    def mov(self, d, a): self._alu(0x138, d, a, ZERO)
    def sll(self, d, a, b): self._alu(0x090, d, a, b, "alu1")
    def srl(self, d, a, b): self._alu(0x098, d, a, b, "alu1")
    def sra(self, d, a, b): self._alu(0x088, d, a, b, "alu1")
    def cmp(self, a, b): self._alu(0x170, SINK, a, b, flags=True)

    def _imm(self, op, d, a, n, slot="alu", flags=False):
        self.emit(slot, ri(op, d, a, n), ((a, "alu"),), (d,) + (("flags",) if flags else ()))

    def slli(self, d, a, n): self._imm(0x093, d, a, n, "alu1")
    def srli(self, d, a, n): self._imm(0x09B, d, a, n, "alu1")
    def srai(self, d, a, n): self._imm(0x08B, d, a, n, "alu1")

    def _either(self, short, long, d, a, n, flags=False):
        """An 8-bit signed immediate, or a 32-bit literal."""
        if isinstance(n, int) and (-128 <= n < 128):
            self._imm(short, d, a, n, flags=flags)
        else:
            self.emit("literal", ri(long, d, a, 0), ((a, "alu"),),
                      (d,) + (("flags",) if flags else ()), literal=n)

    def addi(self, d, a, n): self._either(0x103, 0x183, d, a, n)
    def andi(self, d, a, n): self._either(0x123, 0x1A3, d, a, n)
    def ori(self, d, a, n): self._either(0x13B, 0x1BB, d, a, n)
    def cmpi(self, a, n): self._either(0x173, 0x1F3, SINK, a, n, flags=True)
    def li(self, d, n): self.ori(d, ZERO, n)

    def select(self, cc, d, a, b):
        """d = a if cc else b. CMS has the register form for these conditions."""
        op = {LO: 0x198, EQ: 0x1A8, LS: 0x1B8}[cc]
        self.emit("alu1", rr(op, d, a, b), ((a, "alu"), (b, "alu"), ("flags", "select")), (d,))

    def selecti(self, cc, d, a, n):
        op = {LO: 0x19B, EQ: 0x1AB, LT: 0x1EB, LE: 0x1FB}[cc]
        self.emit("alu1", ri(op, d, a, n), ((a, "alu"), ("flags", "select")), (d,), plain=True)

    def load(self, d, address, size=4):
        self.emit("lsu", 0x05000400 | d << 14 | address << 2 | {1: 1, 2: 2, 4: 3}[size],
                  ((address, "address"),), (d,))

    def store(self, address, value, size=4):
        self.emit("lsu", 0x04430000 | value << 8 | address << 2 | {1: 1, 2: 2, 4: 3}[size],
                  ((address, "address"), (value, "store")), plain=True)

    def commit(self):
        """Commit every earlier store, with the last of them if possible."""
        self.emit("commit")

    def set_link(self, a):
        self.emit("alu1", 0x46803A03 | a << 2, ((a, "alu"),), ("link",))

    def jump_link(self):
        self.emit("branch", reads=(("link", "link"),), target="link", last=True)

    def jump(self, target):
        self.emit("branch", 0x80000000, target=target, last=True)

    def branch(self, cc, target):
        self.emit("branch", 0xA0000000 | cc << 25, (("flags", "flags"),), target=target)

    # Scheduling

    def latency(self, how):
        return LATENCY[how] + self.slack

    def edges(self, ops):
        """For each operation, the (earlier operation, distance) pairs."""
        out = []
        for i, op in enumerate(ops):
            need = {}

            def after(j, distance):
                need[j] = max(need.get(j, 0), distance)

            for j in range(i):
                old = ops[j]
                for resource, how in op.reads:
                    if resource in old.writes:
                        after(j, self.latency(how))
                for resource in op.writes:
                    if resource in old.writes:
                        after(j, 1 if resource == "flags" else REWRITE)
                    if any(resource == r for r, _ in old.reads):
                        after(j, 0)             # A bundle reads before it writes.
                if op.slot == old.slot == "lsu":
                    after(j, 1)
                if op.slot == "commit" and old.slot == "lsu":
                    after(j, 0)
                if old.slot == "commit" and op.slot in ("lsu", "commit"):
                    after(j, 1)
                if old.slot == "branch":
                    after(j, 1)
                if op.slot == "branch":
                    after(j, 0)
                    # The next region may use any result at once.
                    if any(isinstance(w, int) for w in old.writes):
                        after(j, SETTLED + self.slack - 1)
            out.append(need)
        return out

    def schedule(self, ops, last_region):
        if not ops:
            return []
        edges = self.edges(ops)
        height = [0] * len(ops)
        for i in range(len(ops) - 1, -1, -1):
            for j, distance in edges[i].items():
                height[j] = max(height[j], height[i] + distance)
        bundles, waiting, cycle = [], set(range(len(ops))), 0
        while waiting:
            slots = Slots()
            progress = True
            while progress:                     # Zero distances open up within a bundle.
                progress = False
                ready = [i for i in waiting if all(
                    ops[j].at >= 0 and ops[j].at + d <= cycle for j, d in edges[i].items())]
                for i in sorted(ready, key=lambda i: (-height[i], i)):
                    if slots.take(ops[i]):
                        ops[i].at = cycle
                        waiting.remove(i)
                        progress = True
            bundles.append(slots)
            cycle += 1
            if cycle > 1000:
                raise AsmError("unschedulable region")
        if not ops[-1].last and not last_region:
            # Falling through needs the same settling as a branch.
            end = max((op.at + SETTLED + self.slack for op in ops
                       if any(isinstance(w, int) for w in op.writes)), default=0)
            bundles += [Slots() for _ in range(end - len(bundles))]
        return bundles

    def assemble(self):
        """Return the code. Labels are then in self.symbols."""
        plan = [(name, self.schedule(ops, i == len(self.regions) - 1))
                for i, (name, ops) in enumerate(self.regions)]
        pc, placed = self.base, []
        for name, bundles in plan:
            start = None
            for slots in bundles:
                size = 4 * len(slots.words(lambda _: 0))
                if size == 16 and pc & 8:
                    placed.append((pc, Slots()))
                    pc += 8
                if start is None:
                    start = pc
                placed.append((pc, slots))
                pc += size
            if name is not None:
                self.symbols[name] = pc if start is None else start
        for name, labels in self.tables:
            pc = self.symbols[name] = pc + 63 & ~63
            pc += 4 * len(labels)

        def resolve(item):
            if isinstance(item, Op):
                if item.target == "link":
                    return 0
                target = self.symbols.get(item.target, item.target)
                if not isinstance(target, int) or target & 7:
                    raise AsmError(f"bad branch target {item.target}")
                return item.atom | target >> 3
            value = self.symbols.get(item, item)
            if not isinstance(value, int):
                raise AsmError(f"unknown label {item}")
            return value & MASK

        code = bytearray()
        for at, slots in placed:
            if at != self.base + len(code):
                raise AsmError("layout changed")
            code += struct.pack(f"<{len(slots.words(resolve))}I", *slots.words(resolve))
        self.code_size = len(code)
        for name, labels in self.tables:
            code = code.ljust(self.symbols[name] - self.base, b"\0")
            code += struct.pack(f"<{len(labels)}I", *(self.symbols[label] for label in labels))
        return bytes(code)
