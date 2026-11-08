"""Inert tool-package safety/closure tests; no downloads or target execution."""
import hashlib
import io
import json
from unittest.mock import patch
import struct
import tarfile
import tempfile
from pathlib import Path
import unittest
import fetch_tools as tools
import ram_tools


def elf(machine=243, kind=2):
    data = bytearray(64)
    data[:6] = b'\x7fELF\x02\x01'
    struct.pack_into('<HH', data, 16, kind, machine)
    if kind in (2, 3):
        data.extend(bytes(56))
        struct.pack_into('<Q', data, 24, 0x400040)
        struct.pack_into('<Q', data, 32, 64)
        struct.pack_into('<HH', data, 54, 56, 1)
        struct.pack_into('<IIQQQQQQ', data, 64, 1, 5, 0, 0x400000, 0, len(data), len(data), 4096)
    return bytes(data)


def manifest():
    names = ['usr/libexec/gcc/riscv64-alpine-linux-musl/15.2.0/cc1',
             'usr/lib/gcc/riscv64-alpine-linux-musl/15.2.0/libgcc.a',
             'usr/include/stdio.h', 'usr/lib/libc.a',
             'usr/local/lib/rustlib/riscv64gc-unknown-linux-musl/lib/libstd.rlib',
             'usr/local/lib/rustlib/src/rust/library/core/src/lib.rs']
    data = {'files': {name: {'bytes': 1} for name in names}}
    data['files'].update({path: {'elf': tools.elf_record(elf(), path)} for path in tools.COMMANDS.values()})
    return data


