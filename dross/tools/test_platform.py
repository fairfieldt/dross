#!/usr/bin/env python3
"""Checks for tools/platform.py and tools/pinned.py: python3 tools/test_platform.py."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pinned  # noqa: E402

spec = importlib.util.spec_from_file_location('platform_tool', HERE/'platform.py')
platform = importlib.util.module_from_spec(spec)
spec.loader.exec_module(platform)

INSTALL = {'none', 'hallow-drossboot'}
RUN = {'five-desktop', 'hallow-ram'}


class Config(unittest.TestCase):
    def test_every_target_names_its_image_install_and_run(self):
        for name, target in platform.TARGETS.items():
            with self.subTest(name):
                self.assertIn('image', target)
                self.assertIn(target['install'], INSTALL)
                self.assertIn(target['run'], RUN)
                if target.get('quake'):
                    self.assertIn('quake', platform.CONFIG['inputs'])

    def test_pinned_inputs_are_sha256(self):
        for kind, entry in platform.CONFIG['inputs'].items():
            for path, digest in entry['files'].items():
                self.assertRegex(digest, r'^[0-9a-f]{64}$', f'{kind}: {path}')
                self.assertFalse(Path(path).is_absolute() or '..' in Path(path).parts)

    def test_xtask_dispatches_the_everyday_commands(self):
        source = (HERE.parent/'xtask/src/main.rs').read_text()
        for command in ['build', 'install', 'run', 'stop', 'status']:
            self.assertIn(f'"{command}"', source)

    def test_every_target_has_a_builder(self):
        for name in platform.TARGETS:
            with self.subTest(name):
                b = platform.builder(name)
                for key in ('host', 'root', 'input_store', 'jobs'):
                    self.assertIn(key, b)

    def test_placeholders_name_declared_inputs(self):
        for name, target in platform.TARGETS.items():
            import re
            text = ' '.join([*target.get('args', []), *target.get('env', {}).values()])
            for kind in re.findall(r'\{inputs\.([A-Za-z0-9_-]+)\}', text):
                self.assertIn(kind, platform.CONFIG['inputs'], name)

    def test_hallow_builds_on_the_mac_with_the_whole_machine(self):
        # The M2 Mesa needs Homebrew's LLVM cohort; every input desktop.py would read from macOS is pinned instead.
        hallow = platform.TARGETS['hallow']
        self.assertEqual(hallow.get('builder'), 'pinkerton')
        args = hallow['args']
        for option in ('--firmware', '--wifi-firmware', '--bluetooth-firmware', '--camera-daemon', '--boot-update'):
            self.assertIn(option, args)
        self.assertFalse(any(a.startswith('/usr/') or a.startswith('/System') for a in args))
        for gone in ('--agx', '--wifi', '--mic', '--camera', '--audio', '--no-bluetooth', '--dcp'):
            self.assertNotIn(gone, args)

    def test_unknown_target_names_the_targets(self):
        with self.assertRaises(SystemExit) as raised:
            platform.target_config('no-such-target')
        self.assertIn('five', str(raised.exception))


class Commands(unittest.TestCase):
    def test_install_and_run_need_a_build(self):
        with tempfile.TemporaryDirectory() as state, mock.patch.object(platform, 'STATE', Path(state)):
            for call in (lambda: platform.install('five'), lambda: platform.run_target('five', 60)):
                with self.assertRaises(SystemExit) as raised:
                    call()
                self.assertIn('cargo xtask build five', str(raised.exception))

    def test_ram_targets_install_nothing(self):
        with tempfile.TemporaryDirectory() as state, mock.patch.object(platform, 'STATE', Path(state)):
            platform.save(Path(state)/'five/build.json', {'source': '0'*40, 'directory': 'h:/d'})
            platform.install('five')

    def test_expand_puts_the_input_directory_in(self):
        with mock.patch.object(platform, 'declared_input', lambda kind: Path('/cache')/kind):
            self.assertEqual(platform.expand('{inputs.hallow-firmware}/wifi'), '/cache/hallow-firmware/wifi')
            self.assertEqual(platform.expand('--plain'), '--plain')

    def test_unknown_declared_input_is_refused(self):
        with self.assertRaises(SystemExit) as raised:
            platform.declared_input('no-such-input')
        self.assertIn('quake', str(raised.exception))

    def test_local_builder_runs_without_ssh(self):
        import socket
        here = socket.gethostname().split('.')[0]
        self.assertEqual(platform.on_builder({'host': here}, 'true'), ['bash', '-c', 'true'])
        self.assertEqual(platform.on_builder({'host': 'elsewhere.invalid'}, 'true'), ['ssh', 'elsewhere.invalid', 'true'])

    def test_declared_input_comes_from_the_mirror_store(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            mirror = root/'mirror'
            (mirror/'sha256').mkdir(parents=True)
            data = b'firmware'
            digest = hashlib.sha256(data).hexdigest()
            (mirror/'sha256'/digest).write_bytes(data)
            real = subprocess.run
            fake_scp = lambda argv, **kw: real(['cp', argv[-2].split(':', 1)[1], str(argv[-1])])
            inputs = {'fw': {'files': {'a/b.bin': digest}}}
            with mock.patch.object(platform, 'BUILDER', {'root': str(root/'build'), 'input_mirror': f'h:{mirror}'}), \
                    mock.patch.dict(platform.CONFIG['inputs'], inputs), \
                    mock.patch.dict(os.environ, {'DROSS_INPUT_STORE': str(root/'store')}), \
                    mock.patch.object(platform.subprocess, 'run', side_effect=fake_scp):
                out = platform.declared_input('fw')
            self.assertEqual((out/'a/b.bin').read_bytes(), data)
            self.assertTrue((root/'store/sha256'/digest).exists())

    def test_cached_makes_once(self):
        with tempfile.TemporaryDirectory() as root, \
                mock.patch.object(platform, 'BUILDER', {'root': root}):
            calls = []
            make = lambda out: (calls.append(out), (out/'x').write_text('1'))
            first = platform.cached('kind', 'key', make)
            second = platform.cached('kind', 'key', make)
            self.assertEqual(first, second)
            self.assertEqual(len(calls), 1)
            self.assertEqual((first/'x').read_text(), '1')

    def test_cached_keeps_nothing_from_a_failed_make(self):
        with tempfile.TemporaryDirectory() as root, \
                mock.patch.object(platform, 'BUILDER', {'root': root}):
            def fail(out):
                raise SystemExit('failed')
            with self.assertRaises(SystemExit):
                platform.cached('kind', 'key', fail)
            self.assertFalse((Path(root)/'cache/kind/key').exists())


class Pinned(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        self.env = mock.patch.dict(os.environ, {'DROSS_INPUT_STORE': str(self.root/'store')})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        self.dir.cleanup()

    def test_store_serves_what_upstream_dropped(self):
        source = self.root/'a.apk'
        source.write_bytes(b'package')
        digest = hashlib.sha256(b'package').hexdigest()
        pinned.add(source)
        dest = self.root/'cache/a.apk'
        with mock.patch.object(pinned, 'download', side_effect=AssertionError('no network')):
            self.assertEqual(pinned.fetch('https://example.invalid/a.apk', digest, dest), dest)
        self.assertEqual(dest.read_bytes(), b'package')

    def test_download_is_checked_and_stored(self):
        digest = hashlib.sha256(b'fresh').hexdigest()
        dest = self.root/'b.apk'
        with mock.patch.object(pinned, 'download', side_effect=lambda url, d: Path(d).write_bytes(b'fresh')):
            pinned.fetch('https://example.invalid/b.apk', digest, dest)
        self.assertTrue(pinned.stored(digest).exists())

    def test_wrong_download_is_refused(self):
        dest = self.root/'c.apk'
        with mock.patch.object(pinned, 'download', side_effect=lambda url, d: Path(d).write_bytes(b'other')):
            with self.assertRaises(ValueError):
                pinned.fetch('https://example.invalid/c.apk', '0'*64, dest)
        self.assertFalse(pinned.stored('0'*64).exists())

    def test_gone_upstream_and_not_stored_says_how_to_add_it(self):
        with mock.patch.object(pinned, 'download', side_effect=OSError('HTTP Error 404')):
            with self.assertRaises(SystemExit) as raised:
                pinned.fetch('https://example.invalid/d.apk', '1'*64, self.root/'d.apk')
        self.assertIn('tools/pinned.py add', str(raised.exception))


if __name__ == '__main__':
    unittest.main()
