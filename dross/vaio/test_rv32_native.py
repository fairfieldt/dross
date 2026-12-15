#!/usr/bin/env python3
"""Compare the native RV32I interpreter with the reference, in the CPU model."""

import os
from pathlib import Path
import random
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import cms_hook as hook
import rv32_native as native
from rv32_frontend import MASK, Reference, State, decode, step
import test_cms_hook
from test_cms_hook import EAX, EBP, EBX, ECX, EDI, END, ESI, mov
from test_tm5_rv32 import b, i, j, r, s
from tm5 import PUBLISHED, RAM
from tm5_spacing import bundles, form_keys, forms, lint, survey

EVIDENCE = os.environ.get("VAIO_CMS_EVIDENCE")
LLVM = os.environ.get("LLVM_BIN", "/opt/homebrew/opt/llvm/bin")
BLOCK = 0xEF8000
MEMORY = 0xEF9000
SIZE = 0x6000
BIG = 1 << 30


def lui(d, value):
    return 0x37 | d << 7 | value & 0xFFFFF000


def words(*items):
    return struct.pack(f"<{len(items)}I", *items)


def compiled():
    """The C guest as a flat image, or None without an RV32 compiler."""
    clang = Path(LLVM) / "clang"
    lld = shutil.which("ld.lld") or next(
        (str(p) for p in sorted(Path("/opt/homebrew/opt").glob("lld*/bin/ld.lld"))), None)
    if not clang.exists() or not lld:
        return None
    source = Path(__file__).with_name("rv32_guest.c")
    with tempfile.TemporaryDirectory() as tmp:
        obj, elf, flat, script = (Path(tmp) / n for n in ("g.o", "g.elf", "g.bin", "g.ld"))
        script.write_text("ENTRY(start) SECTIONS { . = 0; .text : { *(.text.entry) *(.text .text.*) } }")
        subprocess.run([clang, "--target=riscv32-unknown-elf", "-march=rv32i", "-mabi=ilp32", "-O2",
                        "-ffreestanding", "-fno-builtin", "-c", source, "-o", obj], check=True)
        subprocess.run([lld, "-T", script, obj, "-o", elf], check=True)
        subprocess.run([Path(LLVM) / "llvm-objcopy", "-O", "binary", elf, flat], check=True)
        return flat.read_bytes()


