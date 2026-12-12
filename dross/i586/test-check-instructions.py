#!/usr/bin/env python3
"""Tests check-instructions.py: what it passes and refuses by an instruction's bytes, the test of the CPU it wants
before LDMXCSR and STMXCSR, and one C program compiled for a Pentium (all passed) and for Zig's default 32-bit x86, a
Pentium 4 (refused only where llvm-objdump's own reading shows a later instruction). The last needs Zig and Rust's
llvm-tools, as the builders have.

    python3 -B i586/test-check-instructions.py"""
import importlib.util
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('check_instructions', HERE / 'check-instructions.py')
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)

# Each a whole instruction of a Pentium.
PASSED = [
    '90', 'c3', '55', '89 e5', '8b 44 24 04', '8b 04 85 78 56 34 12', '8b 45 08', '66 b8 34 12', '67 8b 04',
    '2e 8b 04 24', 'f7 05 78 56 34 12 01 00 00 00', 'f6 c1 01', 'c7 05 78 56 34 12 01 00 00 00', 'c6 00 01',
    'c7 c0 01 00 00 00', '69 c0 78 56 34 12', 'e8 00 00 00 00', '0f 84 00 00 00 00', '74 fe', 'c8 10 00 01', 'cd 80',
    '65 ff 15 10 00 00 00', 'ff 24 85 78 56 34 12', '8f 00', '62 00', 'c4 00', 'c5 00', '0f a2', '0f 31', '0f 30',
    '0f 32', '0f c7 08', 'f0 0f c7 0c 24', '0f b6 c0', '0f bf 04 24', '0f af c1', '0f a4 c2 04', '0f ba e0 05',
    '0f bc c1', '0f bd c1', '0f c8', 'f0 0f b1 0a', '0f 20 c0', '0f 22 d8', '0f 01 10', '0f 01 e0', '0f 00 d8',
    '0f aa', '0f 06', '0f 09', '0f 94 c0', '0f a0', 'd9 e8', 'd9 c9', 'd9 fa', 'dc 0c 24', 'dd 5c 24 08', 'db 2c 24',
    'db 3c 24', 'df 2c 24', 'df e0', 'da e9', 'dd e1', 'de d9', 'db e3', 'd9 3c 24', 'd9 2c 24', '9b', 'f3 a5',
    'f2 ae',
    # The newer ones a Pentium runs as something older, and UD2 and UD1, which fault everywhere.
    'f3 90', 'f3 c3', 'f3 0f bc c1', '0f 0b', '0f b9 00', '0f b9 40 15',
]
# Each an instruction no Pentium has, and a word of the reason.
REFUSED = [
    ('0f 44 c1', '0F 44'), ('0f 4f 04 24', '0F 4F'), ('da c1', 'FCMOV'), ('db d9', 'FCMOV'), ('db e9', 'FUCOMI'),
    ('db f1', 'FCOMI'), ('df e9', 'FUCOMIP'), ('df f1', 'FCOMIP'), ('0f 1f 00', '0F 1F'),
    ('66 0f 1f 84 00 00 00 00 00', '0F 1F'), ('f3 0f 1e fb', '0F 1E'), ('0f 6f c1', '0F 6F'), ('0f 77', '0F 77'),
    ('0f 28 c1', '0F 28'), ('f2 0f 10 04 24', '0F 10'), ('66 0f ef c0', '0F EF'), ('f3 0f 7e 04 24', '0F 7E'),
    ('0f ae 00', '0F AE'), ('0f ae e8', '0F AE'), ('0f ae d0', '0F AE'), ('f3 0f ae 10', '0F AE'),
    ('66 0f ae 38', '0F AE'), ('0f 18 00', '0F 18'), ('0f 0d 08', '0F 0D'), ('0f 34', '0F 34'), ('0f 05', '0F 05'),
    ('0f 33', '0F 33'), ('0f 38 00 c1', '0F 38'), ('0f 3a 0f c1 04', '0F 3A'), ('f3 0f b8 c1', '0F B8'),
    ('f3 0f bd c1', 'LZCNT'), ('c5 f8 77', 'VEX'), ('c4 e2 79 18 c0', 'VEX'), ('62 f1 7c 48 28 c1', 'EVEX'),
    ('8f e9 78 e1 c1', 'XOP'), ('db 0c 24', 'FISTTP'), ('dd 0c 24', 'FISTTP'), ('df 0c 24', 'FISTTP'),
    ('0f c7 f0', '0F C7 /6'), ('0f c7 c8', '0F C7 /1'), ('0f 01 d0', '0F 01 D0'), ('0f 01 f9', '0F 01 F9'),
    ('c7 f8 00 00 00 00', 'XBEGIN'), ('c6 f8 01', 'XABORT'),
]
# musl's fenv on 32-bit x86: `testl $0x2000000, (%edx)`, and STMXCSR and LDMXCSR through the stack.
TEST, STMXCSR, LDMXCSR = 'f7 02 00 00 00 02', '0f ae 1c 24', '0f ae 14 24'
# What a Pentium lacks, as llvm-objdump names it: by the mnemonic, or by an MMX or SSE register among the operands.
LATER = re.compile(r'^(cmov\w+|fcmov\w+|fu?comp?i|nop[wl]|sysenter|sysexit|prefetch\w*|[lms]fence|endbr32|fisttp\w*'
                   r'|lzcnt\w*|popcnt\w*|movnti\w*|emms|fxsave|fxrstor)\s|%x?mm\d')
