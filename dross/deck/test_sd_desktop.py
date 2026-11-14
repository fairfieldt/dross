#!/usr/bin/env python3
"""Production preservation and ownership gates, without devices or a compiler."""
import hashlib
import importlib.util
from pathlib import Path
import struct
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('sd_desktop', Path(__file__).with_name('sd-desktop.py'))
sd = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sd)
SOURCE = 'a' * 40
IMAGE = b'qualified module source=' + SOURCE.encode()
CONFIG = b'''mount root /disk
channel disk
broker @fsadmin=admin/files @netadmin=admin/net @services=view/desktop %rules/desktop=programs:files,files:files,source:files,net/connect:network
native usbd @disk=block @ethernet=ethernet @seat=seat %width=1280 %height=800
native fsd @disk=block @root=service @fsadmin=services @fsready=ready %files-root=/home %programs-root=/oscar %epoch=$boot-epoch %source-root=/src %writable=1
native usbd @seat=seat %controller=0x0404 %width=1280 %height=800
require fsready 60000 7265616479
native deck-watchdog @watchdog=resource/physical
native oscar-session @keyboard=client/keyboard %mobile=1 @module/oscar-windowd-gpu=module/oscar-windowd-gpu
service oscar-launcher %shipped=/oscar/bin/3/oscar-launcher @services=services @module/apps.conf=apps %source-path=/disk/src %quake=/disk/quake
native oscar-keyboard @keyboard=window
'''


class ProductionTests(unittest.TestCase):
    def test_unknown_ESP_profile_cannot_create_a_loader_image(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            efi, output = root / 'input.efi', root / 'output.img'
            efi.write_bytes(b'fixture')
            for profile in ['fallback', '../BOOTX64.EFI', '']:
                with self.assertRaises(ValueError):
                    sd.make_esp(efi, output, root, profile=profile)
                self.assertFalse(output.exists())

    def test_only_block_ownership_and_uuid_change_in_full_profile(self):
        output = sd.sd_config(CONFIG, IMAGE, SOURCE, False).decode().splitlines()
        previous = CONFIG.decode().splitlines()
        self.assertEqual(len(output), len(previous) + 1)
        owner = [x for x in output if x.startswith('native sdhcid ')]
        self.assertEqual(len(owner), 1)
        self.assertIn('@module/sdhcid=self-image', owner[0])
        self.assertIn('%module-sha=' + hashlib.sha256(IMAGE).hexdigest(), owner[0])
        self.assertEqual(sum('@disk=block' in x.split() for x in output), 2)
        for before in previous:
            if before.startswith('native usbd ') and '@disk=block' in before:
                self.assertIn(before.replace('@disk=block ', ''), output)
            elif before.startswith('native fsd '):
                self.assertIn(before + ' %uuid=' + sd.card.FS_UUID, output)
            else:
                self.assertIn(before, output)

    def test_finite_still_starts_full_apps_but_returns_without_feeder(self):
        output = sd.sd_config(CONFIG, IMAGE, SOURCE, True).decode().splitlines()
        self.assertNotIn('native deck-watchdog @watchdog=resource/physical', output)
        self.assertTrue(output[-3].startswith('native oscar-keyboard '))
        self.assertTrue(any(line.startswith('service oscar-launcher ') for line in output))
        self.assertEqual(output[-2:], ['sleep 30000', 'reboot'])

    def test_captured_namespace_keeps_existing_source_and_home_paths(self):
        output = sd.sd_config(CONFIG, IMAGE, SOURCE, False, sd.state.NAMESPACE).decode()
        self.assertIn('%files-root=/' + sd.state.NAMESPACE + '/home', output)
        self.assertIn('%source-root=/' + sd.state.NAMESPACE + '/src', output)
        self.assertIn('%source-path=/disk/' + sd.state.NAMESPACE + '/src', output)
        self.assertIn('%quake=/disk/' + sd.state.NAMESPACE + '/quake', output)

    def test_wrong_or_unstamped_source_rejected(self):
        for source, image in [('b' * 40, IMAGE), (SOURCE, b'no source'), ('bad', IMAGE)]:
            with self.assertRaises(ValueError):
                sd.sd_config(CONFIG, image, source, False)

    def test_native_quake_assets_reach_the_preserved_namespace(self):
        config = CONFIG.replace(b'%source-root=/src ', b'%source-root=/src %assets-root=/quake ')
        output = sd.sd_config(config, IMAGE, SOURCE, False, sd.state.NAMESPACE).decode()
        self.assertIn('%assets-root=/' + sd.state.NAMESPACE + '/quake ', output)
        self.assertNotIn('%assets-root=/quake ', output)
        for value in [b'/other', b'/quake-else', b'/quake %assets-root=/quake']:
            with self.assertRaises(ValueError):
                sd.sd_config(config.replace(b'%assets-root=/quake', b'%assets-root=' + value),
                             IMAGE, SOURCE, False, sd.state.NAMESPACE)

    def test_competing_block_owner_and_fixture_input_rejected(self):
        for config in [CONFIG + b'native other @disk=block\n',
                       CONFIG + b'reboot\n',
                       CONFIG.replace(b'service oscar-launcher ', b'native limited '),
                       CONFIG.replace(b'mount root /disk', b'mount root /other')]:
            with self.assertRaises(ValueError):
                sd.sd_config(config, IMAGE, SOURCE, False)

    def test_bundle_requires_exact_bytes_and_module_set(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'bundle'
            data = b'DROSSBND' + struct.pack('<H', 4) + b'init' + struct.pack('<Q', 7) + b'content' + b'\0\0'
            path.write_bytes(data)
            manifest = {'init': dict(bytes=7, sha256=hashlib.sha256(b'content').hexdigest()), 'DROSS.EFI': {}}
            self.assertEqual(sd.read_bundle(path, hashlib.sha256(data).hexdigest(), manifest), {'init': b'content'})
            with self.assertRaises(ValueError):
                sd.read_bundle(path, '0' * 64, manifest)
            manifest['unpackaged'] = {}
            with self.assertRaises(ValueError):
                sd.read_bundle(path, hashlib.sha256(data).hexdigest(), manifest)

    def test_tree_manifest_preserves_links_without_following_them(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'home').mkdir()
            (root / 'home/note').write_text('saved')
            (root / 'tools').symlink_to('/disk/tools', target_is_directory=True)
            record = sd.tree_manifest(root)
            self.assertEqual((record['tools']['type'], record['tools']['target']), ('symlink', '/disk/tools'))
            self.assertEqual(record['home/note']['bytes'], 5)


if __name__ == '__main__':
    unittest.main()
