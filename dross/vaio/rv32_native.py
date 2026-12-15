#!/usr/bin/env python3
"""An RV32I interpreter in TM5800 native code, for the CMS hook's upload buffer.

Fetch, decode, dispatch, execution, memory checks and retirement all run as
native bundles. rv32_frontend.py is the reference for results and traps.

Each guest instruction is one native transaction. Its register, memory and PC
stores commit together, and everything needed to continue is in the hart block.
If an event rolls native code back, CMS runs the x86 hook instruction again and
the interpreter carries on from the last retired guest instruction.

x86 ABI: ECX = 3, EDI = entry, EBX = hart block. EAX returns why it stopped, and
the other registers are unchanged. A slice limit bounds the time between x86
instruction boundaries, where interrupts are taken.
"""

from __future__ import annotations

import struct

from tm5_asm import EQ, GE, HS, LO, LT, NE, ZERO, Asm

INTERPRET = 0x109A50            # cms_hook.INTERPRET

# Hart block, all 32-bit words.
REGS, PC, RETIRED, CAUSE, VALUE = 0, 128, 132, 136, 140
MEMORY, SIZE, SLICE = 144, 148, 152
BLOCK = 192

# RISC-V exception codes, plus one for an exhausted slice.
(FETCH_MISALIGNED, FETCH_ACCESS, ILLEGAL, BREAK, LOAD_MISALIGNED, LOAD_ACCESS,
 STORE_MISALIGNED, STORE_ACCESS) = range(8)
ECALL = 11
SLICE_DONE = 0x100
REASONS = {FETCH_MISALIGNED: "instruction-misaligned", FETCH_ACCESS: "instruction-access",
           ILLEGAL: "illegal-instruction", BREAK: "ebreak", ECALL: "ecall",
           LOAD_MISALIGNED: "load-misaligned", LOAD_ACCESS: "load-access",
           STORE_MISALIGNED: "store-misaligned", STORE_ACCESS: "store-access"}

# CMS interpreter handlers treat these as scratch. r47 is its stack.
EAX, EBX = 0, 3
pc, left, hart, ram, size, table, word = range(34, 41)
a, b, v, t, u, next_pc = range(41, 47)
rd, bad, count, off = 58, 59, 60, 61