class PackageTests(unittest.TestCase):
    def test_ram_loader_alias_is_retained_and_soname_alone_rejected(self):
        files = {path: {} for path in ram_tools.COMMANDS.values()}
        files['usr/bin/ld'] = {'elf': {'needed': ['libctf.so.0']}}
        files['usr/lib/libctf.so.0.0.0'] = {'elf': {'needed': [], 'soname': 'libctf.so.0'}}
        with self.assertRaisesRegex(ValueError, 'dependency filename'):
            ram_tools.selected_runtime(files)
        files['usr/lib/libctf.so.0'] = {'type': 'link', 'target': 'libctf.so.0.0.0'}
        selected = ram_tools.selected_runtime(files)
        self.assertIn('usr/lib/libctf.so.0', selected)
        self.assertIn('usr/lib/libctf.so.0.0.0', selected)

    def test_ram_retains_non_elf_rust_linker_script(self):
        files = {path: {} for path in ram_tools.COMMANDS.values()}
        files['usr/lib/libgcc_s.so'] = {'bytes': 127}
        self.assertIn('usr/lib/libgcc_s.so', ram_tools.selected_runtime(files))

    def test_linux_elf_classes_and_wrong_arch(self):
        for kind in (1, 2, 3):
            self.assertEqual(tools.elf_record(elf(kind=kind), 'fixture')['machine'], 243)
        for machine in (62, 183):
            with self.assertRaisesRegex(ValueError, 'RV64'):
                tools.elf_record(elf(machine), 'fixture')
        with self.assertRaises(ValueError):
            tools.elf_record(b'\x7fELF', 'truncated')

    def test_truncated_program_headers(self):
        data = bytearray(elf())
        struct.pack_into('<Q', data, 32, 128)
        struct.pack_into('<HH', data, 54, 56, 1)
        with self.assertRaisesRegex(ValueError, 'program headers'):
            tools.elf_record(bytes(data), 'fixture')

    def test_ar_checks_object_architecture(self):
        def archive(member):
            header = b'a.o/            ' + b'0           ' + b'0     ' + b'0     ' + b'644     ' + str(len(member)).encode().ljust(10) + b'`\n'
            self.assertEqual(len(header), 60)
            return b'!<arch>\n' + header + member
        self.assertEqual(tools.archive_elf_count(archive(elf(kind=1)), 'good.a'), 1)
        with self.assertRaisesRegex(ValueError, 'RV64'):
            tools.archive_elf_count(archive(elf(62, 1)), 'wrong.a')
        with self.assertRaises(ValueError):
            tools.archive_elf_count(archive(elf())[:-1], 'short.a')

    def test_link_to_actual_directory_and_missing_subtree(self):
        data = manifest()
        data['files']['usr/riscv64-alpine-linux-musl'] = {'type': 'link', 'target': 'lib/gcc/riscv64-alpine-linux-musl'}
        tools.validate_manifest(data)
        del data['files']['usr/lib/gcc/riscv64-alpine-linux-musl/15.2.0/libgcc.a']
        with self.assertRaisesRegex(ValueError, 'dangling'):
            tools.validate_manifest(data)

    def test_link_cycle_escape_and_runtime_exception(self):
        for links in [dict(a='b', b='a'), dict(a='../outside')]:
            data = manifest()
            data['files'].update({n: {'type': 'link', 'target': v} for n, v in links.items()})
            with self.assertRaises(ValueError):
                tools.validate_manifest(data)
        data = manifest()
        data['files']['usr/lib/libc.so'] = {'type': 'link', 'target': '/lib/ld-musl-riscv64.so.1'}
        tools.validate_manifest(data)
        data['files']['usr/lib/libc.so']['target'] = '../../lib/ld-musl-riscv64.so.1'
        with self.assertRaisesRegex(ValueError, 'dangling'):
            tools.validate_manifest(data)
        data['files']['usr/lib/libc.so']['target'] = tools.normalize_link('usr/lib/libc.so', '../../lib/ld-musl-riscv64.so.1')
        self.assertEqual(data['files']['usr/lib/libc.so']['target'], '/lib/ld-musl-riscv64.so.1')
        tools.validate_manifest(data)

    def test_missing_needed_and_missing_sysroot(self):
        data = manifest()
        data['files']['usr/bin/cc1'] = {'elf': {'needed': ['missing.so'], 'soname': None}}
        with self.assertRaisesRegex(ValueError, 'missing tool shared'):
            tools.validate_manifest(data)
        data = manifest()
        del data['files']['usr/include/stdio.h']
        with self.assertRaisesRegex(ValueError, 'compiler/sysroot'):
            tools.validate_manifest(data)

    def test_command_entry_and_runtime_alias_guards(self):
        data = manifest()
        data['files']['usr/local/bin/rustc']['elf']['entry_in_executable_load'] = False
        with self.assertRaisesRegex(ValueError, 'executable ELF entry'):
            tools.validate_manifest(data)
        with tempfile.TemporaryDirectory() as d:
            identity = {'architecture': 'riscv64', 'lock_sha256': '0' * 64, 'archive': {}}
            with tarfile.open(Path(d) / 'root.tar', 'w') as archive:
                loader = elf(kind=3)
                info = tarfile.TarInfo('lib/ld-musl-riscv64.so.1')
                info.size = len(loader)
                archive.addfile(info, io.BytesIO(loader))
                with self.assertRaisesRegex(ValueError, 'loader alias'):
                    tools.configure_root(archive, identity, loader)

    def test_rust_rpath_closure_does_not_require_global_library_path(self):
        files = {
            'usr/local/bin/cargo': {'elf': {'needed': ['libgcc_s.so.1', 'libc.so'],
                                           'rpath': ['$ORIGIN/../lib'], 'soname': None}},
            'usr/lib/libgcc_s.so.1': {'elf': {'needed': [], 'rpath': [], 'soname': 'libgcc_s.so.1'}}}
        self.assertEqual(tools.rust_rpath_aliases(files),
                         {'usr/local/lib/libgcc_s.so.1': '../../lib/libgcc_s.so.1'})
        files['usr/local/bin/cargo']['elf']['rpath'] = ['/unexamined']
        with self.assertRaisesRegex(ValueError, 'unsupported Rust RPATH'):
            tools.rust_rpath_aliases(files)

    def test_pinned_component_package_end_to_end(self):
        # Exercise the real archive merger/final rename with a nonempty RPATH
        # alias map, not only helper predicates. No downloaded binary is run.
        def dynamic(needed=(), soname=None, rpath=None):
            data = bytearray(512)
            data[:6] = b'\x7fELF\x02\x01'
            struct.pack_into('<HH', data, 16, 3, 243)
            struct.pack_into('<QQ', data, 24, 0x400040, 64)
            struct.pack_into('<HH', data, 54, 56, 2)
            struct.pack_into('<IIQQQQQQ', data, 64, 1, 5, 0, 0x400000, 0, 512, 512, 4096)
            strings = bytearray(b'\0')
            entries = []
            for typ, value in [(1, n) for n in needed] + ([(14, soname)] if soname else []) + ([(29, rpath)] if rpath else []):
                entries.append((typ, len(strings)))
                strings.extend(value.encode() + b'\0')
            entries += [(5, 0x400140), (10, len(strings)), (0, 0)]
            struct.pack_into('<IIQQQQQQ', data, 120, 2, 6, 192, 0x4000c0, 0, len(entries) * 16, len(entries) * 16, 8)
            for index, entry in enumerate(entries):
                struct.pack_into('<qQ', data, 192 + index * 16, *entry)
            data[320:320 + len(strings)] = strings
            return bytes(data)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            cache = root / 'cache'
            cache.mkdir()
            rust_files = {'rustc': {'bin/rustc': dynamic(['libgcc_s.so.1'], rpath='$ORIGIN/../lib'), 'bin/rustdoc': elf()},
                          'cargo': {'bin/cargo': elf()}, 'rust-analyzer': {'bin/rust-analyzer': elf()},
                          'rust-std': {'lib/rustlib/riscv64gc-unknown-linux-musl/lib/libstd.rlib': b'test'},
                          'rust-src': {'lib/rustlib/src/rust/library/core/src/lib.rs': b'test'}}
            entries = []
            def archive(filename, files):
                path = cache / filename
                with tarfile.open(path, 'w:xz' if filename.endswith('.xz') else 'w:gz') as output:
                    for name, data in files.items():
                        info = tarfile.TarInfo(name)
                        info.mode, info.size = 0o755, len(data)
                        output.addfile(info, io.BytesIO(data))
                return {'filename': filename, 'bytes': path.stat().st_size,
                        'sha256': tools.file_sha256(path)}
            for component, files in rust_files.items():
                base = component + '-test'
                inner = {'rust-std': 'rust-std-riscv64gc-unknown-linux-musl',
                         'rust-analyzer': 'rust-analyzer-preview'}.get(component, component)
                files = {base + '/' + inner + '/' + name: data for name, data in files.items()}
                files[base + '/' + inner + '/manifest.in'] = component.encode()
                entries.append(dict(archive(base + '.tar.xz', files), component=component))
            files = {path: elf() for path in set(tools.COMMANDS.values()) if not path.startswith('usr/local/')}
            files.update({'usr/libexec/gcc/riscv64-alpine-linux-musl/15.2.0/cc1': elf(),
                          'usr/lib/gcc/riscv64-alpine-linux-musl/15.2.0/libgcc.a': b'test',
                          'usr/lib/libc.a': b'test', 'usr/include/stdio.h': b'test',
                          'usr/lib/libgcc_s.so.1': dynamic(soname='libgcc_s.so.1')})
            apk = dict(archive('compiler.apk', files), name='compiler')
            lock = root / 'lock.json'
            lock.write_text(json.dumps({'architecture': 'riscv64', 'rust': entries, 'alpine': [apk]}))
            with patch.object(tools, 'LOCK', lock):
                target, record = tools.pack(root / 'out', cache)
            self.assertTrue(target.is_file())
            self.assertFalse(target.with_suffix('.partial').exists())
            self.assertEqual(record['archive']['sha256'], tools.file_sha256(target))
            with tarfile.open(target) as output:
                self.assertEqual(output.getmember('tools/usr/local/lib/libgcc_s.so.1').linkname,
                                 '../../lib/libgcc_s.so.1')
                self.assertNotIn('tools/usr/local/manifest.in', output.getnames())

    def test_cache_hash_rejection(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / 'cached.apk').write_bytes(b'changed')
            entry = {'filename': 'cached.apk', 'bytes': 7, 'sha256': '0' * 64}
            with self.assertRaisesRegex(ValueError, 'checksum'):
                tools.fetch_file(entry, root)

    def test_command_links_do_not_replace_runtime_libraries(self):
        self.assertTrue(all(p.startswith('usr/local/bin/') for p in tools.root_links()))
        for name in tools.COMMANDS:
            script = tools.wrapper(name).decode()
            if name in ('rustc', 'rustdoc', 'cargo', 'rust-analyzer', 'make'):
                self.assertIn('unset LD_LIBRARY_PATH', script)
            else:
                self.assertIn('LD_LIBRARY_PATH=/disk/tools/usr/lib', script)
            self.assertIn('TMPDIR=/disk/.tmp-tools', script)
            self.assertIn('CARGO_HOME=/disk/.cargo', script)
            self.assertIn('unset LD_PRELOAD', script)
        self.assertIn('--sysroot=/disk/tools', tools.wrapper('cc').decode())

    def test_root_loader_identity_and_command_collision(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'root.tar'
            data = elf(kind=3)
            def base(archive, name='lib/ld-musl-riscv64.so.1'):
                entry = tarfile.TarInfo(name)
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
                if name == 'lib/ld-musl-riscv64.so.1':
                    for alias in ['lib/libc.so', 'lib/libc.musl-riscv64.so.1']:
                        info = tarfile.TarInfo(alias)
                        info.type, info.linkname = tarfile.SYMTYPE, '/lib/ld-musl-riscv64.so.1'
                        archive.addfile(info)
            identity = {'architecture': 'riscv64', 'lock_sha256': '0' * 64, 'archive': {'sha256': '1' * 64}}
            with tarfile.open(path, 'w') as archive:
                base(archive)
                tools.configure_root(archive, identity, data)
            with tarfile.open(path) as archive:
                self.assertEqual(archive.extractfile('lib/ld-musl-riscv64.so.1').read(), data)
                self.assertEqual(archive.getmember('usr/local/bin/cargo').linkname, '/disk/tools/wrappers/cargo')
                self.assertNotIn('etc/ld-musl-riscv64.path', archive.getnames())
            self.assertEqual(identity['profile_loader_sha256'], hashlib.sha256(data).hexdigest())
            with tarfile.open(path, 'w') as archive:
                base(archive)
                base(archive, 'usr/local/bin/rustc')
                with self.assertRaisesRegex(ValueError, 'collides'):
                    tools.configure_root(archive, identity, data)


if __name__ == '__main__':
    unittest.main()