PROGRAM = r'''
#include <fenv.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
double scale(double a, double b) { return a < b ? a * 1.5 : b / 3.0; }
long long divide(long long a, long long b) { return a / b + a % b; }
int choose(int a, int b, int c) { return a > b ? b : c; }
float mean(const float *v, int n) { float s = 0; for (int i = 0; i < n; i++) s += v[i]; return s / n; }
int main(int argc, char **argv) {
    double x = atof(argv[argc - 1]);
    float values[8];
    char text[64];
    for (int i = 0; i < 8; i++) values[i] = (float)(x * i);
    memset(text, argc, sizeof text);
    fesetround(FE_TONEAREST);
    printf("%f %lld %d %f %ld %f %s\n", scale(x, 2.0), divide(1LL << 40, argc), choose(argc, 2, 3), sqrt(x),
           lrint(x), mean(values, 8), strerror(argc));
    return fetestexcept(FE_INEXACT) != 0;
}
'''


def code(text):
    return bytes.fromhex(text)


def walk(*texts, base=0x1000, symbol='f'):
    """The instructions `texts`, one after another from `base`, as check() gives them to judge()."""
    instructions = []
    for text in texts:
        instructions.append((base, code(text), text, symbol))
        base += len(code(text))
    return instructions


class Lacking(unittest.TestCase):
    def test_passes_a_pentiums_instructions(self):
        for text in PASSED:
            with self.subTest(text):
                self.assertIsNone(checker.lacking(code(text)))

    def test_refuses_what_came_after(self):
        for text, reason in REFUSED:
            with self.subTest(text):
                why = checker.lacking(code(text))
                self.assertIsNotNone(why)
                self.assertIsNot(why, checker.MXCSR)
                self.assertIn(reason, why)

    def test_mxcsr_is_left_to_the_walk(self):
        for text in (STMXCSR, LDMXCSR, '0f ae 5d fc', '0f ae 15 78 56 34 12', '3e 0f ae 14 24'):
            with self.subTest(text):
                self.assertIs(checker.lacking(code(text)), checker.MXCSR)


class Judge(unittest.TestCase):
    GUARDED = ['52', STMXCSR, '5a', '52', LDMXCSR, '5a']
    LENGTH = len(code(' '.join(GUARDED)))

    def places(self, *texts, **more):
        return [(place, reason) for place, _, reason in checker.judge(walk(*texts, **more))]

    def test_mxcsr_passes_under_the_test_of_the_sse_bit(self):
        # As musl has it: the `jz` lands just past what it guards, and a return follows.
        self.assertEqual(self.places(TEST, f'74 {self.LENGTH:02x}', *self.GUARDED, '31 c0', 'c3'), [])
        self.assertEqual(self.places(TEST, f'0f 84 {self.LENGTH:02x} 00 00 00', *self.GUARDED, 'c3'), [])
        # A test of memory through another register and a displacement.
        self.assertEqual(self.places('f7 83 10 00 00 00 00 00 00 02', f'74 {self.LENGTH:02x}', *self.GUARDED), [])

    def test_mxcsr_is_refused_anywhere_else(self):
        length = f'{self.LENGTH:02x}'
        for name, texts in [
                ('no test', ['52', STMXCSR, '5a', 'c3']),
                ('another bit', ['f7 02 00 00 80 00', f'74 {length}', *self.GUARDED]),
                ('a register, not memory', ['f7 c2 00 00 00 02', f'74 {length}', *self.GUARDED]),
                ('jnz', [TEST, f'75 {length}', *self.GUARDED]),
                ('an instruction between the test and the jump', [TEST, '90', f'74 {length}', *self.GUARDED]),
                ('past where the jump lands', [TEST, '74 01', '90', STMXCSR]),
                ('after a return', [TEST, '74 05', 'c3', STMXCSR]),
                ('a jump back', [TEST, '74 f0', STMXCSR])]:
            with self.subTest(name):
                found = self.places(*texts)
                self.assertTrue(found)
                self.assertEqual({reason for _, reason in found}, {checker.MXCSR})

    def test_the_walk_starts_again_at_a_symbol_or_a_gap(self):
        guard = walk(TEST, '74 10', symbol='first')
        for name, after in [('another symbol', walk(STMXCSR, base=guard[-1][0] + 2, symbol='second')),
                            ('a gap', walk(STMXCSR, base=guard[-1][0] + 4, symbol='first'))]:
            with self.subTest(name):
                self.assertEqual([reason for _, _, reason in checker.judge(guard + after)], [checker.MXCSR])

    def test_mmx_passes_in_an_mmx_module_alone(self):
        # desktop/core/src/pixels.rs's loops: MOVQ, the shifts by an immediate, PADDUSB, PMADDWD, PACKSSDW, EMMS.
        loop = ['0f 6f 06', '0f 71 d0 03', '0f dc c7', '0f f5 c6', '0f 72 f0 0b', '0f 72 e0 10', '0f 6b c1',
                '0f 7f 07', '0f 77']
        for symbol in ('_ZN13oscar_desktop6pixels3mmx7convert17h0123456789abcdefE',
                       '_RNvNtNtCs1234_13oscar_desktop6pixels3mmx4fill', 'oscar_desktop::pixels::mmx::copy'):
            with self.subTest(symbol):
                self.assertEqual(self.places(*loop, symbol=symbol), [])
        for symbol in ('_ZN13oscar_desktop6pixels7convert17h0123456789abcdefE', '_ZN3foo8from_mmx4copyE',
                       '_ZN3foo4mmxs4copyE', 'mmx'):
            with self.subTest(symbol):
                self.assertEqual(len(self.places(*loop, symbol=symbol)), len(loop))

    def test_mmx_modules_get_no_sse(self):
        mmx = '_ZN13oscar_desktop6pixels3mmx4fill17h0123456789abcdefE'
        for text in ('66 0f ef c0', 'f3 0f 7e 04 24', '0f 70 c1 00', '0f e7 07', '0f d4 c1', '0f f6 c1', '0f e0 c1',
                     '0f 73 d8 04', '66 0f 73 f8 04', '0f 72 c8 04', '0f 71 10 04', '0f 28 c1', '0f 44 c1', 'db e9'):
            with self.subTest(text):
                self.assertEqual(len(self.places(text, symbol=mmx)), 1)

    def test_names_the_place_and_the_instruction(self):
        found = checker.judge(walk('55', '0f 44 c1', symbol='choose'))
        self.assertEqual(found, [('1001 in choose', '0f 44 c1', 'opcode 0F 44')])