class Interpreter:
    def __init__(self, base, slack=0):
        self.asm = Asm(base, slack)
        self.handlers = ["illegal"] * 256
        self.build()
        self.asm.table("table", self.handlers)
        self.image = self.asm.assemble()
        self.code = self.image[:self.asm.code_size]
        self.entry = self.asm.symbols["entry"]

    def handler(self, name, opcode, functs=range(8)):
        self.asm.label(name)
        for f in functs:
            self.handlers[f << 5 | opcode >> 2] = name

    # The end of every handler. Inline, because a shared tail costs more bundles.

    def retire(self, value=None):
        """Retire and start the next instruction. The last store commits everything."""
        s = self.asm
        if value is not None:
            s.store(rd, value)
            s.store(hart, ZERO)                 # x0, which rd may have named.
        s.addi(count, count, 1)
        s.addi(t, hart, PC - 4)                 # 124 is the largest short immediate.
        s.addi(t, t, 4)
        s.store(t, next_pc)
        s.addi(u, hart, RETIRED)
        s.store(u, count)
        s.commit()
        s.mov(pc, next_pc)
        self.fetch()

    def trap(self, cause, value):
        """PC stays at the faulting instruction."""
        s = self.asm
        if value != v:
            s.mov(v, value)
        s.li(t, cause)
        s.jump("stop")

    def fetch(self):
        """Budget and bounds checks, then fetch, decode and jump to the handler."""
        s = self.asm
        s.cmpi(left, 0)
        s.branch(EQ, "slice_done")
        s.cmp(pc, size)
        s.branch(HS, "fetch_fault")
        s.addi(left, left, -1)
        s.add(t, ram, pc)
        s.load(word, t)
        # Opcode bits 6:2 and funct3 select one of 256 handlers.
        s.andi(u, word, 0x7C)
        s.srli(off, word, 5)
        s.andi(off, off, 0x380)
        s.or_(u, u, off)
        s.add(u, u, table)
        s.load(u, u)
        s.andi(off, word, 3)
        s.cmpi(off, 3)
        s.select(EQ, u, u, bad)                 # Not a 32-bit encoding.
        s.set_link(u)
        s.srli(a, word, 13)
        s.andi(a, a, 0x7C)
        s.add(a, a, hart)
        s.load(a, a)
        s.srli(b, word, 18)
        s.andi(b, b, 0x7C)
        s.add(b, b, hart)
        s.load(b, b)
        s.srli(rd, word, 5)
        s.andi(rd, rd, 0x7C)
        s.add(rd, rd, hart)
        s.addi(next_pc, pc, 4)
        s.jump_link()

    def build(self):
        s = self.asm
        s.label("entry")
        s.mov(hart, EBX)
        for reg, offset in ((pc, PC), (ram, MEMORY), (size, SIZE), (left, SLICE), (count, RETIRED)):
            s.addi(reg, hart, offset)
            s.load(reg, reg)
        s.li(table, "table")
        s.li(bad, "illegal")
        s.andi(t, pc, 3)
        s.cmpi(t, 0)
        s.branch(NE, "pc_misaligned")
        self.fetch()
        self.integer()
        self.control()
        self.memory()
        self.exits()

    # RV32I

    def integer(self):
        s = self.asm
        self.handler("lui", 0x37)
        s.andi(v, word, 0xFFFFF000)
        self.retire(v)
        self.handler("auipc", 0x17)
        s.andi(v, word, 0xFFFFF000)
        s.add(v, v, pc)
        self.retire(v)

        simple = {0: s.add, 4: s.xor, 6: s.or_, 7: s.and_}
        for f, name in {0: "addi", 4: "xori", 6: "ori", 7: "andi"}.items():
            self.handler(name, 0x13, [f])
            s.srai(b, word, 20)
            simple[f](v, a, b)
            self.retire(v)
        for opcode in (0x13, 0x33):
            for f, cc in ((2, LT), (3, LO)):
                name = {2: "slt", 3: "sltu"}[f] + ("i" if opcode == 0x13 else "")
                self.handler(name, opcode, [f])
                if opcode == 0x13:
                    s.srai(b, word, 20)
                else:
                    self.high_bits_zero()
                s.cmp(a, b)
                s.li(v, 1)
                s.selecti(cc, v, v, 0)
                self.retire(v)
        for f, name in {4: "xor", 6: "or", 7: "and"}.items():
            self.handler(name, 0x33, [f])
            self.high_bits_zero()
            simple[f](v, a, b)
            self.retire(v)
        self.handler("add", 0x33, [0])
        self.high_bits_alternate("sub")
        s.add(v, a, b)
        self.retire(v)
        s.label("sub")
        s.sub(v, a, b)
        self.retire(v)

        for opcode, suffix in ((0x13, "i"), (0x33, "")):
            def amount():
                if opcode == 0x13:
                    s.srli(b, word, 20)
                s.andi(b, b, 31)

            self.handler("sll" + suffix, opcode, [1])
            self.high_bits_zero()
            amount()
            s.sll(v, a, b)
            self.retire(v)
            self.handler("srl" + suffix, opcode, [5])
            amount()
            self.high_bits_alternate("sra" + suffix)
            s.srl(v, a, b)
            self.retire(v)
            s.label("sra" + suffix)
            s.sra(v, a, b)
            self.retire(v)

    def high_bits_zero(self):
        s = self.asm
        s.srli(t, word, 25)
        s.cmpi(t, 0)
        s.branch(NE, "illegal")

    def high_bits_alternate(self, name):
        """Fall through for 0000000. Branch to name for 0100000, else illegal."""
        s = self.asm
        s.srli(t, word, 25)
        s.cmpi(t, 32)
        s.branch(EQ, name)
        s.cmpi(t, 0)
        s.branch(NE, "illegal")

    def control(self):
        s = self.asm
        self.handler("jal", 0x6F)
        s.srai(v, word, 11)
        s.andi(v, v, 0xFFF00000)
        s.andi(t, word, 0xFF000)
        s.or_(v, v, t)
        s.srli(t, word, 9)
        s.andi(t, t, 0x800)
        s.srli(u, word, 20)
        s.andi(u, u, 0x7FE)
        s.or_(t, t, u)
        s.or_(v, v, t)
        s.add(v, v, pc)
        self.link_and_go()
        self.handler("jalr", 0x67, [0])
        s.srai(v, word, 20)
        s.add(v, v, a)
        s.andi(v, v, -2)
        self.link_and_go()

        for f, (name, cc) in {0: ("beq", EQ), 1: ("bne", NE), 4: ("blt", LT), 5: ("bge", GE),
                              6: ("bltu", LO), 7: ("bgeu", HS)}.items():
            self.handler(name, 0x63, [f])
            s.cmp(a, b)
            s.branch(cc, "taken")
            self.retire()
        s.label("taken")
        s.srai(v, word, 31)
        s.andi(v, v, 0xFFFFF000)
        s.slli(t, word, 4)
        s.andi(t, t, 0x800)
        s.srli(u, word, 20)
        s.andi(u, u, 0x7E0)
        s.or_(t, t, u)
        s.srli(u, word, 7)
        s.andi(u, u, 0x1E)
        s.or_(v, v, u)
        s.or_(v, v, t)
        s.add(next_pc, v, pc)
        s.andi(t, next_pc, 2)
        s.cmpi(t, 0)
        s.branch(NE, "target_misaligned")
        self.retire()

    def link_and_go(self):
        """Jump to v. rd is written only if the target is aligned."""
        s = self.asm
        s.mov(u, next_pc)
        s.mov(next_pc, v)
        s.andi(t, v, 2)
        s.cmpi(t, 0)
        s.branch(NE, "target_misaligned")
        s.mov(v, u)
        self.retire(v)

    def address(self, width, kind):
        """Check the guest address in v and leave its native address in t."""
        s = self.asm
        if width > 1:
            s.andi(t, v, width - 1)
            s.cmpi(t, 0)
            s.branch(NE, kind + "_misaligned")
        s.cmp(v, size)                          # Aligned, and size is a multiple of 4.
        s.branch(HS, kind + "_fault")
        s.add(t, ram, v)

    def memory(self):
        s = self.asm
        for f, (name, width) in {0: ("lb", 1), 1: ("lh", 2), 2: ("lw", 4),
                                 4: ("lbu", 1), 5: ("lhu", 2)}.items():
            self.handler(name, 0x03, [f])
            s.srai(v, word, 20)
            s.add(v, v, a)
            self.address(width, "load")
            s.load(v, t, width)
            if name in ("lb", "lh"):
                s.slli(v, v, 32 - 8 * width)
                s.srai(v, v, 32 - 8 * width)
            self.retire(v)
        for f, (name, width) in {0: ("sb", 1), 1: ("sh", 2), 2: ("sw", 4)}.items():
            self.handler(name, 0x23, [f])
            s.srai(v, word, 20)
            s.andi(v, v, -32)
            s.srli(t, word, 7)
            s.andi(t, t, 31)
            s.or_(v, v, t)
            s.add(v, v, a)
            self.address(width, "store")
            s.store(t, b, width)
            self.retire()
        self.handler("fence", 0x0F, [0])        # One hart, in order.
        self.retire()

    def exits(self):
        s = self.asm
        self.handler("system", 0x73, [0])
        s.cmpi(word, 0x73)
        s.branch(EQ, "ecall")
        s.cmpi(word, 0x100073)
        s.branch(NE, "illegal")
        self.trap(BREAK, ZERO)
        for name, cause, value in (
                ("ecall", ECALL, ZERO), ("illegal", ILLEGAL, word),
                ("slice_done", SLICE_DONE, ZERO), ("pc_misaligned", FETCH_MISALIGNED, pc),
                ("fetch_fault", FETCH_ACCESS, pc), ("target_misaligned", FETCH_MISALIGNED, next_pc),
                ("load_misaligned", LOAD_MISALIGNED, v), ("load_fault", LOAD_ACCESS, v),
                ("store_misaligned", STORE_MISALIGNED, v), ("store_fault", STORE_ACCESS, v)):
            s.label(name)
            self.trap(cause, value)
        s.label("stop")
        s.addi(u, hart, CAUSE)
        s.store(u, t)
        s.addi(u, hart, VALUE)
        s.store(u, v)
        s.mov(EAX, t)
        s.jump(INTERPRET)


def block(regs, pc_value, memory, length, limit):
    """Initial hart block."""
    if length & 3 or regs[0]:
        raise ValueError("memory size must be a multiple of 4 and x0 must be zero")
    return struct.pack("<32I", *regs) + struct.pack(
        "<7I", pc_value, 0, 0, 0, memory, length, limit).ljust(BLOCK - 128, b"\0")
