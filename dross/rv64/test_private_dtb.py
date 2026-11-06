#!/usr/bin/env python3
"""Private handoff tests use a fake monitor; they do not claim hardware success."""
import io
from pathlib import Path
import re
import stat
import subprocess
import unittest
from unittest.mock import patch
from private_dtb import install_private_seed, private_transfer
from test_fdt_entropy import fixture
from fdt_entropy import _parse


class PrivateDtbTests(unittest.TestCase):
    def test_private_files_erased_and_outputs_never_logged(self):
        debug, paths, scripts = io.BytesIO(), [], []
        seed = bytes([0x5a] * 32)  # Public fixture, never a real boot seed.
        def run(command, **kwargs):
            self.assertEqual(kwargs['stdout'], subprocess.PIPE)
            script = command[-1]
            scripts.append(script)
            path = Path(re.search(r'(?:dump_image|load_image) \{([^}]+)\}', script)[1])
            paths.append(path)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(path.parent.stat().st_mode), 0o700)
            self.assertIn('catch {resume}', script)
            if 'dump_image' in script:
                path.write_bytes(fixture())
            else:
                blob = path.read_bytes()
                self.assertIsNotNone(_parse(blob)[5])
                self.assertEqual(blob.count(seed), 1)
                self.assertIn('verify_image', script)
            return subprocess.CompletedProcess(command, 0, stdout=seed.hex().encode())
        with patch('private_dtb.subprocess.run', run), patch('private_dtb.os.urandom', return_value=seed):
            install_private_seed('config.cfg', len(fixture()), debug)
        self.assertEqual(debug.getvalue(), b'Fresh per-boot entropy installed in private RAM DTB.\n')
        self.assertTrue(all(not path.exists() and not path.parent.exists() for path in paths))
        self.assertTrue(all(seed.hex() not in command for command in scripts))

    def test_transfer_error_and_timeout_resume_without_output_leak(self):
        for timeout in (False, True):
            with self.subTest(timeout=timeout):
                calls, debug = [], io.BytesIO()
                secret = b'private-seed-words-must-not-be-logged'
                def run(command, **kwargs):
                    calls.append(command)
                    if len(calls) == 1:
                        if timeout:
                            raise subprocess.TimeoutExpired(command, 60, output=secret)
                        return subprocess.CompletedProcess(command, 1, stdout=secret)
                    self.assertEqual(command[-1], 'init; targets riscv.cpu0; resume; shutdown')
                    return subprocess.CompletedProcess(command, 0, stdout=secret)
                with patch('private_dtb.subprocess.run', run):
                    with self.assertRaises(RuntimeError) as error:
                        private_transfer('config.cfg', 'private action', debug)
                self.assertEqual(len(calls), 2)
                self.assertNotIn(secret.decode(), str(error.exception))
                self.assertNotIn(secret, debug.getvalue())

    def test_malformed_dump_aborts_before_upload_and_cleans_files(self):
        paths, debug = [], io.BytesIO()
        def run(command, **kwargs):
            self.assertIn('dump_image', command[-1])
            path = Path(re.search(r'dump_image \{([^}]+)\}', command[-1])[1])
            paths.append(path)
            path.write_bytes(bytes(40))
            return subprocess.CompletedProcess(command, 0, stdout=b'')
        with patch('private_dtb.subprocess.run', run):
            with self.assertRaises(ValueError):
                install_private_seed('config.cfg', 40, debug)
        self.assertEqual(len(paths), 1)
        self.assertFalse(paths[0].exists())
        self.assertEqual(debug.getvalue(), b'')


if __name__ == '__main__':
    unittest.main()
