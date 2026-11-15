"""Apps and prepared tools use the runtime selected by the image builder."""
import os
import tarfile
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_apps
import ship
import x86_tools
import io


class RuntimeLoaderTest(unittest.TestCase):
    def test_prepared_tools_resolve_guest_libc_link_to_image_loader(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / 'target/selfhost/tools.tar'
            archive.parent.mkdir(parents=True)
            with tarfile.open(archive, 'w') as out:
                link = tarfile.TarInfo('usr/lib/libc.so')
                link.type = tarfile.SYMTYPE
                link.linkname = '../../lib/ld-musl-x86_64.so.1'
                out.addfile(link)
                absolute = tarfile.TarInfo('usr/lib/libc-absolute.so')
                absolute.type = tarfile.SYMTYPE
                absolute.linkname = '/lib/ld-musl-x86_64.so.1'
                out.addfile(absolute)
                for raw in set(x86_tools.COMMANDS.values()):
                    info = tarfile.TarInfo(raw)
                    info.size = 4
                    out.addfile(info, io.BytesIO(b'tool'))
            loader = root / 'runtime/lib/ld-musl-x86_64.so.1'
            loader.parent.mkdir(parents=True)
            selected = loader.parent / 'selected-musl.so'
            selected.write_bytes(b'exact image loader')
            loader.symlink_to(selected.name)
            with patch.object(package_apps, 'ROOT', root), \
                 patch.object(ship, 'TOOLS', ['tools.tar']), \
                 patch.object(package_apps.app_catalog, 'install_data') as install:
                tree = package_apps.data_tree(root / 'prepared', tools=True, musl_libc=loader)
            install.assert_called_once_with('deck', tree / 'home', {})
            libc = tree / 'tools/usr/lib/libc.so'
            self.assertTrue(libc.is_symlink())
            self.assertEqual(libc.resolve(strict=True), (tree / 'tools/lib' / loader.name).resolve())
            self.assertEqual(libc.read_bytes(), loader.read_bytes())
            self.assertEqual((tree / 'tools/usr/lib/libc-absolute.so').resolve(strict=True), libc.resolve())
            self.assertFalse((root / 'lib').exists())
            self.assertTrue((tree / '.six-tools/tmp').is_dir())
            self.assertTrue((tree / '.six-tools/cargo').is_dir())
            self.assertEqual((tree / 'tools/wrappers/cargo').read_bytes(), x86_tools.wrapper('cargo'))

    def test_missing_tools_loader_preserves_existing_prepared_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            marker = root / 'data-root/home/marker'
            marker.parent.mkdir(parents=True)
            marker.write_bytes(b'previous preparation')
            with self.assertRaises(FileNotFoundError):
                package_apps.data_tree(root, tools=True, musl_libc=root / 'absent-loader')
            self.assertEqual(marker.read_bytes(), b'previous preparation')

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
                 patch.object(package_apps.app_catalog, 'record', return_value={}):
                browser = root / 'oscar-browser-window'
                browser.write_bytes(b'browser input')
                programs = package_apps.build(out, '1' * 40, musl_libc=loader, browser=browser)
                self.assertEqual(programs['test-app'], b'image runtime')
                # The browser is the image's input, not a recipe's output.
                self.assertEqual(programs['oscar-browser-window'], b'browser input')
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
