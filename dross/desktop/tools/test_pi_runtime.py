"""Pi dependencies stay on disk and cannot replace an existing account or runtime."""
import hashlib
import io
import json
import os
from pathlib import Path
import shlex
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import pi_runtime


class PiRuntimeTest(unittest.TestCase):
    def package(self, root, extra=None):
        path = root / 'runtime.tar'
        metadata = {key: pi_runtime.digest(pi_runtime.LOCKS / name) for key, name in
                    [('npmLockSha256', 'package-lock.json'), ('alpineLockSha256', 'packages.lock')]}
        contents = {'opt/pi/build.json': json.dumps(metadata).encode(),
                    'opt/pi/native/usr/bin/node': b'\x7fELF\x02\x01' + bytes(12) + b'\x3e\x00',
                    'opt/pi/node': b'node wrapper', 'opt/pi/webb3-daemon': b'daemon',
                    'opt/pi/webb3.ts': b'extension', 'usr/bin/pi': b'paired launcher',
                    'opt/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js': b'cli'}
        with tarfile.open(path, 'w') as archive:
            for name, body in contents.items():
                info = tarfile.TarInfo(name)
                info.size, info.mode = len(body), 0o755
                archive.addfile(info, io.BytesIO(body))
            link = tarfile.TarInfo('usr/bin/webb3-daemon')
            link.type, link.linkname = tarfile.SYMTYPE, '../../opt/pi/webb3-daemon'
            archive.addfile(link)
            if extra:
                archive.addfile(extra, io.BytesIO(b'x') if extra.isfile() else None)
        return pi_runtime.PiRuntime(path, pi_runtime.digest(path))

    def test_dependencies_and_launchers_preserve_accounts_and_host_libraries(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            runtime = self.package(root)
            tree = root / 'data'
            for name in ['home/.pi/agent/auth.json', 'home/.config/webb3/config.json', 'lib/libc.so']:
                path = tree / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'unchanged fixture marker')
            runtime.install(tree)
            for name in ['home/.pi/agent/auth.json', 'home/.config/webb3/config.json', 'lib/libc.so']:
                self.assertEqual((tree / name).read_bytes(), b'unchanged fixture marker')
            self.assertEqual((tree / 'usr/bin/webb3-daemon').resolve(), (tree / 'opt/pi/webb3-daemon').resolve())
            self.assertEqual((tree / 'usr/bin/pi').read_bytes(), b'paired launcher')

    def test_existing_installation_and_symlink_parent_are_refused(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            runtime = self.package(root)
            tree = root / 'data'
            (tree / 'opt/pi').mkdir(parents=True)
            with self.assertRaisesRegex(ValueError, 'already exists'):
                runtime.install(tree)
            other = root / 'other'
            other.mkdir()
            (other / 'opt').symlink_to(root)
            with self.assertRaisesRegex(ValueError, 'parent'):
                runtime.install(other)
            self.assertFalse((root / 'pi').exists())

    def test_account_paths_and_escape_links_are_refused(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            foreign = tarfile.TarInfo('home/.pi/agent/auth.json')
            foreign.size = 1
            with self.assertRaisesRegex(ValueError, 'unexpected'):
                self.package(root, foreign)
            link = tarfile.TarInfo('opt/pi/node_modules/escape')
            link.type, link.linkname = tarfile.SYMTYPE, '../../../home'
            with self.assertRaisesRegex(ValueError, 'escapes'):
                self.package(root, link)

    def test_checksum_and_lock_mismatch_are_refused(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            runtime = self.package(root)
            with self.assertRaisesRegex(ValueError, 'checksum'):
                pi_runtime.PiRuntime(runtime.path, '0' * 64)
            locks = root / 'foreign-locks'
            locks.mkdir()
            for name in ['package-lock.json', 'packages.lock']:
                (locks / name).write_bytes(b'unreviewed package inputs')
            with patch.object(pi_runtime, 'LOCKS', locks):
                with self.assertRaisesRegex(ValueError, 'does not match'):
                    pi_runtime.PiRuntime(runtime.path, runtime.sha256)
            runtime.path.write_bytes(b'changed input')
            with self.assertRaisesRegex(ValueError, 'changed'):
                runtime.install(root / 'data')
            self.assertFalse((root / 'data').exists())

    def test_boot_archive_contains_no_dependency_tree_or_account_overwrite(self):
        with tempfile.TemporaryDirectory() as folder:
            runtime = self.package(Path(folder))
            with tarfile.open(fileobj=io.BytesIO(), mode='w') as archive:
                runtime.add_root(archive)
                self.assertLessEqual(len(archive.getmembers()), 6)
                self.assertEqual(archive.getmember('opt/pi').linkname, '/disk/opt/pi')
                self.assertLess(sum(m.size for m in archive.getmembers()), 512)
                self.assertFalse(any(m.name.startswith(('root/', 'home/', 'lib/')) for m in archive))
                with self.assertRaisesRegex(ValueError, 'already exists'):
                    runtime.add_root(archive)

    def test_entrypoints_preserve_custom_state_home_and_arguments(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            spy = root / 'spy'
            spy.write_text('#!/bin/sh\nprintf "%s\\n" "${PI_CODING_AGENT_DIR-unset}" "${WEBB3_STATE_DIR-unset}" "$HOME" "$@"\n')
            spy.chmod(0o755)
            for command in ['pi', 'webb3-daemon']:
                script = root / command
                script.write_bytes(pi_runtime.entrypoint(command).replace(
                    ('exec /disk/usr/bin/' + command).encode(), ('exec ' + shlex.quote(str(spy))).encode()))
                env = {'HOME': '/root', 'PATH': '/bin:/usr/bin'}
                seen = subprocess.check_output(['/bin/sh', script, 'argument with spaces'], env=env).decode().splitlines()
                self.assertEqual(seen[0], '/disk/home/.pi/agent')
                self.assertEqual(seen[1], '/disk/home/.local/state/webb3')
                self.assertEqual(seen[2:], ['/root', 'argument with spaces'])
                xdg = {'HOME': '/root', 'PATH': '/bin:/usr/bin', 'XDG_STATE_HOME': '/custom/xdg'}
                seen = subprocess.check_output(['/bin/sh', script], env=xdg).decode().splitlines()
                self.assertEqual(seen[1], '/custom/xdg/webb3')
                env.update(PI_CODING_AGENT_DIR='/custom/pi', WEBB3_STATE_DIR='/custom/webb')
                seen = subprocess.check_output(['/bin/sh', script], env=env).decode().splitlines()
                self.assertEqual(seen[:3], ['/custom/pi', '/custom/webb', '/root'])
                seen = subprocess.check_output(['/bin/sh', script], env={'HOME': '/disk/other', 'PATH': '/bin:/usr/bin'}).decode().splitlines()
                self.assertEqual(seen[:3], ['unset', 'unset', '/disk/other'])


if __name__ == '__main__':
    unittest.main()
