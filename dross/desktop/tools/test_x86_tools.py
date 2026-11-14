"""The x86 profile's child tool environment, paths and source trust boundary."""
from pathlib import Path
import os
import io
import tarfile
import subprocess
import tempfile
import unittest

import x86_tools


class StockToolsTest(unittest.TestCase):
    def run_wrapper(self, command):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp) / 'data'
            raw = data / 'tools' / x86_tools.COMMANDS[command]
            raw.parent.mkdir(parents=True)
            raw.write_text('#!/bin/sh\nprintf "%s\\n" "${LD_PRELOAD-unset}" "${LD_LIBRARY_PATH-unset}" "$TMPDIR" "$CARGO_HOME" "$XDG_CACHE_HOME" "$RUSTC" "$@"\n')
            raw.chmod(0o755)
            script = Path(tmp) / 'wrapper'
            # Execute generated shell semantics in a private host directory, without /disk writes.
            script.write_bytes(x86_tools.wrapper(command).replace(b'/disk', str(data).encode()))
            result = subprocess.run(['/bin/sh', str(script), 'argument with spaces', 'semi;literal'],
                                    env={**os.environ, 'LD_PRELOAD': '/missing-test-only.so',
                                         'LD_LIBRARY_PATH': '/wrong-mesa-path'},
                                    capture_output=True, text=True, check=True)
            return result.stdout.splitlines(), str(data)

    def test_cargo_child_has_disk_state_and_no_graphics_preload(self):
        out, data = self.run_wrapper('cargo')
        self.assertEqual(out[:2], ['unset', 'unset'])
        self.assertEqual(out[2:6], [data + '/.six-tools/tmp', data + '/.six-tools/cargo',
                                    data + '/.six-tools/cache', data + '/tools/wrappers/rustc'])
        self.assertEqual(out[6:], ['argument with spaces', 'semi;literal'])

    def test_compiler_only_library_scope_and_explicit_sysroot(self):
        out, data = self.run_wrapper('cc')
        self.assertEqual(out[:2], ['unset', data + '/tools/usr/lib:/lib:/usr/lib'])
        self.assertEqual(out[6:], ['--sysroot=' + data + '/tools', 'argument with spaces', 'semi;literal'])
        out, data = self.run_wrapper('rustc')
        self.assertEqual(out[1], 'unset')
        self.assertEqual(out[6], '--sysroot=' + data + '/tools/usr/local')

    def test_root_links_keep_runtime_libraries_and_raw_tools(self):
        names = ['usr/local/bin/cargo', 'usr/local/bin/rustc', 'usr/local/lib/libLLVM.so',
                 'usr/bin/gcc', 'usr/bin/ld', 'usr/bin/env', 'usr/lib/libz.so.1']
        links = x86_tools.root_links(names, {'usr/bin/env', 'usr/lib/libz.so.1'})
        self.assertNotIn('usr/local', links)
        self.assertEqual(links['usr/local/lib'], '/disk/tools/usr/local/lib')
        self.assertEqual(links['usr/local/bin/cargo'], '/disk/tools/wrappers/cargo')
        self.assertNotIn('usr/bin/env', links)
        self.assertNotIn('usr/lib/libz.so.1', links)
        self.assertNotIn('lib/ld-musl-x86_64.so.1', links)
        with self.assertRaises(ValueError):
            x86_tools.root_links(names, {'usr/local/bin/cargo'})

    def test_trust_only_the_profile_source_even_when_host_uid_is_preserved(self):
        self.assertEqual(x86_tools.git_config(), b'[safe]\n\tdirectory = /disk/src\n')
        self.assertNotIn(b'*', x86_tools.git_config())
        with self.assertRaises(ValueError):
            x86_tools.git_config('/disk/src\n\tdirectory = *')

    def test_root_archive_parents_and_existing_loader_bytes_are_preserved(self):
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w') as archive:
            loader = tarfile.TarInfo('lib/ld-musl-x86_64.so.1')
            loader.size = 7
            archive.addfile(loader, io.BytesIO(b'runtime'))
            x86_tools.configure_root(archive, {'usr/local/bin/cargo': '/disk/tools/wrappers/cargo'})
        with tarfile.open(fileobj=io.BytesIO(stream.getvalue())) as archive:
            self.assertTrue(archive.getmember('usr/local/bin').isdir())
            self.assertEqual(archive.getmember('usr/local/bin/cargo').linkname, '/disk/tools/wrappers/cargo')
            self.assertEqual(archive.extractfile('lib/ld-musl-x86_64.so.1').read(), b'runtime')
            self.assertEqual(archive.extractfile('etc/gitconfig').read(), x86_tools.git_config())

    def test_prepare_writes_only_owned_state_and_wrappers(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp)
            for raw in set(x86_tools.COMMANDS.values()):
                path = tree / 'tools' / raw
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'original pinned bytes')
            x86_tools.prepare_data(tree)
            for raw in set(x86_tools.COMMANDS.values()):
                self.assertEqual((tree / 'tools' / raw).read_bytes(), b'original pinned bytes')
            for name in ['tmp', 'cargo', 'cache']:
                self.assertTrue((tree / '.six-tools' / name).is_dir())
            self.assertEqual((tree / 'tools/wrappers/rust-analyzer').stat().st_mode & 0o777, 0o755)


if __name__ == '__main__':
    unittest.main()