@unittest.skipUnless(EVIDENCE, "VAIO_CMS_EVIDENCE is not set")
class TestNative(unittest.TestCase):
    slack = 0

    @classmethod
    def setUpClass(cls):
        cls.door = test_cms_hook.TestHook("test_peek")
        test_cms_hook.TestHook.setUpClass()
        cls.code = native.Interpreter(hook.BUFFER, cls.slack)
        cls.guest = compiled()
        # x86: call the interpreter for ever.
        cls.direct = cls.door.machine(mov(ECX, hook.CALL_NATIVE) + mov(EBX, BLOCK) + mov(EDI, cls.code.entry)
                                      + mov(ESI, 0x22222222) + mov(EBP, 0x33333333) + hook.OPCODE + b"\xEB\xFC")
        cls.load(cls.direct, cls.code.image)
        for at in range(0, len(cls.code.image), 8):
            key = PUBLISHED, hook.BUFFER + at
            value, = struct.unpack_from("<Q", cls.code.image.ljust(at + 8, b"\0"), at)
            cls.direct.csrs[key] = cls.direct.saved[3][key] = value

    @staticmethod
    def load(c, data, at=hook.BUFFER):
        region, offset = c.mem.locate(RAM, at, len(data))
        region[offset:offset + len(data)] = data

    def place(self, c, state, limit=BIG):
        self.load(c, native.block(state.regs, state.pc, MEMORY, len(state.ram), limit), BLOCK)
        self.load(c, bytes(state.ram), MEMORY)

    def read(self, c, length):
        cells = struct.unpack("<36I", c.mem.read(RAM, BLOCK, 144))
        state = State(bytearray(c.mem.read(RAM, MEMORY, length)), cells[32], list(cells[:32]), cells[33])
        return state, cells[34], cells[35]

    def call(self, c, budget=100000, disturb=None, path=None):
        """One pass of the x86 loop, from its hook instruction to the next one."""
        c.run((hook.CALL,), budget=100000)
        at, native_code = c.read_reg(8), False
        while not (native_code and c.pc == native.INTERPRET):
            native_code = hook.BUFFER <= c.pc < hook.BUFFER_END
            if native_code and disturb and disturb():
                c.rollback()
                self.assertEqual(c.read_reg(8), at)
                c.pc = hook.RESUME              # CMS interprets the hook instruction again.
                continue
            if native_code and path is not None:
                pair = c.csrs[PUBLISHED, c.pc], c.csrs.get((PUBLISHED, c.pc + 8), 0)
                path.append(next(bundles(struct.pack("<2Q", *pair), c.pc, c.pc, c.pc + 16)))
            budget -= 1
            self.assertGreater(budget, 0)
            c.step()
        self.assertEqual([c.read_reg(n) for n in (ECX, EBX, EBP, ESI, EDI)],
                         [hook.CALL_NATIVE, BLOCK, 0x33333333, 0x22222222, self.code.entry])
        c.run((hook.CALL,), budget=100000)      # CMS commits when it resumes.
        return c.read_reg(EAX)

    def expect(self, state, limit=BIG):
        """Run the reference to its first trap or the slice limit."""
        for _ in range(limit):
            result = step(state, Reference())
            if result.trap:
                return result.trap
        return None

    def compare(self, state, limit=BIG, **more):
        self.place(self.direct, state, limit)
        reason = self.call(self.direct, **more)
        got, cause, value = self.read(self.direct, len(state.ram))
        trap = self.expect(state, limit)
        self.assertEqual(cause, reason)
        self.assertEqual((native.REASONS.get(reason), value) if trap else reason,
                         trap or native.SLICE_DONE)
        self.assertEqual(got, state)
        return trap

    def one(self, word, a, v, at=8, size=128):
        state = State(bytearray(words(*[0x100073] * (size // 4))), at)
        state.ram[at:at + 4] = words(word)
        state.ram[64:72] = bytes.fromhex("efcdab8967452381")
        state.regs = [0] + [0x01010101 * n for n in range(1, 32)]
        state.regs[1], state.regs[2] = a, v
        with self.subTest(word=hex(word), a=hex(a), v=hex(v)):
            return self.compare(state, 1)

    def test_every_operation(self):
        base = [r(f) for f in range(8)] + [r(0, 32), r(5, 32)]
        base += [i(31 if f in (1, 5) else -29, f) for f in range(8)]
        base += [i(0x400 | 5, 5), j(16), i(-4, opcode=0x67), 0x800001B7,
                 0x80000197, 0xFF0000F, 0x73, 0x100073]
        base += [b(f, o) for f in (0, 1, 4, 5, 6, 7) for o in (-8, 12, 2)]
        base += [i(o, f, 3) for f in (0, 1, 2, 4, 5) for o in (-4, 3)]
        base += [s(f, o) for f in (0, 1, 2) for o in (-4, 3)]
        self.assertEqual(len({decode(w).name for w in base}), 40)
        rand = random.Random(5800)
        for w in base:
            for a, v in ((68, 0), (0, 31), (MASK, 0x80000000), (0x80000000, MASK), (68, 68), (71, 5)):
                self.one(w, a, v)
            for _ in range(6):
                self.one(w, rand.getrandbits(32), rand.getrandbits(32))
            for _ in range(4):
                self.one(w, rand.randrange(60, 132), rand.getrandbits(32))

    def test_every_handler_cell(self):
        """All opcodes and funct3 values, legal or not, with both funct7 forms and others."""
        for opcode in range(0, 128):
            for f in range(8):
                for high in ((0, 32, 1) if opcode in (0x13, 0x33) else (0,)):
                    self.one(high << 25 | 2 << 20 | 1 << 15 | f << 12 | 3 << 7 | opcode, 68, 0x12345678)
        for w in (0, MASK, 0x10500073, 0x30200073, 0x00100F73, 0x00000F73, 0x02208033):
            self.one(w, 68, 1)

    def test_registers_and_immediates(self):
        rand = random.Random(32)
        for n in range(32):                     # Every field value, x0 included.
            for w in (0x33 | n << 7 | 1 << 15 | 2 << 20, 0x33 | 3 << 7 | n << 15 | 2 << 20,
                      0x33 | 3 << 7 | 1 << 15 | n << 20, 0x03 | 2 << 12 | n << 7 | 1 << 15,
                      0x6F | n << 7 | 8 << 20, 0x67 | n << 7 | n << 15, lui(n, 0xABCDE000)):
                self.one(w, 64, 12)
        for bit in range(1, 13):
            self.one(b(0, -(1 << bit) if bit == 12 else 1 << bit), 5, 5)
        for bit in range(1, 21):
            self.one(j(-(1 << bit) if bit == 20 else 1 << bit), 5, 5)
        for bit in range(12):
            self.one(i(1 << bit), 5, 5)
            self.one(s(0, 1 << bit), 68 - (1 << bit) & MASK, rand.getrandbits(32))

    def test_memory_bounds(self):
        for f, size in ((0, 1), (1, 2), (2, 4)):
            for at in range(120, 133):
                self.one(i(0, f, 3), at, 7)
                self.one(s(f, 0), at, 0xA1B2C3D4)
            for at in (MASK, 0x80000000, MASK - 3):
                self.one(i(0, f, 3), at, 7)
                self.one(s(f, 0), at, 7)

    def test_program_counter(self):
        state = State(bytearray(words(*[0x13] * 4)), 0)
        self.assertEqual(self.compare(state), ("instruction-access", 16))
        for pc in (2, 16, 0xFFFFFFFC, 0x80000001):
            self.compare(State(bytearray(words(*[0x13] * 4)), pc))

    def test_self_modifying_code(self):
        """Nothing is cached, so a store to the next instruction takes effect."""
        ram = bytearray(words(i(64, 2, 3, 2), s(2, 12), 0x13, 0x13, 0x100073)).ljust(128, b"\0")
        ram[64:68] = words(i(99, d=5))
        state = State(ram)
        self.compare(state)
        self.assertEqual(state.regs[5], 99)

    def test_random_programs(self):
        rand = random.Random(1843)
        for _ in range(40):
            code = []
            for _ in range(60):
                d, x, y = (rand.randrange(8) for _ in range(3))
                f = rand.randrange(8)
                pick = rand.randrange(8)
                shape = x << 15 | f << 12 | d << 7
                if pick < 3:
                    code.append(0x33 | shape | y << 20 | (f in (0, 5) and rand.randrange(2)) << 30)
                elif pick < 5:
                    imm = rand.randrange(32) if f in (1, 5) else rand.getrandbits(12)
                    code.append(0x13 | shape | imm << 20 | (f == 5 and rand.randrange(2)) << 30)
                elif pick == 5:
                    at = 512 + 4 * rand.randrange(64)
                    code.append(0x03 | rand.choice((0, 1, 2, 4, 5)) << 12 | d << 7 | at << 20)
                elif pick == 6:
                    at = 512 + 4 * rand.randrange(64)
                    code.append(0x23 | rand.randrange(3) << 12 | y << 20 | (at & 31) << 7 | (at >> 5) << 25)
                else:
                    code.append(b(rand.choice((0, 1, 4, 5, 6, 7)), 4 * rand.randrange(1, 5)) & ~(31 << 15 | 31 << 20)
                                | x << 15 | y << 20)
            state = State(bytearray(words(*code, *[0x100073] * 5)).ljust(1024, b"\0"))
            state.ram[512:768] = rand.randbytes(256)
            state.regs = [0] + [rand.getrandbits(32) for _ in range(31)]
            self.compare(state)

    def test_slices_resume(self):
        code = words(i(0, d=3) & ~(31 << 15), i(1, d=3) & ~(31 << 15) | 3 << 15, 0xFFDFF06F)
        for limit in (0, 1, 2, 7):
            state = State(bytearray(code).ljust(64, b"\0"))
            self.compare(state, limit)
            self.assertEqual(state.retired, limit)

    def test_rollback_anywhere(self):
        """Lose uncommitted work at random points and enter again."""
        rand = random.Random(11)
        ram = bytearray(words(
            lui(0, 0), i(0, d=4) & ~(31 << 15), i(40, d=1) & ~(31 << 15),
            # loop: x4 += x1; mem[256 + x1] = x4; x1 -= 1; bnez x1
            0x33 | 4 << 7 | 4 << 15 | 1 << 20, 0x23 | 1 << 15 | 4 << 20 | 256 >> 5 << 25,
            i(-1, d=1), b(1, -12) & ~(31 << 20), 0x100073)).ljust(512, b"\0")
        losses = 0

        def disturb():
            nonlocal losses
            hit = rand.random() < 0.02
            losses += hit
            return hit

        state = State(ram)
        self.compare(state, disturb=disturb)
        self.assertEqual(state.regs[4], 820)
        self.assertGreater(losses, 50)

    def test_compiled_program(self):
        if self.guest is None:
            self.skipTest("no RV32 compiler")
        state = State(bytearray(self.guest).ljust(0x2000, b"\0"))
        state.regs[10] = 2026
        c = self.direct
        before = c.steps
        self.assertEqual(self.compare(state, budget=2000000), ("ebreak", 0))
        spent = c.steps - before
        self.assertGreater(state.retired, 10000)
        self.assertNotEqual(state.regs[10], 0)
        print(f"\nslack {self.slack}: {state.retired} instructions, {spent} bundles, "
              f"{spent / state.retired:.1f} each")

    def test_from_x86(self):
        """x86 code uploads everything through the hook, then calls until the guest stops."""
        if self.guest is None:
            self.skipTest("no RV32 compiler")
        state = State(bytearray(self.guest).ljust(0x2000, b"\0"))
        state.regs[10] = 7
        guest = self.guest + bytes(-len(self.guest) % 4)
        parts = ((self.code.image, hook.BUFFER), (guest, MEMORY),
                 (native.block(state.regs, 0, MEMORY, len(state.ram), 1000), BLOCK))
        rom, code = b"", mov(EAX, 0)

        def back(body, jcc):
            return body + bytes((jcc,)) + struct.pack("b", -len(body) - 2)

        for data, at in parts:
            # MOV EAX, CS:[SI]; hook; ADD SI, 4; ADD EDI, 4; DEC EBP; JNZ
            code += mov(ESI, 0x9000 + len(rom)) + mov(EDI, at) + mov(EBP, len(data) // 4) + mov(ECX, hook.POKE)
            code += back(b"\x2E\x66\x8B\x04" + hook.OPCODE + b"\x83\xC6\x04\x66\x83\xC7\x04\x66\x4D", 0x75)
            rom += data
        # hook; ADD EDI, 64; DEC EBP; JNZ
        code += mov(EDI, hook.BUFFER) + mov(EBP, -(-len(self.code.image) // 64)) + mov(ECX, hook.PUBLISH)
        code += back(hook.OPCODE + b"\x66\x83\xC7\x40\x66\x4D", 0x75)
        # INC EBP; hook; CMP EAX, SLICE_DONE; JE
        code += mov(EDI, self.code.entry) + mov(EBX, BLOCK) + mov(ECX, hook.CALL_NATIVE) + mov(EBP, 0)
        code += back(b"\x66\x45" + hook.OPCODE + b"\x66\x3D" + struct.pack("<I", native.SLICE_DONE), 0x74)
        c = self.door.machine((code + END).ljust(0x1000, b"\xF4") + rom)   # rom is at F000:9000
        c.run((hook.UD,), budget=5000000)
        self.assertEqual(c.pc, hook.UD)
        self.assertEqual(self.expect(state), ("ebreak", 0))
        got, cause, _ = self.read(c, len(state.ram))
        self.assertEqual((got, cause, c.read_reg(EAX)), (state, native.BREAK, native.BREAK))
        self.assertEqual(c.read_reg(EBP), state.retired // 1000 + 1)
        self.assertGreater(c.pcs[hook.COMPILED_FAULT], 0)       # The x86 loops got hot.

    def test_spacing_and_forms(self):
        cms = self.door.cms
        best, known = survey(cms), forms(cms)
        code = self.code.code
        self.assertEqual(lint(code, hook.BUFFER, best), [])
        used = {key for _, x in bundles(code, hook.BUFFER, hook.BUFFER, hook.BUFFER + len(code))
                for key in form_keys(x)}
        # Beside two ALU operations CMS stores bytes and words, but no halves.
        self.assertLessEqual(used - known, {("literal4", "lsu", 0x44, 2, 12, False)})

    def test_spacing_across_jumps(self):
        """The same rules along the path that runs, jumps and loops included."""
        best = survey(self.door.cms)
        state = State(bytearray(words(
            r(0, d=6), i(4, 2, 3), s(1, 4), b(0, 8), 0x13, j(8), 0x13, i(44, opcode=0x67) & ~(31 << 15),
            0x13, 0x13, 0x13, lui(5, 0x1000), r(5, 32), i(5, 5), i(3, 2), 0x100073)).ljust(256, b"\0"))
        state.regs[1:3] = [124, 124]
        path = []
        self.assertEqual(self.compare(state, path=path), ("ebreak", 0))
        self.assertGreater(len(path), 200)
        self.assertEqual(lint(path, hook.BUFFER, best), [])


class TestNativeSlack(TestNative):
    """One extra bundle of distance everywhere, for a cautious first hardware run."""
    slack = 1


if __name__ == "__main__":
    unittest.main()
