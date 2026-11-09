#!/usr/bin/env python3
"""Link real native ELF fixtures and check the kernel loader's page boundaries."""
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('user.ld')
TARGETS = [('aarch64-none-elf', 'aarch64elf', 183),
           ('riscv64-none-elf', 'elf64lriscv', 243),
           ('x86_64-none-elf', 'elf_x86_64', 62)]


def rust_tool(name):
    found = shutil.which(name) or (shutil.which('ld.lld') if name == 'rust-lld' else None)
    if found:
        return found
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    candidates = list((sysroot / 'lib/rustlib').glob('*/bin/' + name))
    if len(candidates) != 1:
        raise RuntimeError('add ' + name + ' to PATH')
    return str(candidates[0])


def segments(data):
    offset = struct.unpack_from('<Q', data, 32)[0]
    size, count = struct.unpack_from('<HH', data, 54)
    return [struct.unpack_from('<IIQQQQQQ', data, offset + i * size)
            for i in range(count) if struct.unpack_from('<I', data, offset + i * size)[0] == 1]


class UserLinkerTests(unittest.TestCase):
    def test_load_segments_own_pages_with_empty_data_and_constructors(self):
        with tempfile.TemporaryDirectory() as temporary:
            work = Path(temporary)
            for target, emulation, machine in TARGETS:
                for data_present, constructors in [(False, False), (False, True), (True, True)]:
                    with self.subTest(target=target, data=data_present, constructors=constructors):
                        source = ('define void @_start() { ret void }\n'
                                  '@ro = constant i8 1, section ".rodata", align 1\n'
                                  '@bss = global [32 x i8] zeroinitializer, section ".bss", align 8\n')
                        if data_present:
                            source += '@data = global i64 42, section ".data", align 8\n'
                        if constructors:
                            source += '@ctor = global ptr @_start, section ".init_array.100", align 8\n'
                        (work / 'fixture.ll').write_text(source)
                        compiled = subprocess.run([rust_tool('llc'), '-mtriple=' + target, '-filetype=obj',
                                                   str(work / 'fixture.ll'), '-o', str(work / 'fixture.o')],
                                                  capture_output=True, text=True)
                        self.assertEqual(compiled.returncode, 0, compiled.stderr)
                        linked = subprocess.run([rust_tool('rust-lld'), '-flavor', 'gnu', '-m', emulation,
                                                 '-zmax-page-size=4096', '-T', str(SCRIPT),
                                                 str(work / 'fixture.o'), '-o', str(work / 'fixture')],
                                                capture_output=True, text=True)
                        self.assertEqual(linked.returncode, 0, linked.stderr)
                        elf = (work / 'fixture').read_bytes()
                        self.assertEqual(int.from_bytes(elf[18:20], 'little'), machine)
                        previous_end = 0
                        for _, flags, offset, address, _, files, memory, align in segments(elf):
                            if not memory:
                                continue
                            start, end = address & ~4095, (address + memory + 4095) & ~4095
                            self.assertGreaterEqual(start, previous_end,
                                'PT_LOAD pages overlap; native process::prepare rejects this ELF')
                            self.assertLessEqual(files, memory)
                            self.assertFalse(flags & 1 and flags & 2)
                            previous_end = end


if __name__ == '__main__':
    unittest.main()
