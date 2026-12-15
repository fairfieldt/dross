#!/usr/bin/env python3
"""Exercise the native-code door with small x86 programs in the CPU model."""

import os
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import cms_hook as hook
from cms_flash_inspect import NORMAL_START, envelope_at
import tm5_sony as sony
from tm5 import LOCAL, RAM, Stop
from tm5_boot import Board
from tm5_spacing import lint, survey

EVIDENCE = os.environ.get("VAIO_CMS_EVIDENCE")
EAX, ECX, EDX, EBX, ESP, EBP, ESI, EDI = range(8)


def mov(reg, value):
    """MOV r32, imm32 from 16-bit code."""
    return bytes((0x66, 0xB8 + reg)) + struct.pack("<I", value)


def door(op, **regs):
    names = {"eax": EAX, "edx": EDX, "ebx": EBX, "esi": ESI, "edi": EDI}
    return b"".join(mov(names[k], v) for k, v in regs.items()) + mov(ECX, op) + hook.OPCODE


def upload(code, base=hook.BUFFER):
    code += bytes(-len(code) % 64)
    out = b"".join(door(hook.POKE, edi=base + 4 * i, eax=w)
                   for i, (w,) in enumerate(struct.iter_unpack("<I", code)))
    return out + b"".join(door(hook.PUBLISH, edi=a) for a in range(base, base + len(code), 64))


END = door(0x55)      # An unknown operation number, so #UD.
# EAX = EBX + (EBX - 1) + ... + 1. EDX is the loop counter.
SUM = b"".join((
    hook.aa(hook.rr(0x138, 2, 3, 63), hook.ri(0x13B, 0, 63, 0)),
    hook.aa(hook.rr(0x100, 0, 0, 2)),
    hook.aa(hook.ri(0x173, 2, 2, 1)),
    hook.ab(hook.jump(hook.BUFFER + 8, 0xAA000000)),
    hook.RETURN))


