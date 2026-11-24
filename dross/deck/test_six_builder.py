#!/usr/bin/env python3
"""What deck/build-desktop.py --six puts in init.conf and the root. test-qemu.py --six-deck boots the same names."""
import importlib.util
from pathlib import Path
import types
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('deck_desktop', Path(__file__).with_name('build-desktop.py'))
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def desktop_lines(module, **options):
    """A desktop image's init.conf lines from desktop_conf, for a Deck unless `profile` says otherwise."""
    fields = dict(profile='deck', display_core=False, wifi_credentials=None, sd_data=False, source_sha='a' * 40, check=False, bench=False,
                  s3_cycles=None, webb3=module.WEBB3_SERVER, webb3_at=None, proxy=None, data=True, trashcan=None,
                  trashcan_in_place=False)
    fields.update(options)
    with patch.object(module, 'native_gpu_grants', return_value='@acpi-vfct=vfct'):
        return module.desktop_conf(types.SimpleNamespace(**fields))


def launcher(module, **options):
    return next(line for line in desktop_lines(module, **options) if line.startswith('service oscar-launcher ')) + ' '


class SixBuilderTests(unittest.TestCase):
    def test_boot_display_and_session_use_the_platform_rotation(self):
        for platform, quarter_turns in [('deck', 1), ('indite', 0)]:
            lines = desktop_lines(desktop, profile=platform)
            session = next(line for line in lines if line.startswith('native oscar-session '))
            self.assertEqual('%rotation=90' in session.split(), quarter_turns == 1)
            self.assertEqual(desktop.desktop_graph.boot_display(platform), bytes((1, quarter_turns)))

    def test_fsd_and_the_launcher_name_one_place(self):
        lines = desktop_lines(desktop, six=True)
        fsd = next(line for line in lines if line.startswith(('native fsd', 'service fsd')))
        self.assertIn('channel services', lines)
        self.assertIn('@root=service', fsd.split())
        self.assertIn('%files-root=/home', fsd.split())
        self.assertIn('%source-root=' + desktop.SOURCE_ON_DISK, fsd.split())
        self.assertEqual(fsd.count('%source-root='), 1)
        self.assertIn('%programs-root=/oscar', fsd.split())
        self.assertIn('@fsadmin=services @fsready=ready', fsd)
        # Cargo goes by when files changed: without this, what's saved looks older than what's built.
        self.assertIn('%epoch=$boot-epoch', fsd)
        line = launcher(desktop, six=True)
        # The programs come in the launcher's pack (desktop_graph.launcher_packs).
        self.assertIn('@module/launcher-programs.pack=programs-pack', line)
        self.assertIn('@services=services', line)
        self.assertIn('@module/apps.conf=apps', line)
        self.assertIn('%source-path=' + desktop.SOURCE_PATH + ' ', line)
        self.assertEqual(line.count('%source-path='), 1)
        self.assertEqual('/disk' + desktop.SOURCE_ON_DISK, desktop.SOURCE_PATH)

    def test_small_check_keeps_the_existing_layout(self):
        args = types.SimpleNamespace(data=True, wifi_credentials=None, check=True)
        self.assertIn('native fsd @disk=block @data=service %writable=1', desktop.network_driver_lines(args))
        self.assertNotIn('channel files', desktop.network_driver_lines(args))
        self.assertNotIn('channel services', desktop.network_driver_lines(args))

    def test_full_desktop_has_every_app_without_tool_bundle(self):
        line = launcher(desktop)
        self.assertIn('@module/launcher-programs.pack=programs-pack', line)
        self.assertIn('@/usr/share/fonts/fonts.pack=fonts-pack', line)
        programs = {name: b'\x7fELF' for name in desktop.app_catalog.platform('deck').programs}
        packed = desktop.desktop_graph.unpack(desktop.desktop_graph.launcher_packs('deck', programs)['launcher-programs.pack'])
        # Every program but the desktop parts init runs as services (the tray, settingsd): those aren't in the pack.
        deck = desktop.app_catalog.platform('deck')
        # The launcher starts its own parts (the file chooser) from the pack, so those are in it though unlisted.
        started = {f'oscar-{part}' for part in desktop.app_catalog.LAUNCHER_PARTS}
        self.assertEqual(set(packed), deck.programs - {e.program for e in deck.entries if not e.listed and e.program not in started})
        # webb3's CA roots come from the resource service, not a grant.
        self.assertNotIn('grant/oscar-webb3/ca', line)
        self.assertNotIn('grant/oscar-six/files', line)

    def test_links_reach_the_disk_and_replace_nothing(self):
        links = desktop.tool_links(['usr/bin/git', 'usr/bin/gcc', 'usr/bin/env', 'usr/lib/libz.so.1', 'usr/libexec/git-core/git-add'], {'usr/bin/env', 'usr/include'})
        self.assertEqual(links['usr/bin/git'], '/disk/tools/wrappers/git')
        self.assertNotIn('usr/local', links)
        self.assertEqual(links['usr/local/bin/cargo'], '/disk/tools/wrappers/cargo')
        self.assertEqual(links['usr/libexec/git-core'], '/disk/tools/usr/libexec/git-core')
        self.assertNotIn('usr/bin/env', links)
        self.assertNotIn('usr/include', links)
        self.assertNotIn('usr/lib/libz.so.1', links)


if __name__ == '__main__':
    unittest.main()
