#!/usr/bin/env python3
"""What deck/build-desktop.py --six puts in init.conf and the root. test-qemu.py --six-deck boots the same names."""
import importlib.util
from pathlib import Path
import types
import unittest

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


class SixBuilderTests(unittest.TestCase):
    def test_fsd_and_the_launcher_name_one_place(self):
        args = types.SimpleNamespace(data=True, six=True, wifi_credentials=None)
        lines = desktop.network_driver_lines(args)
        fsd = next(line for line in lines if line.startswith('native fsd'))
        self.assertIn('channel services', lines)
        self.assertIn('@data=service', fsd)
        self.assertIn('%files-root=/home %source-root=/src', fsd)
        self.assertNotIn('%programs-root=', fsd)
        self.assertIn('@fsadmin=services @fsready=ready', fsd)
        # Cargo goes by when files changed: without this, what's saved looks older than what's built.
        self.assertIn('%epoch=$boot-epoch', fsd)
        launcher = desktop.launcher_line(args, '')
        self.assertIn('@module/oscar-six=module/oscar-six', launcher)
        self.assertIn('@module/six-run=module/six-run', launcher)
        self.assertIn('@services=services', launcher)
        self.assertIn('@module/apps.conf=apps', launcher)
        self.assertIn('%source-path=/data/src', launcher)
        self.assertEqual('/data' + desktop.SOURCE_ON_DISK, desktop.SOURCE_PATH)

    def test_small_check_keeps_the_existing_layout(self):
        args = types.SimpleNamespace(data=True, wifi_credentials=None, check=True)
        self.assertIn('native fsd @disk=block @data=service %writable=1', desktop.network_driver_lines(args))
        self.assertNotIn('channel files', desktop.network_driver_lines(args))
        self.assertNotIn('channel services', desktop.network_driver_lines(args))

    def test_full_desktop_has_every_app_without_tool_bundle(self):
        args = types.SimpleNamespace(data=True, six=False, wifi_credentials=None)
        line = desktop.launcher_line(args, '')
        for name in desktop.package_apps.ship.PROGRAMS:
            self.assertIn(f'@module/{name}=module/{name}', line)
        self.assertIn('grant/oscar-webb3/ca', line)
        self.assertNotIn('grant/oscar-six/files', line)

    def test_links_reach_the_disk_and_replace_nothing(self):
        links = desktop.tool_links(['usr/bin/git', 'usr/bin/gcc', 'usr/bin/env', 'usr/lib/libz.so.1', 'usr/libexec/git-core/git-add'], {'usr/bin/env', 'usr/include'})
        self.assertEqual(links['usr/bin/git'], '/data/tools/wrappers/git')
        self.assertNotIn('usr/local', links)
        self.assertEqual(links['usr/local/bin/cargo'], '/data/tools/wrappers/cargo')
        self.assertEqual(links['usr/libexec/git-core'], '/data/tools/usr/libexec/git-core')
        self.assertNotIn('usr/bin/env', links)
        self.assertNotIn('usr/include', links)
        self.assertNotIn('usr/lib/libz.so.1', links)


if __name__ == '__main__':
    unittest.main()