@unittest.skipUnless(EVIDENCE, "VAIO_CMS_EVIDENCE is not set")
class TestHook(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.flash = sony.image(Path(EVIDENCE))
        cls.normal, cls.cms, _ = envelope_at(cls.flash, NORMAL_START, "normal")
        cls.hooked = hook.patch(cls.cms)

    def machine(self, code, hooked=True):
        board = Board(self.flash[:0x180000])
        if hooked:
            board.cms = board.code[0x8E000] = self.hooked
        bios = bytearray(self.flash[0x180000:])
        bios[0x7FFF0:0x7FFF5] = b"\xEA\x00\x80\x00\xF0"      # JMP F000:8000
        self.assertLess(len(code), 0x7000)
        bios[0x78000:0x78000 + len(code)] = code
        c = sony.reset_interpreter(board, bytes(bios), sony.install(board))
        sony.fill_return_stubs(c)
        sony.setup_allocator(c)
        sony.setup_optimizer(c)
        sony.setup_longrun(c)
        # The translator's stack. The same value seeds its startup calls in tm5_sony.
        c.regs[47] = c.saved[1][47] = 0x1CC360
        # The translator saves callee-saved registers before anything sets them.
        for i in range(25, 47):
            if i not in c.regs:
                c.regs[i] = c.saved[1][i] = 0x5A5A0000 + i
        # N B6B28 clears this one-shot flag whenever the interpreter resumes.
        c.csrs[LOCAL + 5, 0x55] = c.saved[3][LOCAL + 5, 0x55] = 0
        # These programs end before CMS restarts its arena, so map the buffer here.
        c.mem.map(RAM, hook.BUFFER, bytes(hook.BUFFER_END - hook.BUFFER))
        c.pool_end = hook.BUFFER_END
        return c

    def finish(self, code, hooked=True, budget=2000000):
        c = self.machine(code + END, hooked)
        c.run((hook.UD,), budget=budget)
        self.assertEqual(c.pc, hook.UD)
        return c

    def test_bounds(self):
        self.assertEqual(len(self.hooked), len(self.cms))
        touched = {i + hook.LOAD for i, (a, b) in enumerate(zip(self.cms, self.hooked)) if a != b}
        allowed = {at + i for at, old, _ in hook.patches() for i in range(len(old))}
        self.assertLessEqual(touched, allowed)
        with self.assertRaises(ValueError):
            hook.patch(self.hooked)

    def test_spacing(self):
        best = survey(self.cms)
        for code, base in ((hook.entry(), hook.ENTRY), (hook.call(), hook.CALL),
                           (hook.compiled_fault(), hook.COMPILED_FAULT), (SUM, hook.BUFFER)):
            self.assertEqual(lint(code, base, best), [])
        close = hook.aa(0x46803A03 | 7 << 2) + hook.ab(hook.LINK_BRANCH)
        self.assertEqual(len(lint(close, hook.CALL, best)), 1)

    def test_envelope(self):
        self.assertEqual(hook.words_not_sum(self.normal), 0x43CF0A63)
        flash = hook.hooked_flash(self.flash[:0x180000])
        self.assertEqual(envelope_at(flash, NORMAL_START, "hooked")[1], self.hooked)
        self.assertEqual(flash[:NORMAL_START], self.flash[:NORMAL_START])
        self.assertEqual(flash[0x140000:], self.flash[0x140000:0x180000])
        self.assertEqual(len(flash), 0x180000)

    def test_peek(self):
        c = self.finish(door(hook.PEEK, esi=0x8E000))
        self.assertEqual(c.read_reg(EAX), struct.unpack_from("<I", self.cms)[0])

    def test_upload_and_call(self):
        c = self.finish(upload(SUM) + door(hook.CALL_NATIVE, ebx=100, edi=hook.BUFFER))
        self.assertEqual((c.read_reg(EAX), c.read_reg(EDX)), (5050, 0))
        self.assertEqual(c.mem.read(RAM, hook.BUFFER, len(SUM)), SUM)

    def test_replace_code(self):
        first = hook.aa(hook.ri(0x13B, 0, 63, 11)) + hook.RETURN
        second = hook.aa(hook.ri(0x13B, 0, 63, 22)) + hook.RETURN
        run = door(hook.CALL_NATIVE, edi=hook.BUFFER)
        keep = b"\x66\x89\xC5"                                  # MOV EBP, EAX
        c = self.finish(upload(first) + run + keep + upload(second) + run)
        self.assertEqual((c.read_reg(EBP), c.read_reg(EAX)), (11, 22))

    def test_unpublished_code_stops(self):
        code = b"".join(door(hook.POKE, edi=hook.BUFFER + 4 * i, eax=w)
                        for i, (w,) in enumerate(struct.iter_unpack("<I", SUM)))
        c = self.machine(code + door(hook.CALL_NATIVE, ebx=1, edi=hook.BUFFER) + END)
        with self.assertRaises(Stop):
            c.run((hook.UD,), budget=2000000)
        self.assertEqual(c.pc, hook.BUFFER)

    def test_flags_and_registers_survive(self):
        for carry, expected in ((b"\xF9", 1), (b"\xF8", 0)):
            set_up = mov(EBX, 3) + mov(EBP, 4) + mov(ESP, 5) + mov(EDX, 6)
            read = mov(EBP, 0) + b"\x73\x06" + mov(EBP, 1)     # JNC over the second MOV
            c = self.finish(set_up + carry + door(hook.PEEK, esi=0x8E000) + read)
            self.assertEqual([c.read_reg(i) for i in (EBX, ESP, EDX, EBP)], [3, 5, 6, expected])

    def test_stock_cms_raises_ud(self):
        c = self.finish(b"", hooked=False)
        self.assertEqual(c.pcs[hook.ENTRY], 0)

    def test_user_mode_is_refused(self):
        c = self.machine(door(hook.PEEK, esi=0x8E000))
        c.run((hook.ENTRY,), budget=20000)
        c.csrs[0x460, 33] |= 3 << 30
        with self.assertRaises(Stop) as stop:
            c.run((hook.INTERPRET,), budget=10)
        self.assertEqual((stop.exception.reason, c.pc), ("guest-event", hook.ENTRY + 24))

    def test_hot_loop(self):
        # ADD EBP, EAX; DEC ESI; JNZ
        body = door(hook.CALL_NATIVE, ebx=10, edi=hook.BUFFER) + b"\x66\x01\xC5\x66\x4E"
        loop = body + b"\x75" + struct.pack("b", -len(body) - 2)
        c = self.finish(upload(SUM) + mov(EBP, 0) + mov(ESI, 200) + loop, budget=20000000)
        self.assertEqual((c.read_reg(EBP), c.read_reg(ESI)), (200 * 55, 0))
        self.assertEqual(c.pcs[hook.CALL], 200)

    def test_hot_loop_needs_the_fault_stub(self):
        stock = dict(hooked=bytearray(self.hooked))
        at = hook.RAISE_LITERAL - hook.LOAD
        stock["hooked"][at:at + 4] = struct.pack("<I", hook.RAISE)
        body = door(hook.PEEK, esi=0x8E000) + b"\x66\x4D"           # DEC EBP
        loop = body + b"\x75" + struct.pack("b", -len(body) - 2)
        saved, type(self).hooked = self.hooked, bytes(stock["hooked"])
        try:
            c = self.machine(mov(EBP, 200) + loop + END)
        finally:
            type(self).hooked = saved
        with self.assertRaises(Stop):
            c.run((hook.UD,), budget=2000000)
        self.assertGreater(c.pcs[hook.RAISE], 0)
        self.assertLess(c.pcs[hook.ENTRY], 40)

    def test_hot_address_still_raises_ud(self):
        # 200 good calls at one address, then a bad operation number at the same address.
        body = hook.OPCODE + b"\x66\x4D"                            # DEC EBP
        loop = body + b"\x75" + struct.pack("b", -len(body) - 2)
        again = mov(ECX, 0x55) + mov(EBP, 1)
        again += b"\xEB" + struct.pack("b", -len(again) - len(loop) - 2)
        c = self.machine(mov(ESI, 0x8E000) + mov(ECX, hook.PEEK) + mov(EBP, 200) + loop + again)
        c.run((hook.UD,), budget=5000000)
        self.assertEqual((c.pc, c.read_reg(8), c.pcs[hook.ENTRY]), (hook.UD, 0x8012, 201))
        self.assertGreater(c.pcs[hook.COMPILED_FAULT], 0)

    def test_all_four_cells(self):
        # Size prefixes select the other interpreter pages, as 32-bit code does.
        for prefix in (b"", b"\x66", b"\x67", b"\x66\x67"):
            body = prefix + hook.OPCODE + b"\x66\x01\xC5\x66\x4B"     # ADD EBP, EAX; DEC EBX
            loop = body + b"\x75" + struct.pack("b", -len(body) - 2)
            start = mov(ESI, 0x8E004) + mov(ECX, hook.PEEK) + mov(EBP, 0) + mov(EBX, 60)
            c = self.finish(start + loop)
            word, = struct.unpack_from("<I", self.cms, 4)
            self.assertEqual(c.read_reg(EBP), 60 * word & 0xFFFFFFFF, prefix)
            self.assertEqual(c.pcs[hook.ENTRY], 61, prefix)


if __name__ == "__main__":
    unittest.main()