class Compiled(unittest.TestCase):
    """The same program for a Pentium and for a Pentium 4, read by the checker and by llvm-objdump's mnemonics."""

    @classmethod
    def setUpClass(cls):
        sysroot = subprocess.run(['rustc', '--print', 'sysroot'], capture_output=True, text=True).stdout.strip()
        if not shutil.which('zig') or not sysroot or not any(Path(sysroot).glob('lib/rustlib/*/bin/llvm-objdump')):
            raise unittest.SkipTest('needs zig and llvm-objdump (rustup component add llvm-tools)')
        cls.tool = checker.objdump()
        cls.folder = tempfile.TemporaryDirectory()
        source = Path(cls.folder.name, 'program.c')
        source.write_text(PROGRAM)
        cls.programs = {}
        for cpu in ('pentium', 'pentium4'):
            program = Path(cls.folder.name, cpu)
            subprocess.run(['zig', 'cc', '-target', 'x86-linux-musl', f'-mcpu={cpu}', '-O2', '-static', source, '-o',
                            program, '-lm'], check=True)
            cls.programs[cpu] = program

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def listing(self, cpu):
        """llvm-objdump's text of each instruction in the program: its mnemonic and operands."""
        listing = subprocess.run([self.tool, '-d', self.programs[cpu]], check=True, capture_output=True, text=True)
        return [line.partition('\t')[2] for line in listing.stdout.splitlines() if re.match(r'^\s*[0-9a-f]+:\s', line)]

    def test_the_pentium_build_passes_with_musls_guarded_mxcsr(self):
        found, count = checker.check(self.programs['pentium'], self.tool)
        self.assertEqual(found, [])
        self.assertGreater(count, 5000)
        listing = self.listing('pentium')
        self.assertTrue(any(text.startswith('stmxcsr') for text in listing))
        self.assertEqual([text for text in listing if LATER.search(text)], [])
        run = subprocess.run([sys.executable, '-B', HERE / 'check-instructions.py', self.programs['pentium']],
                             capture_output=True, text=True)
        self.assertEqual(run.returncode, 0)
        self.assertIn(', 0 a Pentium lacks', run.stdout)

    def test_the_pentium_4_build_is_refused_where_llvm_objdump_shows_why(self):
        found, count = checker.check(self.programs['pentium4'], self.tool)
        self.assertGreater(count, 5000)
        self.assertGreater(len(found), 10)
        for place, instruction, reason in found:
            self.assertRegex(instruction, LATER, f'{place}: {reason}')
        self.assertEqual(len(found), sum(1 for text in self.listing('pentium4') if LATER.search(text)))
        run = subprocess.run([sys.executable, '-B', HERE / 'check-instructions.py', self.programs['pentium4']],
                             capture_output=True, text=True)
        self.assertEqual(run.returncode, 1)


if __name__ == '__main__':
    unittest.main()
