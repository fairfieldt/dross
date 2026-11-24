#!/usr/bin/env python3
"""Host checks for the actual ELF boundary used by Mesa's GPU-only objects."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from gpu_namespace import object_output, objcopy_tool, read_map, rewrite_object, public_gl_symbols


HERE = Path(__file__).resolve().parent


class NamespaceTests(unittest.TestCase):
    def setUp(self):
        generated = Path(os.environ.get('DROSS_TEST_BUILD_ROOT', HERE.parent / 'target/gpu-namespace-tests'))
        generated.mkdir(parents=True, exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(dir=generated)
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.mapping = self.root / 'symbols.map'
        self.mapping.write_text('open dross_gpu_open\nread dross_gpu_read\nstat dross_gpu_stat\n')

    def test_map_rejects_ambiguous_or_unscoped_names(self):
        self.assertEqual(len(read_map(self.mapping)), 3)
        for content in ['', 'read other_read\n', 'read dross_gpu_read\nread dross_gpu_read2\n',
                        'read dross_gpu_read\nopen dross_gpu_read\n',
                        'read dross_gpu_read\ndross_gpu_read dross_gpu_next\n']:
            self.mapping.write_text(content)
            with self.assertRaises(ValueError):
                read_map(self.mapping)
        with self.assertRaises(ValueError):
            read_map(Path('relative.map'))

    def test_only_explicit_non_lto_objects_are_rewritten(self):
        self.assertEqual(object_output(['-c', 'x.c', '-o', 'x.o']), Path('x.o'))
        self.assertIsNone(object_output(['x.c', '-o', 'probe']))
        self.assertIsNone(object_output(['-c', '-E', 'x.c', '-o', 'x.i']))
        for args in [['-c', 'x.c'], ['-c', 'x.c', '-o', '-'],
                     ['-c', 'x.c', '-o', 'x.o', '-flto=thin'],
                     ['-c', 'x.c', '-o', 'x.o', '-emit-llvm']]:
            with self.assertRaises(ValueError):
                object_output(args)

    def test_bitcode_or_executable_cannot_enter_archive(self):
        tool = Path('/usr/bin/false')
        for content in [b'BC\xc0\xde' + b'\0' * 20,
                        b'\x7fELF\x02\x01' + b'\0' * 10 + b'\x02\0' + b'\0' * 2]:
            obj = self.root / 'bad.o'
            obj.write_bytes(content)
            with self.assertRaises(ValueError):
                rewrite_object(obj, self.mapping, tool)

    def test_actual_cxx_members_and_struct_tags_keep_their_abi(self):
        self.check_actual_boundary('x86_64')

    def test_actual_aarch64_cxx_members_and_struct_tags_keep_their_abi(self):
        self.check_actual_boundary('aarch64')

    def test_native_gl_definitions_references_and_lookup_strings(self):
        tool = objcopy_tool(os.environ.get('DROSS_TEST_OBJCOPY'))
        nm = tool.with_name('llvm-nm')
        sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
        linkers = list(sysroot.glob('lib/rustlib/*/bin/rust-lld'))
        self.assertEqual(len(linkers), 1)
        for arch in ['x86_64', 'aarch64', 'riscv64']:
            with self.subTest(arch=arch):
                definition = self.root / f'gl-definition-{arch}.cpp'
                definition.write_text('''
extern "C" {
int glClear(unsigned x) { return x + 1; }
__attribute__((weak)) int glGetError() { return 0; }
__attribute__((used, noinline)) static int glLocal(unsigned x) { return x + 3; }
}
struct API { int glClear(); };
int API::glClear() { return 4; }
''')
                reference = self.root / f'gl-reference-{arch}.cpp'
                reference.write_text('''
extern "C" {
int glClear(unsigned);
int glGetError();
__attribute__((section(".gl_lookup_test"))) char lookup_name[] = "glClear";
int (*lookup_function)(unsigned) = glClear;
int caller() { return lookup_function(7) + glGetError(); }
}
''')
                objects = []
                for source in [definition, reference]:
                    obj = source.with_suffix('.o')
                    subprocess.run([str(HERE / 'compiler.py'), '--cxx', '--dross-arch=' + arch,
                                    '--dross-gpu-namespace=' + str(self.mapping),
                                    '--dross-gpu-objcopy=' + str(tool),
                                    '-O0', '-c', str(source), '-o', str(obj)], check=True)
                    self.assertEqual(public_gl_symbols(obj), set())
                    objects.append(obj)
                linked = self.root / f'gl-linked-{arch}.o'
                subprocess.run([str(linkers[0]), '-flavor', 'gnu', '-r', *map(str, objects), '-o', str(linked)], check=True)
                symbols = subprocess.check_output([str(nm), '--format=posix', str(linked)], text=True)
                names = {line.split()[0]: line.split()[1] for line in symbols.splitlines() if line.strip()}
                self.assertEqual(names['dross_gpu_glClear'], 'T')
                self.assertEqual(names['dross_gpu_glGetError'], 'W')
                self.assertEqual(names['glLocal'], 't')
                self.assertEqual(names['_ZN3API7glClearEv'], 'T')
                self.assertNotIn('glClear', names)
                self.assertNotIn('glGetError', names)
                self.assertFalse(any(kind == 'U' for kind in names.values()), symbols)
                literal = self.root / f'lookup-{arch}.bin'
                subprocess.run([str(tool), '--dump-section=.gl_lookup_test=' + str(literal), str(linked)], check=True)
                self.assertEqual(literal.read_bytes(), b'glClear\0')

    def test_malformed_elf_symbol_tables_are_rejected(self):
        obj = self.root / 'truncated.o'
        obj.write_bytes(b'\x7fELF\x02\x01' + b'\0' * 10 + b'\x01\0' + b'\0' * 2)
        with self.assertRaises(ValueError):
            public_gl_symbols(obj)

    def check_actual_boundary(self, arch):
        # Use the production compiler, not a preprocessor or mocked objcopy.
        # Methods deliberately share names with OS calls; only unmangled global
        # calls should change, while all native runtime providers stay canonical.
        selected = os.environ.get('DROSS_TEST_OBJCOPY')
        tool = objcopy_tool(selected)
        nm = tool.with_name('llvm-nm')
        source = self.root / 'boundary.cpp'
        source.write_text('''
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>
#include <stdlib.h>
#include <errno.h>
#include <pthread.h>
#include <time.h>
struct Stream { int open(); long read(); };
int Stream::open() { return 17; }
long Stream::read() { return 23; }
extern "C" long boundary(Stream *s, struct stat *st, pthread_mutex_t *m) {
  char data[1]; struct timespec now;
  int fd = ::open("gpu-only", O_RDONLY);
  long n = ::read(fd, data, 1);
  ::stat("gpu-only", st);
  void *p = ::malloc(32);
  ::pthread_mutex_lock(m); ::pthread_mutex_unlock(m);
  ::clock_gettime(CLOCK_MONOTONIC, &now);
  ::free(p);
  return n + s->open() + s->read() + errno + now.tv_nsec;
}
''')
        obj = self.root / 'boundary.o'
        subprocess.run([str(HERE / 'compiler.py'), '--cxx', '--dross-arch=' + arch,
                        '--dross-gpu-namespace=' + str(self.mapping),
                        '--dross-gpu-objcopy=' + str(tool),
                        '-O0', '-c', str(source), '-o', str(obj)], check=True)
        symbols = subprocess.check_output([str(nm), '--format=posix', str(obj)], text=True)
        names = {line.split()[0] for line in symbols.splitlines() if line.strip()}
        for name in ['open', 'read', 'stat']:
            self.assertNotIn(name, names)
            self.assertIn('dross_gpu_' + name, names)
        for name in ['_ZN6Stream4openEv', '_ZN6Stream4readEv', 'malloc', 'free',
                     'pthread_mutex_lock', 'pthread_mutex_unlock', 'clock_gettime', '__errno_location']:
            self.assertIn(name, names)
        # A failed rename must not leave a successfully compiled but unscoped
        # object that a later archive collector could consume.
        with self.assertRaises(subprocess.CalledProcessError):
            rewrite_object(obj, self.mapping, Path('/usr/bin/false'))
        self.assertFalse(obj.exists())


if __name__ == '__main__':
    unittest.main()
