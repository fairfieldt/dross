"""Packaging must link new apps against the runtime selected by the image builder."""
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_apps
import ship


class RuntimeLoaderTest(unittest.TestCase):
    def test_recipe_receives_image_loader_instead_of_host_override(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            desktop = root / 'desktop'
            for recipe in ['fonts/fetch.sh', 'doom/build-musl.sh']:
                path = desktop / recipe
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('#!/bin/sh\nexit 0\n')
                path.chmod(0o755)
            loader = root / 'runtime/lib/ld-musl-x86_64.so.1'
            loader.parent.mkdir(parents=True)
            loader.write_bytes(b'image runtime')
            output = root / 'built'
            output.mkdir()
            recipe = root / 'build-app.sh'
            recipe.write_text('#!/bin/sh\nset -eu\n'
                              'test -f "$DROSS_MUSL_LIBC"\n'
                              f'cat "$DROSS_MUSL_LIBC" > "{output}/test-app"\n')
            recipe.chmod(0o755)
            sysroot = root / 'rust'
            objcopy = sysroot / 'lib/rustlib/host/bin/llvm-objcopy'
            objcopy.parent.mkdir(parents=True)
            objcopy.write_text('#!/bin/sh\nset -eu\ncp "$2" "$3"\n')
            objcopy.chmod(0o755)
            out = root / 'package'
            out.mkdir()
            with patch.dict(os.environ, {'DROSS_MUSL_LIBC': '/wrong/host/loader'}), \
                 patch.object(package_apps, 'DESKTOP', desktop), \
                 patch.dict(ship.PROGRAMS, {'test-app': (recipe, output)}, clear=True), \
                 patch.object(ship, 'tailscale_binaries', return_value=[]), \
                 patch.object(ship.subprocess, 'check_output', return_value=str(sysroot)), \
                 patch.object(package_apps.app_catalog, 'manifest', return_value={}):
                programs = package_apps.build(out, '1' * 40, musl_libc=loader)
                self.assertEqual(programs['test-app'], b'image runtime')
                self.assertEqual((out / 'programs/test-app').read_bytes(), b'image runtime')
                self.assertEqual(os.environ['DROSS_MUSL_LIBC'], '/wrong/host/loader')

    def test_missing_image_loader_fails_before_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(package_apps.subprocess, 'run') as run:
                with self.assertRaises(FileNotFoundError):
                    package_apps.build(Path(tmp), '1' * 40,
                                       musl_libc=Path(tmp) / 'missing-loader')
                run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
