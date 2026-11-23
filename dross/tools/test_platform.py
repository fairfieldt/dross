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

INSTALL = {'none', 'hallow-drossboot', 'disk-tools'}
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

    def test_disk_tools_install_needs_the_machine_running(self):
        with tempfile.TemporaryDirectory() as state, mock.patch.object(platform, 'STATE', Path(state)):
            platform.save(Path(state)/'five/build.json', {'source': '0'*40, 'directory': 'h:/d'})
            with self.assertRaises(SystemExit) as raised:
                platform.install('five')
            self.assertIn('cargo xtask run five', str(raised.exception))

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

    def test_checkout_keeps_build_records(self):
        with mock.patch.object(platform, 'run') as ran:
            platform.checkout('hallow', '0'*40)
        clean = ran.call_args_list[-1].args[0]
        self.assertEqual(clean[:2], ['git', 'clean'])
        self.assertIn('results/', clean)
        self.assertIn('target/', clean)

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


spec = importlib.util.spec_from_file_location('hallow_session', HERE.parent/'aarch64/apple/platform_session.py')
hallow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hallow)

# From hallow's installed desktop (main 4f2c36719) booted through the gate, 2026-11-23.
HALLOW_LOG = '''6,182,438642,-;fsd: ext4 ready
6,245,513710,-;apple-agxd: agx hardware: calibrated max=1398000kHz shader-soft-faults=true
6,408,733387,-;init: service oscar-launcher: the shipped /oscar/bin/3/oscar-launcher (from 51fa120b3d2c927a9518b56981233cb050a479a0, shipped before this image was built) is retired; running the image's
6,411,736162,-;oscar-launcher: launcher: 21 programs in programs-pack
6,424,748795,-;oscar-launcher: launcher: lists terminal notepad scrawl recorder six oscar-chat lichess webb3 rag python controls gps settings camera doom quake browser
6,437,804659,-;oscar-windowd-gpu: windowd: first frame on the display at 804 ms
6,439,816455,-;oscar-launcher: launcher: started oscar-term
6,725,2787530,-;unixd: busybox: DROSS_SOURCE_SHA=4f2c3671993368f94f1571b3e7f1a3249606af4a
'''


class HallowSession(unittest.TestCase):
    SHA = '4f2c3671993368f94f1571b3e7f1a3249606af4a'

    def test_controller_tools_are_where_the_hallow_tools_look(self):
        # standalone.py (prepare_update.py's packager), run.py and probe.py take their tools only from dross/target.
        for tools in (hallow.TOOLS, hallow.CHAIN_TOOLS):
            self.assertTrue(tools.is_relative_to(HERE.parent/'target'), tools)

    def test_a_real_desktop_log_is_ready(self):
        self.assertEqual(hallow.readiness(HALLOW_LOG, self.SHA), (True, []))

    def test_another_commit_is_not_ready(self):
        ready, problems = hallow.readiness(HALLOW_LOG, '0'*40)
        self.assertFalse(ready)
        self.assertEqual(problems, ['missing: DROSS_SOURCE_SHA='+'0'*40])

    def test_no_launcher_app_is_not_ready(self):
        text = HALLOW_LOG.replace('launcher: started oscar-term', 'launcher: waiting')
        self.assertEqual(hallow.readiness(text, self.SHA), (False, ['missing: launcher: started oscar-term']))

    def test_launcher_errors_fail_the_desktop(self):
        for line in ['oscar-launcher: launcher: browser has no GPU (NotFound); rendering on the CPU',
                     'oscar-launcher: launcher: quake: could not delegate vulkan-honeykrisp: AccessDenied',
                     'oscar-launcher: launcher: power: Err(Closed)']:
            with self.subTest(line):
                ready, problems = hallow.readiness(HALLOW_LOG+'6,900,1,-;'+line+'\n', self.SHA)
                self.assertFalse(ready)
                self.assertEqual(problems, ['failed: '+line])

    def test_a_panic_fails_the_desktop(self):
        ready, problems = hallow.readiness(HALLOW_LOG+"6,901,1,-;oscar-term: panicked at 'x'\n", self.SHA)
        self.assertFalse(ready)
        self.assertIn('failed: panicked', problems)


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
