#!/usr/bin/env python3
"""Checks for tools/platform.py and tools/pinned.py: python3 tools/test_platform.py."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import wave
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pinned  # noqa: E402

spec = importlib.util.spec_from_file_location('platform_tool', HERE/'platform.py')
platform = importlib.util.module_from_spec(spec)
spec.loader.exec_module(platform)

INSTALL = {'none', 'hallow-drossboot', 'disk-tools', 'indite-grub', 'deck-sd', 'vaio-xp', 'vaio-dross',
           'vaio-q800-probe'}
RUN = {'five-desktop', 'hallow-ram', 'indite-installed', 'deck-sd', 'hoki-fastboot', 'vm', 'vaio-xp', 'vaio-dross',
       'vaio-guardian-qualify', 'vaio-writer-trial', 'vaio-writer-authorized', 'vaio-q800-probe'}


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

    def test_guardian_targets_share_only_the_physical_vaio_state(self):
        with tempfile.TemporaryDirectory() as state:
            old = platform.STATE
            platform.STATE = Path(state)
            try:
                for name in ('vaio', 'vaio-cms-guardian-qualify', 'vaio-cms-guardian',
                             'vaio-cms-writer-withheld', 'vaio-q800-probe'):
                    self.assertEqual(platform.machine_state(name), Path(state)/'vaio')
                self.assertEqual(platform.STATE/'vaio-cms-guardian/build.json',
                                 Path(state)/'vaio-cms-guardian/build.json')
            finally:
                platform.STATE = old
        self.assertEqual(platform.TARGETS['vaio-cms-guardian-qualify']['args'],
                         ['--cms-rollback-guard', 'qualify'])
        self.assertEqual(platform.TARGETS['vaio-cms-guardian']['args'],
                         ['--cms-rollback-guard', 'resident'])
        self.assertEqual(platform.TARGETS['vaio-cms-writer-withheld']['args'],
                         ['--cms-first-write', 'withheld'])
        self.assertNotIn('vaio-cms-writer-authorized', platform.TARGETS)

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

    def test_hoki_builds_on_pinkerton_with_no_external_paths(self):
        hoki = platform.TARGETS['hoki']
        self.assertEqual(hoki.get('builder'), 'pinkerton')
        self.assertEqual(hoki['image'], 'hoki')
        self.assertEqual(hoki['install'], 'none')
        self.assertEqual(hoki['run'], 'hoki-fastboot')

    def test_every_run_method_reports_ready(self):
        # A VM's session reports on its host, through tools/vm_session.py, not through files here; nothing reports
        # from the VAIO yet (no link back until its network lane), so its run and stop say what to do there.
        self.assertEqual(set(platform.SESSION_FILES), RUN - {'vm', 'vaio-xp', 'vaio-dross',
                                                              'vaio-guardian-qualify', 'vaio-writer-trial',
                                                              'vaio-writer-authorized', 'vaio-q800-probe'})

    def test_x86_targets_take_every_input_from_the_store(self):
        # The firmware, keys, Quake, the pi runtime and the Deck's boot target are pinned inputs: no builder paths.
        for name, keys in (('indite', 'indite-keys'), ('deck', 'deck-keys')):
            with self.subTest(name):
                target = platform.TARGETS[name]
                self.assertEqual(target.get('builder', 'voyage'), 'voyage')
                self.assertEqual(target['browser'], 'x86_64')
                args = target['args']
                self.assertFalse([a for a in args if a.startswith('/') or '~' in a])
                value = lambda option: args[args.index(option)+1]
                self.assertEqual(value('--firmware'), f'{{inputs.{name}-firmware}}')
                self.assertEqual(value('--host-key'), f'{{inputs.{keys}}}/hostkey')
                self.assertEqual(value('--authorized-key'), f'{{inputs.{keys}}}/authorized_keys')
                self.assertEqual(value('--quake-data'), '{inputs.quake}')
                runtime = platform.CONFIG['inputs']['pi-runtime-x86']['files']['runtime.tar']
                self.assertEqual(value('--pi-runtime-sha256'), runtime)
                self.assertIn('--six', args)
                self.assertIn('--data' if name == 'indite' else '--sd-data', args)
                for gone in ('--address', '--gateway', '--check'):
                    self.assertNotIn(gone, args)
        deck = platform.TARGETS['deck']
        self.assertEqual(deck['args'][deck['args'].index('--boot-return-policy')+1], '{inputs.deck-boot-target}/boot.return')
        self.assertEqual(deck['controller_inputs'], ['deck-boot-target'])
        self.assertIn('--trashcan-in-place', platform.TARGETS['indite']['args'])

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

    def test_physical_machine_aliases_share_a_nonblocking_controller_lock(self):
        with tempfile.TemporaryDirectory() as state, mock.patch.object(platform, 'STATE', Path(state)):
            held = platform.machine_control('vaio')
            try:
                with self.assertRaisesRegex(SystemExit, 'another install, run, or stop'):
                    platform.machine_control('vaio-cms-guardian-qualify')
            finally:
                held.close()
            acquired = platform.machine_control('vaio-cms-guardian')
            acquired.close()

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


SHA = '1'*40
EFI = {'DROSS.EFI': {'bytes': 1 << 26, 'sha256': '2'*64}}


class InstalledTargets(unittest.TestCase):
    """indite and the Deck: installs inside a lease of the controller's own, runs of the installed image."""
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.state = Path(self.dir.name)
        self.patch = mock.patch.object(platform, 'STATE', self.state)
        self.patch.start()
        for name in ('indite', 'deck'):
            platform.save(self.state/name/'build.json', {'source': SHA, 'directory': 'voyage.tdf.sh:/b/x', 'image': {
                'artifacts': EFI}})

    def tearDown(self):
        self.patch.stop()
        self.dir.cleanup()

    def install(self, name, result):
        calls = []
        def gpuq(machine, *args, timeout=30):
            calls.append(args)
            out = '{"ticket": {"id": 77}}' if 'request' in args else ''
            return subprocess.CompletedProcess(args, 0, out, '')
        def worker(argv, **kwargs):
            calls.append(tuple(argv[:5]))
            out = Path(argv[-1])
            if result is not None:
                platform.save(out/'result.json', result)
            return subprocess.CompletedProcess(argv, 0)
        with mock.patch.object(platform, 'gpuq', side_effect=gpuq), \
                mock.patch.object(platform.subprocess, 'run', side_effect=worker), \
                mock.patch.dict(sys.modules, run_prepared=mock.Mock()):
            platform.install(name)
        return calls

    def test_install_runs_inside_its_own_lease_and_records_the_install(self):
        done = {'status': 'pass', 'safe_to_release': True, 'installed': {'source': SHA, 'image_sha256': '2'*64,
                                                                        'receipt': '/r.json'}}
        calls = self.install('indite', done)
        self.assertEqual(calls[0][:2], ('--json', 'request'))
        self.assertEqual(calls[1][:4], ('gpuq', '--on', 'indite', 'run'))
        self.assertEqual(calls[1][4], '77')
        self.assertEqual(calls[2][:2], ('release', 77))
        self.assertEqual(json.loads((self.state/'indite/installed.json').read_text())['receipt'], '/r.json')
        # The same image again installs nothing and takes no lease.
        self.assertEqual(self.install('indite', None), [])

    def test_failed_install_releases_only_a_safe_machine(self):
        with self.assertRaises(SystemExit) as raised:
            calls = self.install('deck', {'status': 'fail', 'safe_to_release': True, 'error': 'boom'})
        self.assertIn('left as it was', str(raised.exception))
        self.assertFalse((self.state/'deck/installed.json').exists())
        with self.assertRaises(SystemExit) as raised:
            self.install('deck', {'status': 'fail', 'safe_to_release': False})
        self.assertIn('ticket 77 is held', str(raised.exception))

    def test_run_needs_this_build_installed(self):
        for name in ('indite', 'deck'):
            with self.subTest(name), mock.patch.object(platform.subprocess, 'Popen') as popen:
                with self.assertRaises(SystemExit) as raised:
                    platform.run_target(name, 60)
                self.assertIn(f'cargo xtask install {name}', str(raised.exception))
                popen.assert_not_called()

    def test_run_starts_the_installed_session_detached_without_gpuq_run(self):
        platform.save(self.state/'indite/installed.json', {'source': SHA, 'receipt': '/r.json'})
        platform.save(self.state/'deck/installed.json', {'source': SHA, 'config': '/c.json'})
        for name, tool in (('indite', 'mac_installed.py'), ('deck', 'deck_boot_target.py')):
            with self.subTest(name), mock.patch.object(platform.subprocess, 'Popen') as popen, \
                    mock.patch.object(platform, 'active_session', side_effect=[None, {'out': 'x'}]):
                popen.return_value.pid = 4242
                def ready(seconds):
                    session = json.loads((self.state/name/'session.json').read_text())
                    ready_file, _ = platform.session_files(session)
                    ready_file.parent.mkdir(parents=True, exist_ok=True)
                    ready_file.write_text('{}')
                with mock.patch.object(platform.time, 'sleep', side_effect=ready):
                    platform.run_target(name, 600)
                argv = popen.call_args.args[0]
                self.assertNotIn('gpuq', argv)
                self.assertTrue(any(a.endswith(tool) for a in argv))
                self.assertEqual(json.loads((self.state/name/'session.json').read_text())['pid'], 4242)
                if name == 'indite':
                    self.assertEqual(argv[argv.index('--receipt')+1], '/r.json')
                else:
                    self.assertEqual(argv[argv.index('dross')-1], '/c.json')
                    self.assertEqual(argv[argv.index('--hold-seconds')+1], '600')

    def test_run_refuses_a_lifetime_past_the_installed_limit(self):
        platform.save(self.state/'indite/installed.json', {'source': SHA, 'receipt': '/r.json'})
        with mock.patch.object(platform.subprocess, 'Popen') as popen, self.assertRaises(SystemExit):
            platform.run_target('indite', 72001)
        popen.assert_not_called()

    def test_stop_asks_the_session_to_return_the_machine(self):
        for name, run in (('indite', 'indite-installed'), ('deck', 'deck-sd')):
            with self.subTest(name):
                out = self.state/name/'sessions/s'
                platform.save(self.state/name/'session.json', {'out': str(out), 'source': SHA, 'run': run,
                                                               'pid': os.getpid()})
                states = iter([{'out': str(out), 'run': run}, {'out': str(out), 'run': run}, None, None])
                with mock.patch.object(platform, 'active_session', side_effect=lambda n: next(states)), \
                        mock.patch.object(platform.time, 'sleep'):
                    platform.stop(name)
                self.assertTrue((out/'STOP').exists())

    def test_finished_unsafe_hardware_is_still_an_active_session(self):
        out = self.state/'five/sessions/failed'
        session = {'out': str(out), 'source': SHA, 'run': 'five-desktop', 'pid': os.getpid()}
        platform.save(self.state/'five/session.json', session)
        platform.save(out/'run/result.json', {'phase': 'finished', 'status': 'fail', 'safe_to_release': False})
        self.assertEqual(platform.active_session('five'), session)
        with mock.patch.object(platform, 'run') as command:
            def recovered(seconds):
                platform.save(out/'run/result.json', {'phase': 'finished', 'status': 'fail', 'safe_to_release': True})
            with mock.patch.object(platform.time, 'sleep', side_effect=recovered):
                platform.stop('five')
            self.assertIn('stop', command.call_args.args[0])
        self.assertIsNone(platform.active_session('five'))

    def test_deck_install_worker_takes_the_lock_and_the_boot_target(self):
        out = self.state/'deck/installs/w'
        out.mkdir(parents=True)
        config = {'format': 'dross-boot-target-v1', 'token': '3'*32}
        installer = mock.Mock()
        installer.install.return_value = {**config, 'installed_efi_sha256': '2'*64, 'native_source_commit': SHA}
        with mock.patch.dict(os.environ, GPUQ_TICKET='77'), mock.patch.dict(sys.modules, deck_install=installer), \
                mock.patch.object(platform, 'controller_input', return_value=config) as boot_target, \
                mock.patch.object(platform.fcntl, 'flock') as flock:
            platform.install_worker('deck', out)
        boot_target.assert_called_once_with('deck', 'deck-boot-target', 'boot-target.json')
        flock.assert_called_once()
        self.assertEqual(installer.install.call_args.args[1], 'voyage.tdf.sh:/b/x/DROSS.EFI')
        result = json.loads((out/'result.json').read_text())
        self.assertEqual(result['status'], 'pass')
        self.assertEqual(json.loads(Path(result['installed']['config']).read_text())['native_source_commit'], SHA)

    def test_uncertain_install_keeps_the_lease(self):
        out = self.state/'indite/installs/w'
        out.mkdir(parents=True)
        RemoteUncertain = type('RemoteUncertain', (Exception,), {})
        installer = mock.Mock()
        installer.install.side_effect = RemoteUncertain('SSH dropped')
        held = []
        with mock.patch.dict(os.environ, GPUQ_TICKET='77'), mock.patch.dict(sys.modules, indite_install=installer), \
                mock.patch('ownership.hold_unsafe', side_effect=lambda out, ticket: held.append(ticket)), \
                self.assertRaises(RemoteUncertain):
            platform.install_worker('indite', out)
        self.assertEqual(held, [77])
        self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])
        self.assertEqual(installer.install.call_args.kwargs['loader_root'], '/storage/dross-build/loaders')

    def test_dry_run_checks_the_deck_without_the_deck(self):
        sys.path.insert(0, str(HERE.parent/'stability'))
        from test_deck_install import boot_target
        boot = boot_target()
        info = {'path': 'voyage.tdf.sh:/b/x/DROSS.EFI', 'size': 1 << 26, 'sha256': '2'*64}
        said = []
        import run_manifest
        with mock.patch.object(run_manifest, 'artifact_info', return_value=info), \
                mock.patch.object(platform, 'controller_input', return_value=boot), \
                mock.patch.dict(platform.CONFIG['inputs']['deck-boot-target']['files'], {'boot.return': boot['policy_sha256']}), \
                mock.patch.object(platform, 'say', side_effect=said.append), \
                mock.patch.object(platform, 'gpuq', side_effect=AssertionError('no lease in a dry run')), \
                mock.patch.object(platform.subprocess, 'Popen', side_effect=AssertionError('nothing starts')):
            platform.dry_run('deck', 'install')
            platform.dry_run('deck', 'run', 600)
            self.assertTrue(any('EFI/DROSS/SD-PRODUCTION.EFI' in line for line in said))
            self.assertTrue(any('deck_boot_target.py' in line and '--hold-seconds 600' in line for line in said))
            # A build whose image changed on the builder, or a boot target for another boot.return, stops it.
            with mock.patch.object(run_manifest, 'artifact_info', return_value={**info, 'sha256': '3'*64}), \
                    self.assertRaises(SystemExit):
                platform.dry_run('deck', 'install')
            with mock.patch.dict(platform.CONFIG['inputs']['deck-boot-target']['files'], {'boot.return': '4'*64}), \
                    self.assertRaises(SystemExit):
                platform.dry_run('deck', 'install')

    def test_controller_input_comes_from_the_builder_store_by_hash(self):
        data = b'{"format": "dross-boot-target-v1"}'
        digest = hashlib.sha256(data).hexdigest()
        builder_store = self.state/'builder-store'
        (builder_store/'sha256').mkdir(parents=True)
        (builder_store/'sha256'/digest).write_bytes(data)
        real = subprocess.run
        fake_scp = lambda argv, **kw: real(['cp', str(argv[-2]).split(':', 1)[-1], str(argv[-1])], check=True)
        inputs = {'deck-boot-target': {'files': {'boot-target.json': digest}}}
        with mock.patch.dict(platform.CONFIG['inputs'], inputs), \
                mock.patch.dict(platform.CONFIG['builders']['voyage'], input_store=str(builder_store)), \
                mock.patch.dict(os.environ, {'DROSS_INPUT_STORE': str(self.state/'store')}), \
                mock.patch.object(platform.subprocess, 'run', side_effect=fake_scp):
            self.assertEqual(platform.controller_input('deck', 'deck-boot-target', 'boot-target.json'),
                             {'format': 'dross-boot-target-v1'})
            self.assertTrue((self.state/'store/sha256'/digest).exists())
            with self.assertRaises(SystemExit):
                platform.controller_input('indite', 'deck-boot-target', 'boot-target.json')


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


VAIO_ARTIFACTS = {name: {'bytes': 1, 'sha256': str(n)*64} for n, name in enumerate((*platform.VAIO_FILES, platform.VAIO_DATA))}


# What XP's `ipconfig /all` says on the VAIO (abridged): the RTL8139 with no cable, the USB adapter on the cable.
IPCONFIG = '''Windows IP Configuration\r
\r
        Host Name . . . . . . . . . . . . : vaio\r
\r
Ethernet adapter Local Area Connection:\r
\r
        Media State . . . . . . . . . . . : Media disconnected\r
        Physical Address. . . . . . . . . : 08-00-46-47-38-DD\r
\r
Ethernet adapter Local Area Connection 5:\r
\r
        Description . . . . . . . . . . . : ASIX AX88179 USB 3.0 to Gigabit Ethernet Adapter #2\r
        Physical Address. . . . . . . . . : F8-E4-3B-EA-49-BB\r
        IP Address. . . . . . . . . . . . : 192.168.77.2\r
'''


class Vaio(unittest.TestCase):
    """The VAIO beside XP (install and run "vaio-xp"): through vaio/xp.py over the cable, nobody at its keyboard."""
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.state = Path(self.dir.name)
        self.patch = mock.patch.object(platform, 'STATE', self.state)
        self.patch.start()
        self.method = mock.patch.dict(platform.TARGETS['vaio'], {'install': 'vaio-xp', 'run': 'vaio-xp'})
        self.method.start()

    def tearDown(self):
        self.method.stop()
        self.patch.stop()
        self.dir.cleanup()

    def built(self, artifacts):
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage.tdf.sh:/b/x',
                                                     'image': {'artifacts': artifacts}})

    def test_install_without_grubs_loader_says_what_is_missing_and_changes_nothing(self):
        self.built({k: v for k, v in VAIO_ARTIFACTS.items() if not k.startswith('g2ldr')})
        with mock.patch.object(platform, 'run') as command, self.assertRaises(SystemExit) as raised:
            platform.install('vaio')
        self.assertIn('g2ldr or g2ldr.mbr', str(raised.exception))
        self.assertIn('i586/grub.py', str(raised.exception))
        self.assertIn('Nothing on the VAIO was changed', str(raised.exception))
        command.assert_not_called()
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_install_checks_each_file_then_runs_xp_install(self):
        self.built(VAIO_ARTIFACTS)
        digests = iter(v['sha256'] for v in VAIO_ARTIFACTS.values())
        with mock.patch.object(platform, 'run') as command, \
                mock.patch('pinned.file_sha256', side_effect=lambda path: next(digests)):
            platform.install('vaio')
        calls = [c.args[0] for c in command.call_args_list]
        self.assertEqual([c[0] for c in calls[:5]], ['scp']*5)
        self.assertEqual(calls[5][1:3], [platform.VAIO/'xp.py', 'install'])
        self.assertEqual([Path(f).name for f in calls[5][3:7]], list(platform.VAIO_FILES))
        # The data disk, which xp.py puts only where C: has none.
        self.assertEqual(calls[5][7], '--data')
        self.assertEqual(Path(calls[5][8]).name, 'data.img')
        self.assertEqual(json.loads((self.state/'vaio/installed.json').read_text())['source'], SHA)

    def test_install_dry_run_checks_each_file_and_sends_nothing_over_the_cable(self):
        self.built(VAIO_ARTIFACTS)
        digests = iter(v['sha256'] for v in VAIO_ARTIFACTS.values())
        said = []
        with mock.patch.object(platform, 'run') as command, mock.patch.object(platform, 'say', said.append), \
                mock.patch('pinned.file_sha256', side_effect=lambda path: next(digests)):
            platform.main(['install', 'vaio', '--dry-run'])
        self.assertEqual([c.args[0][0] for c in command.call_args_list], ['scp']*5)
        self.assertTrue(any('would run' in line and 'xp.py install' in line for line in said))
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_install_refuses_a_file_the_build_did_not_record(self):
        self.built(VAIO_ARTIFACTS)
        with mock.patch.object(platform, 'run') as command, mock.patch('pinned.file_sha256', return_value='f'*64), \
                self.assertRaises(SystemExit) as raised:
            platform.install('vaio')
        self.assertIn('nothing was installed', str(raised.exception))
        self.assertEqual(len(command.call_args_list), 1)

    def test_run_needs_this_build_installed(self):
        self.built(VAIO_ARTIFACTS)
        with mock.patch.object(platform, 'run') as command, self.assertRaises(SystemExit) as raised:
            platform.run_target('vaio', 60)
        self.assertIn('cargo xtask install vaio', str(raised.exception))
        command.assert_not_called()

    def vaio_modules(self):
        sys.path.insert(0, str(platform.VAIO))
        import cable_dhcp
        import xp
        return xp, cable_dhcp

    def test_run_starts_one_run_and_waits_for_dross_on_ssh(self):
        self.built(VAIO_ARTIFACTS)
        platform.save(self.state/'vaio/installed.json', {'source': SHA})
        xp, cable_dhcp = self.vaio_modules()
        said, server = [], mock.MagicMock(error=None)
        server.__enter__.return_value = server
        with mock.patch.object(platform, 'say', said.append), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(xp, 'connect') as connect, mock.patch.object(xp, 'start', return_value=0.0) as start, \
                mock.patch.object(cable_dhcp, 'Server', return_value=server) as serving, \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY') as fetch, \
                mock.patch.object(platform, 'vaio_answers', side_effect=[False, True]), \
                mock.patch.object(platform, 'xp_answers', return_value=False), \
                mock.patch.object(platform.time, 'monotonic', return_value=200.0), \
                mock.patch.object(xp, 'size', return_value=1) as size, \
                mock.patch.object(type(xp.RESTART_DRIVER_BUILT), 'is_file', return_value=True):
            connect.return_value.run.return_value = (IPCONFIG, 0)
            platform.run_target('vaio', 60)
        # C:'s kernel and bundle checked against the build's before GRUB is asked for the run.
        self.assertEqual([c.args[1] for c in size.call_args_list], [xp.FILES['kernel'], xp.FILES['bundle']])
        # DHCP for the cable's adapter alone, its MAC from XP's ipconfig.
        self.assertEqual(serving.call_args.kwargs['clients'], {'f8:e4:3b:ea:49:bb'})
        # The build's own key, from beside its image; the kernel and bundle `install` put there; no watchdog.
        self.assertEqual(fetch.call_args.args[0], ['ssh', 'voyage.tdf.sh', 'cat /b/x/ssh-client'])
        self.assertEqual(start.call_args.args[1:3], (None, None))
        self.assertEqual(start.call_args.kwargs['watchdog_minutes'], 0)
        connect.return_value.close.assert_called_once()
        session = platform.active_session('vaio')
        self.assertEqual((session['run'], session['address'], session['ready_seconds']), ('vaio-xp', xp.HOST, 200))
        key = Path(session['ssh_key'])
        self.assertEqual((key.read_bytes(), key.stat().st_mode & 0o777), (b'KEY', 0o600))
        self.assertTrue(any(line.startswith('vaio: ready') and 'ssh -i' in line for line in said))

    def test_run_that_ends_in_xp_says_so_and_ends_the_session(self):
        self.built(VAIO_ARTIFACTS)
        platform.save(self.state/'vaio/installed.json', {'source': SHA})
        xp, cable_dhcp = self.vaio_modules()
        server = mock.MagicMock(error=None)
        server.__enter__.return_value = server
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(xp, 'connect', return_value=mock.Mock(run=mock.Mock(return_value=(IPCONFIG, 0)))), \
                mock.patch.object(xp, 'start', return_value=0.0), \
                mock.patch.object(cable_dhcp, 'Server', return_value=server), \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY'), \
                mock.patch.object(platform, 'vaio_answers', return_value=False), \
                mock.patch.object(platform, 'xp_answers', return_value=True), \
                mock.patch.object(xp, 'size', return_value=1), \
                mock.patch.object(type(xp.RESTART_DRIVER_BUILT), 'is_file', return_value=True), \
                self.assertRaises(SystemExit) as raised:
            platform.run_target('vaio', 60)
        self.assertIn('XP answers on the cable again', str(raised.exception))
        self.assertIsNone(platform.active_session('vaio'))

    def test_run_refuses_when_c_holds_another_kernel(self):
        # A kit put by an older xp.py `boot` over the installed desktop: GRUB's run would start the kit.
        self.built(VAIO_ARTIFACTS)
        platform.save(self.state/'vaio/installed.json', {'source': SHA})
        xp, _ = self.vaio_modules()
        with mock.patch.object(platform, 'say'), \
                mock.patch.object(xp, 'connect', return_value=mock.Mock(run=mock.Mock(return_value=(IPCONFIG, 0)))), \
                mock.patch.object(xp, 'start') as start, \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY'), \
                mock.patch.object(xp, 'size', side_effect=[1, 5_000_000]), \
                mock.patch.object(type(xp.RESTART_DRIVER_BUILT), 'is_file', return_value=True), \
                self.assertRaises(SystemExit) as raised:
            platform.run_target('vaio', 60)
        self.assertIn('C:\\dross\\bundle has 5000000 bytes', str(raised.exception))
        start.assert_not_called()
        self.assertIsNone(platform.active_session('vaio'))

    def test_a_refused_telnet_is_not_xp_back_from_the_run(self):
        # XP's stack refuses telnet's port through a long shutdown: only a connection says XP came back.
        self.vaio_modules()
        with mock.patch('socket.create_connection', side_effect=ConnectionRefusedError):
            self.assertTrue(platform.xp_answers())
            self.assertFalse(platform.xp_answers(refused=False))
        with mock.patch('socket.create_connection', side_effect=TimeoutError):
            self.assertFalse(platform.xp_answers(refused=False))

    def session(self):
        out = self.state/'vaio/sessions/s'
        out.mkdir(parents=True)
        platform.save(self.state/'vaio/session.json', {'out': str(out), 'source': SHA, 'run': 'vaio-xp',
                                                       'started_utc': 'now', 'address': '192.168.77.2',
                                                       'ssh_key': str(out/'ssh-client')})
        return out

    def test_stop_reboots_over_ssh_and_waits_for_xp(self):
        out = self.session()
        xp, _ = self.vaio_modules()
        said = []
        with mock.patch.object(platform, 'say', said.append), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')) \
                as ssh, mock.patch.object(xp, 'back', return_value=(True, 131.0)):
            platform.stop('vaio')
        command = ssh.call_args.args[0]
        self.assertEqual((command[0], command[-2:]), ('ssh', ['root@192.168.77.2', 'reboot']))
        self.assertIsNone(platform.active_session('vaio'))
        result = json.loads((out/'result.json').read_text())
        self.assertEqual((result['reboot_sent'], result['xp_answered'], result['xp_away_seconds']), (True, True, 131))
        self.assertTrue(any('XP is back' in line for line in said))

    def test_stop_counts_a_connection_cut_by_the_switch_off_as_the_reboot(self):
        out = self.session()
        xp, _ = self.vaio_modules()
        said = []
        with mock.patch.object(platform, 'say', said.append), \
                mock.patch.object(platform.subprocess, 'run',
                                  side_effect=platform.subprocess.TimeoutExpired(['ssh'], 30)), \
                mock.patch.object(platform, 'vaio_answers', return_value=False), \
                mock.patch.object(xp, 'back', return_value=(True, 140.0)):
            platform.stop('vaio')
        self.assertTrue(any('reboot sent' in line for line in said))
        self.assertTrue(json.loads((out/'result.json').read_text())['reboot_sent'])
        self.assertIn('the reboot was taken', (out/'end-request.log').read_text())

    def test_stop_without_ssh_says_how_at_the_machine(self):
        out = self.session()
        xp, _ = self.vaio_modules()
        said = []
        with mock.patch.object(platform, 'say', said.append), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=255, stdout='',
                                                                                     stderr='timed out')), \
                mock.patch.object(platform, 'vaio_answers', return_value=True), \
                mock.patch.object(xp, 'back', side_effect=RuntimeError('XP is not back after 10 minutes')), \
                self.assertRaises(SystemExit) as raised:
            platform.stop('vaio')
        self.assertTrue(any('power menu' in line for line in said))
        self.assertIn('XP is not back', str(raised.exception))
        self.assertIsNone(platform.active_session('vaio'))
        self.assertFalse(json.loads((out/'result.json').read_text())['xp_answered'])


VAIO_DROSS = {name: {'bytes': 1 << 20, 'sha256': str(n)*64} for n, name in enumerate(platform.VAIO_DROSS_FILES)}
BOOT = VAIO_DROSS['boot.bin']['sha256']
OLD = 'a'*64


def slots(slot='boot', boot=OLD, previous=None, trial=None, rollback=False):
    """boot-update's report, as boot_slots::update::report writes it."""
    image = lambda sha: f'{1 << 20} {sha}' if sha else 'none'
    return (f'slot {slot}\nboot {image(boot)}\nprevious {image(previous)}\ntrial {trial or "none"}\n'
            f'rollback {"yes" if rollback else "no"}\n')


def state(uptime, report, result=''):
    return {'uptime': uptime, 'slots': platform.parse_slots(report) if report else None, 'result': result,
            'updating': False}


class VaioDross(unittest.TestCase):
    """The VAIO with Dross resident on D: (install and run "vaio-dross"): boot slots over SSH, XP out of the loop."""
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.state = Path(self.dir.name)
        self.patch = mock.patch.object(platform, 'STATE', self.state)
        self.patch.start()
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage.tdf.sh:/b/x',
                                                     'image': {'artifacts': VAIO_DROSS}})
        sys.path.insert(0, str(platform.DROSS/'desktop/tools'))
        import ship_boot
        self.ship_boot = ship_boot

    def tearDown(self):
        self.patch.stop()
        self.dir.cleanup()

    def test_slots_report_reads_as_boot_update_writes_it(self):
        report = platform.parse_slots(slots('trial', BOOT, OLD, f'{BOOT}-7'))
        self.assertEqual(report, {'slot': 'trial', 'boot': (1 << 20, BOOT), 'previous': (1 << 20, OLD),
                                  'trial': f'{BOOT}-7', 'rollback': False})
        self.assertEqual(platform.next_image(report), BOOT)
        self.assertEqual(platform.next_image(platform.parse_slots(slots(boot=BOOT, previous=OLD, rollback=True))), OLD)
        with self.assertRaises(ValueError):
            platform.parse_slots('slot boot\n')

    def test_the_vaio_build_exports_what_install_takes(self):
        # 2026-12-12, on the machine: xtask copied only g2ldr and g2ldr.mbr out of build-graph.py's directory, so the
        # build had no boot.bin and `install` nothing to send. Every file either install method fetches must be one of
        # the image's artifacts as xtask's vaio() exports them for the machine (not vaio-vm).
        import re
        source = (platform.DROSS/'xtask/src/main.rs').read_text()
        body = source[source.index('fn vaio(b: &mut Build'):]
        body = body[:body.index('\n}\n')]
        machine = re.search(r'if platform == "vaio-vm" \{ &\[[^\]]*\] \} else \{ &\[([^\]]*)\] \}', ' '.join(body.split()))
        common = re.search(r'for name in \[([^\]]*)\]\.iter\(\)\.chain\(disk\)', ' '.join(body.split()))
        self.assertTrue(machine and common, "xtask's vaio() no longer reads as this test expects: update the test")
        exported = set(re.findall(r'"([^"]+)"', common.group(1) + machine.group(1)))
        for method, files in (('vaio-dross', platform.VAIO_DROSS_FILES),
                              ('vaio-xp', (*platform.VAIO_FILES, platform.VAIO_DATA))):
            self.assertLessEqual(set(files), exported, f'{method} takes files the vaio build does not export')
        # And the record install checks against: the build's artifacts by name, from those exported paths.
        self.assertIn('artifacts.push(dest)', body)

    def test_the_report_format_is_boot_updates(self):
        source = (platform.DROSS/'user/boot-slots/src/update.rs').read_text()
        self.assertIn('"slot {}\\nboot {}\\nprevious {}\\ntrial {}\\nrollback {}\\n"', source)

    def install(self, states, **patches):
        digests = iter(v['sha256'] for v in VAIO_DROSS.values())
        with mock.patch.object(platform, 'run') as command, mock.patch.object(platform, 'say'), \
                mock.patch('pinned.file_sha256', side_effect=lambda path: next(digests)), \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY'), \
                mock.patch.object(platform, 'vaio_state', side_effect=states), \
                mock.patch.object(self.ship_boot, 'ship_boot', return_value=f'installed {BOOT} trial: Status {{}}',
                                  side_effect=patches.get('ship')) \
                as ship, mock.patch.object(platform, 'vaio_port', side_effect=patches.get('ports', ['silent']*3)), \
                mock.patch.object(platform, 'ship_disk_programs', return_value='9'*32) as programs, \
                mock.patch.object(platform, 'prune_disk_programs') as prune:
            self.programs, self.prune, self.ship = programs, prune, ship
            platform.install('vaio')
        return command, ship

    def test_install_sends_boot_bin_as_a_trial_over_ssh(self):
        command, ship = self.install([state(100, slots()), state(130, slots('boot', BOOT, OLD, f'{BOOT}-2'))])
        self.assertEqual([c.args[0][0] for c in command.call_args_list], ['scp']*4)
        # The image's disk programs before its boot.bin; afterwards only the trial's and the previous image's stay.
        self.assertEqual(self.programs.call_args.args[2], BOOT)
        # Room for the boot.bin beside them; under pressure the running image's programs are the ones kept.
        self.assertEqual(self.programs.call_args.kwargs, {'room': VAIO_DROSS['boot.bin']['bytes'], 'keep': {OLD}})
        self.prune.assert_called_once_with('vaio', {BOOT, OLD})
        args, kwargs = ship.call_args
        self.assertEqual((args[0], args[1], Path(args[2]).name), ('root@192.168.77.2', 'vaio', 'boot.bin'))
        self.assertTrue(kwargs['trial'] and kwargs['stream'] and not kwargs['restart_after'])
        # The build's key, kept beside the earlier ones: the running image may be an older build's.
        key = kwargs['key'][0]
        self.assertEqual((key.read_bytes(), key.stat().st_mode & 0o777, key.parent), (b'KEY', 0o600, self.state/'vaio/keys'))
        installed = json.loads((self.state/'vaio/installed.json').read_text())
        self.assertEqual((installed['source'], installed['target'], installed['method'], installed['boot_sha256'],
                          installed['trial'], installed['previous_sha256']),
                         (SHA, 'vaio', 'vaio-dross', BOOT, f'{BOOT}-2', OLD))

    def test_writer_install_requires_exact_finished_resident_guardian(self):
        name = 'vaio-cms-writer-withheld'
        guardian_source = '2'*40
        guardian_build = {'source': guardian_source, 'directory': 'voyage:/guardian',
                          'image': {'artifacts': {'boot.bin': {'sha256': OLD}}}}
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage.tdf.sh:/b/x',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio-cms-guardian/build.json', guardian_build)
        platform.save(self.state/'vaio/installed.json', {'source': guardian_source, 'target': 'vaio-cms-guardian',
                                                        'method': 'vaio-dross', 'boot_sha256': OLD})
        digests = iter(v['sha256'] for v in VAIO_DROSS.values())
        before = state(100, slots('boot', OLD, BOOT))
        with mock.patch.object(platform, 'run'), mock.patch('pinned.file_sha256', side_effect=lambda path: next(digests)), \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY'), \
                mock.patch.object(platform, 'vaio_state', return_value=before), \
                mock.patch.object(platform, 'latest_safe_session', return_value=None), \
                mock.patch.object(platform, 'ship_disk_programs'), mock.patch.object(self.ship_boot, 'ship_boot') as ship, \
                self.assertRaisesRegex(SystemExit, 'no finished resident guardian session'):
            platform.install(name)
        ship.assert_not_called()

    def test_install_waits_for_the_slots_report_that_follows_the_result(self):
        # boot-update's result comes before its report: the first read still shows the slots as they were.
        with mock.patch.object(platform.time, 'sleep'):
            self.install([state(100, slots()), state(120, slots()), state(125, slots()),
                          state(130, slots('boot', BOOT, OLD, f'{BOOT}-2'))])
        installed = json.loads((self.state/'vaio/installed.json').read_text())
        self.assertEqual(installed['trial'], f'{BOOT}-2')

    def test_install_stops_at_boot_updates_refusal_and_says_why(self):
        # The slim image pager's refusal: a second install in one start would remove the image being paged from.
        why = ('this start already installed an image, and another install would remove the running one from the slots.'
               ' Run the installed trial first: cargo xtask run vaio')
        refused = self.ship_boot.NotInstalled(f'failed {BOOT} trial: not installed: {why}')
        with mock.patch.object(platform, 'vaio_restart') as restart, mock.patch.object(platform, 'dross_command') as remote, \
                self.assertRaises(SystemExit) as raised:
            # Even if the controller saw settled slots, boot-update's own check is authoritative.
            self.install([state(100, slots())],
                         ship=refused)
        self.assertEqual(str(raised.exception), f'vaio: {why}')
        self.assertEqual(raised.exception.code, f'vaio: {why}')
        # Once, and no restart: the machine stays as it was.
        self.assertEqual(self.ship.call_count, 1)
        restart.assert_not_called()
        remote.assert_not_called()
        self.prune.assert_not_called()
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_late_copy_blocks_a_replacement_and_restart_even_after_pending_is_taken(self):
        with mock.patch.object(platform, 'dross_command', return_value=(0, f'100\n--\nbusy\n--\n{slots()}--\n')) as read:
            before = platform.vaio_state('vaio')
        self.assertIn('/update/boot.bin', read.call_args.args[1])
        self.assertTrue(before['updating'])
        with self.assertRaisesRegex(SystemExit, 'still has a staged image'):
            self.install([before])
        self.programs.assert_not_called()
        self.ship.assert_not_called()
        self.installed()
        with mock.patch.object(platform, 'vaio_state', return_value=before), \
                mock.patch.object(platform, 'vaio_restart') as restart:
            with self.assertRaisesRegex(SystemExit, 'Refusing'):
                platform.stop_vaio_dross('vaio', {'out': str(self.state)})
            with self.assertRaisesRegex(SystemExit, 'still has a staged image'):
                platform.vaio_to_xp('vaio')
            restart.assert_not_called()
        self.assertFalse((self.state/'result.json').exists())

    def test_missing_result_does_not_claim_rollback_or_retry(self):
        with self.assertRaisesRegex(SystemExit, 'Installation status unknown'):
            self.install([state(100, slots())], ship=self.ship_boot.NotInstalled(''))
        self.assertEqual(self.ship.call_count, 1)
        self.assertGreater(self.ship.call_args.kwargs['result_wait'], 600)
        self.prune.assert_not_called()
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_second_install_with_a_pending_trial_sends_nothing(self):
        with self.assertRaisesRegex(SystemExit, 'another trial or rollback is pending'):
            self.install([state(100, slots('boot', 'c'*64, OLD, f'{"c"*64}-2'))])
        self.ship.assert_not_called()
        self.programs.assert_not_called()
        self.prune.assert_not_called()

    def test_install_dry_run_checks_the_files_and_touches_nothing_on_the_vaio(self):
        said = []
        digests = iter(v['sha256'] for v in VAIO_DROSS.values())
        with mock.patch.object(platform, 'run') as command, mock.patch.object(platform, 'say', said.append), \
                mock.patch('pinned.file_sha256', side_effect=lambda path: next(digests)), \
                mock.patch.object(platform.subprocess, 'check_output', return_value=b'KEY'), \
                mock.patch.object(platform, 'vaio_state') as reads, \
                mock.patch.object(platform, 'read_disk_programs', return_value=('9'*32, {'8'*64: b'x'}, b'')), \
                mock.patch.object(platform, 'dross_command') as remote, \
                mock.patch.object(self.ship_boot, 'ship_boot') as ship:
            platform.main(['install', 'vaio', '--dry-run'])
        self.assertEqual([c.args[0][0] for c in command.call_args_list], ['scp']*4)
        remote.assert_not_called()
        reads.assert_not_called()
        ship.assert_not_called()
        self.assertTrue(any('would read the slots' in line for line in said))
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_install_with_only_xp_answering_says_how_to_set_d_up(self):
        with self.assertRaises(SystemExit) as raised:
            self.install([None], ports=['refused', 'open'])
        self.assertIn('python3 vaio/xp.py resident', str(raised.exception))
        self.assertIn('python3 vaio/xp.py restart', str(raised.exception))
        self.assertFalse((self.state/'vaio/installed.json').exists())

    def test_install_refuses_during_an_unconfirmed_trial(self):
        with self.assertRaises(SystemExit) as raised:
            self.install([state(100, slots('trial', OLD, 'b'*64, f'{OLD}-1'), 'trial not confirmed: ...')])
        self.assertIn('trial boot-update has not confirmed', str(raised.exception))

    def test_install_refuses_a_start_not_from_the_slots(self):
        # A kit (vaio/xp.py boot) runs from C:\\dross\\kit.kernel: boot-update writes no report there.
        with self.assertRaises(SystemExit) as raised:
            self.install([state(100, None)])
        self.assertIn('not running from D:', str(raised.exception))

    def installed(self, trial=f'{BOOT}-2', target='vaio'):
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': target, 'method': 'vaio-dross',
                                                         'boot_sha256': BOOT, 'trial': trial,
                                                         'previous_sha256': OLD})

    def run_vaio(self, states, desktop=None):
        # Same ready markers as on the machine, with this test build's SHA.
        if desktop is None:
            desktop = HALLOW_LOG.replace('4f2c3671993368f94f1571b3e7f1a3249606af4a', SHA)
        def command(_name, line, **kwargs):
            return (0, desktop if '/dev/kmsg' in line else 'log\n')
        clock = iter(range(0, 100000, 7))
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(platform.time, 'monotonic', side_effect=lambda: next(clock)), \
                mock.patch.object(platform, 'vaio_state', side_effect=states), \
                mock.patch.object(platform, 'dross_command', side_effect=command) as read_cmd, \
                mock.patch.object(platform, 'vaio_port', return_value='silent'), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')) \
                as ssh:
            self.ssh, self.command = ssh, read_cmd
            platform.run_target('vaio', 60)
        return ssh, read_cmd

    def test_run_is_ready_once_the_trial_is_confirmed(self):
        self.installed()
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        confirmed = state(80, slots('trial', BOOT, OLD), f'confirmed: ... (sha256 {BOOT})')
        ssh, _ = self.run_vaio([before, None, confirmed])
        self.assertEqual(ssh.call_args.args[0][-1], 'reboot')
        session = platform.active_session('vaio')
        self.assertEqual((session['run'], session['boot_sha256']), ('vaio-dross', BOOT))
        self.assertIn('ready_seconds', session)

    def test_confirmed_slot_without_terminal_is_not_a_ready_desktop(self):
        self.installed()
        before = state(500, slots('boot', BOOT, OLD))
        after = state(80, slots('boot', BOOT, OLD))
        with self.assertRaisesRegex(SystemExit, 'missing: launcher: started oscar-term'):
            self.run_vaio([before, None, after], desktop='launcher: lists terminal')
        session = platform.active_session('vaio')
        self.assertNotIn('ready_seconds', session)
        self.assertEqual((Path(session['out'])/'desktop.log').read_text(), 'launcher: lists terminal')

    def test_run_refuses_when_the_next_start_is_not_the_installed_build(self):
        # Something else was installed since (another controller, or by hand): the slots name another image.
        self.installed()
        with self.assertRaises(SystemExit) as raised:
            self.run_vaio([state(500, slots('boot', 'c'*64, BOOT, 'c'*64+'-3'))])
        self.assertIn('not the installed', str(raised.exception))
        self.assertIsNone(platform.active_session('vaio'))

    def test_run_of_a_trial_that_never_boots_ok_reports_the_previous_image_and_logs(self):
        self.installed()
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        unconfirmed = state(160, slots('trial', BOOT, OLD, f'{BOOT}-2'), 'trial not confirmed: init never reported booted OK')
        reverted = state(90, slots('previous', OLD, None), 'trial failed: stage 1 went back to the previous image')
        with self.assertRaises(SystemExit) as raised:
            _, command = self.run_vaio([before, unconfirmed, reverted])
        self.assertIn('did not boot OK', str(raised.exception))
        self.assertIn('previous image', str(raised.exception))
        self.assertIsNone(platform.active_session('vaio'))
        out = next((self.state/'vaio/sessions').iterdir())
        self.assertEqual((out/'kernel.1.log').read_text(), 'log\n')
        self.assertEqual(json.loads((out/'result.json').read_text())['error'], 'trial failed')

    def test_a_trial_that_restarts_itself_unconfirmed_is_followed_to_the_previous_image(self):
        # boot-update's restart after "not confirmed" can come between two readings: Dross is gone, then the previous
        # image answers, already up. The new start is told by its uptime below the trial's last; no report is removed.
        self.installed()
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        starting = state(40, slots('trial', BOOT, OLD, f'{BOOT}-2'), 'a trial start; confirming when init reports booted OK')
        reverted = state(30, slots('previous', OLD, None), 'trial failed: stage 1 went back to the previous image')
        unconfirmed = state(160, slots('trial', BOOT, OLD, f'{BOOT}-2'), 'trial not confirmed: init never reported booted OK')
        for readings in ([before, None, starting, None, reverted, reverted], [before, None, starting, unconfirmed, reverted]):
            for session in (self.state/'vaio/sessions').glob('*'):
                session.rename(session.with_name(session.name + '-earlier'))
            with self.assertRaises(SystemExit) as raised:
                self.run_vaio(readings)
            self.assertIn('did not boot OK: the VAIO is back on its previous image', str(raised.exception))
            # Only the reboot's own removal, before the trial start: one after "not confirmed" could take the previous
            # image's report, written as it started.
            removals = [c for c in self.command.call_args_list if 'rm -f' in c.args[1]]
            self.assertEqual(len(removals), 1)

    def test_a_reading_across_the_restart_with_the_trials_report_is_not_the_previous_images(self):
        # boot-update restarted the machine quickly: a reading taken across it came from the next start, its report
        # and result still the trial's. Only that start's own report, once written, ends the wait.
        self.installed()
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        starting = state(150, slots('trial', BOOT, OLD, f'{BOOT}-2'), 'a trial start; confirming when init reports booted OK')
        stale = state(30, slots('trial', BOOT, OLD, f'{BOOT}-2'), 'trial not confirmed: init never reported booted OK')
        reverted = state(41, slots('previous', OLD, None), 'trial failed: stage 1 went back to the previous image')
        with self.assertRaises(SystemExit) as raised:
            self.run_vaio([before, None, starting, stale, stale, reverted, reverted])
        self.assertIn('did not boot OK: the VAIO is back on its previous image', str(raised.exception))

    def test_to_xp_marks_the_slots_then_restarts_and_waits_for_xp(self):
        commands = []

        def command(name, line, timeout=60):
            commands.append(line)
            return (0, 'other once: the next start is the other system\'s (request 3)\n' if line.startswith('cat') else '')
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(platform, 'vaio_state', return_value=state(100, slots())), \
                mock.patch.object(platform, 'dross_command', side_effect=command), \
                mock.patch.object(platform, 'xp_telnet_answers', side_effect=[False, True]), \
                mock.patch.object(platform.subprocess, 'run') as ssh:
            platform.vaio_to_xp('vaio')
        self.assertIn('echo xp > /disk/.dross-boot/update/other-once', commands[0])
        self.assertTrue(commands[0].endswith('initctl restart boot-update'))
        self.assertEqual(ssh.call_args.args[0][-1], 'reboot')

    def test_to_xp_ends_a_running_session_with_its_one_restart(self):
        self.installed()
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        confirmed = state(80, slots('trial', BOOT, OLD), f'confirmed: ... (sha256 {BOOT})')
        self.run_vaio([before, None, confirmed])
        out = Path(platform.active_session('vaio')['out'])

        def command(name, line, timeout=60):
            return (0, 'other once: the next start is the other system\'s (request 3)\n' if line.startswith('cat') else '')
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(platform, 'vaio_state', return_value=state(100, slots())), \
                mock.patch.object(platform, 'dross_command', side_effect=command), \
                mock.patch.object(platform, 'xp_telnet_answers', side_effect=[False, True]), \
                mock.patch.object(platform.subprocess, 'run') as ssh:
            platform.vaio_to_xp('vaio')
        # One restart, and the session is over, recorded as gone to XP.
        self.assertEqual([c.args[0][-1] for c in ssh.call_args_list], ['reboot'])
        self.assertIsNone(platform.active_session('vaio'))
        result = json.loads((out/'result.json').read_text())
        self.assertEqual((result['phase'], result['went_to']), ('finished', 'xp'))

    def test_to_xp_refuses_during_an_unconfirmed_trial(self):
        with mock.patch.object(platform, 'vaio_state', return_value=state(100, slots('trial', BOOT, OLD, f'{BOOT}-2'))), \
                mock.patch.object(platform, 'dross_command') as command, self.assertRaises(SystemExit):
            platform.vaio_to_xp('vaio')
        command.assert_not_called()

    def test_stop_restarts_into_the_installed_build(self):
        self.installed()
        out = self.state/'vaio/sessions/s'
        out.mkdir(parents=True)
        platform.save(self.state/'vaio/session.json', {'out': str(out), 'source': SHA, 'run': 'vaio-dross',
                                                       'started_utc': 'now', 'boot_sha256': BOOT})
        clock = iter(range(0, 100000, 7))
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(platform.time, 'monotonic', side_effect=lambda: next(clock)), \
                mock.patch.object(platform, 'vaio_state', side_effect=[state(900, slots('trial', BOOT, OLD)),
                                                                       state(70, slots('boot', BOOT, OLD))]), \
                mock.patch.object(platform, 'dross_command', return_value=(0, '')), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')):
            platform.stop('vaio')
        result = json.loads((out/'result.json').read_text())
        self.assertEqual((result['error'], result['slots']['slot']), (None, 'boot'))
        self.assertIsNone(platform.active_session('vaio'))

    def test_resident_stop_retains_custody_for_pending_or_updating_state(self):
        for label, after in [
            ('trial', state(70, slots('trial', BOOT, OLD, f'{BOOT}-2'))),
            ('rollback', state(70, slots('boot', BOOT, OLD, rollback=True))),
            ('updating', dict(state(70, slots('boot', BOOT, OLD)), updating=True)),
        ]:
            with self.subTest(label):
                out = self.state/f'vaio/sessions/{label}'
                out.mkdir(parents=True)
                session = {'out': str(out), 'source': SHA, 'run': 'vaio-dross',
                           'started_utc': 'now', 'boot_sha256': BOOT}
                platform.save(self.state/'vaio/session.json', session)
                before = state(900, slots('boot', BOOT, OLD))
                with mock.patch.object(platform, 'vaio_state', return_value=before), \
                        mock.patch.object(platform, 'vaio_restart', return_value=(after, 70)), \
                        self.assertRaisesRegex(SystemExit, 'custody is retained'):
                    platform.stop_vaio_dross('vaio', session)
                self.assertEqual(platform.active_session('vaio'), session)
                self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])

    def test_uncertain_resident_stop_retains_session_custody(self):
        out = self.state/'vaio/sessions/uncertain'
        out.mkdir(parents=True)
        session = {'out': str(out), 'source': SHA, 'run': 'vaio-dross',
                   'started_utc': 'now', 'boot_sha256': BOOT}
        platform.save(self.state/'vaio/session.json', session)
        with mock.patch.object(platform, 'vaio_state', return_value=None), \
                mock.patch.object(platform, 'vaio_unreachable', return_value='unreachable'), \
                self.assertRaisesRegex(SystemExit, 'custody is retained'):
            platform.stop_vaio_dross('vaio', session)
        self.assertEqual(platform.active_session('vaio'), session)
        self.assertFalse(json.loads((out/'result.json').read_text())['safe_to_release'])


    def test_a_new_start_is_seen_after_a_young_session_without_ssh_gone(self):
        # QEMU, 2026-12-12: stop 30 s into a trial's session; the reboot's SSH session hung until the machine was back,
        # so SSH was never seen gone, and the new start's uptime (40 s, then 45) was above the old one's at the reboot.
        out = self.state/'out'
        out.mkdir()
        clock = iter(range(0, 100000, 25))
        # Read 50 s after the reboot was sent: the old session still (80 s up); 75 s after: the new start, 40 s up.
        reads = [state(80, slots('trial', BOOT, OLD)), state(40, slots('boot', BOOT, OLD))]
        with mock.patch.object(platform, 'say'), mock.patch.object(platform.time, 'sleep'), \
                mock.patch.object(platform.time, 'monotonic', side_effect=lambda: next(clock)), \
                mock.patch.object(platform, 'vaio_state', side_effect=reads), \
                mock.patch.object(platform, 'dross_command', return_value=(0, '')), \
                mock.patch.object(platform.subprocess, 'run', side_effect=platform.subprocess.TimeoutExpired('ssh', 30)):
            found, seconds = platform.vaio_restart('vaio', out, state(30, slots('trial', BOOT, OLD)))
        self.assertEqual((found['uptime'], found['slots']['slot']), (40, 'boot'))
        self.assertGreater(seconds, 75)
        self.assertIn('no end in 30 s', (out/'end-request.log').read_text())

    def test_guardian_report_validation_is_strict_and_mode_bound(self):
        nonce = '0123456789abcdef0123456789abcdef'
        values = {
            'transmeta_romctl': '1', 'operation': 'rollback-guard', 'guardian_mode': 'qualify',
            'guardian_nonce': nonce, 'guardian_slot': 'trial',
            'flash_commands': '0', 'rom_window_writes': '0',
            'erase_commands': '0', 'program_commands': '0', 'identity_expected': '1',
            'initial_exact': '1', 'running_cms_banner_exact': '1', 'running_cms_recovery': '0',
            'rollback_bios_exact': '1', 'rollback_protected_ranges_exact': '1',
            'rollback_recovery_sha256': 'fdc5fb2b1a8dc5de42c85b85b09df8b59558b883e40fb87e1a758ed4ebac489e',
            'rollback_recovery_exact': '1',
            'candidate_sha256': 'f1af4663df84cb1a746b6d7df0946dddad3c6571e79a59d726e05632eb2c7d8d',
            'candidate_derived_from_recovery': '1', 'candidate_derived_changed_bytes': '24',
            'candidate_hash_exact': '1', 'trial_watchdog': '02000085',
            'trial_watchdog_300s_exact': '1', 'trial_watchdog_safe': '1',
            'rollback_bank0_repeat_equal': '1',
            'rollback_bank1_repeat_equal': '1', 'rollback_bank2_repeat_equal': '1',
            'rollback_bank0_sha256': 'e4c31dba69a994446e15495e503b8632f9101c77fa0d4fd23aed2adb317db74a',
            'rollback_bank2_sha256': 'd5ec9268677132dc677f9fa77d9123adb0becb6b2bb5d150e2278b3acbfb239d',
            'rollback_bank1_outside_sha256': '51dd6081d45501580ea3644489af323e44557df2cbb72c36eb9f2fed219cbac6',
            'rollback_live_sector_stock': '1', 'rollback_live_sector_candidate': '0',
            'rollback_action': 'none-stock', 'rollback_erase_commands': '0',
            'rollback_program_commands': '0', 'a1_final': '06,06,06,06',
            'final_safe': '1', 'confirmed': '1',
        }
        text = '\n'.join(f'{key}={value}' for key, value in values.items()) + '\n'
        self.assertEqual(platform.validate_guardian_report(text, 'qualify', nonce)['confirmed'], '1')
        resident = (text.replace('guardian_mode=qualify', 'guardian_mode=resident')
                    .replace('guardian_slot=trial', 'guardian_slot=boot')
                    .replace('flash_commands=0\nrom_window_writes=0\nerase_commands=0\nprogram_commands=0\n',
                             'flash_commands=fixed-normal-sector-stock-restore-if-needed\nflash_sector=0x0c\n'))
        self.assertEqual(platform.validate_guardian_report(resident, 'resident', nonce)['confirmed'], '1')
        for bad in [text.replace('rom_window_writes=0', 'rom_window_writes=1'),
                    text.replace('guardian_mode=qualify', 'guardian_mode=resident'),
                    text.replace('confirmed=1\n', 'confirmed=1\nconfirmed=1\n'),
                    text.replace('rollback_action=none-stock', 'rollback_action=stock-restored'),
                    text.replace('rollback_action=none-stock', 'rollback_action=none-stock\nrollback_commands=1'),
                    text.replace('\n', '\r\n'), text.replace('\n', '\v', 1), text + 'x' * (32 << 10)]:
            with self.assertRaises(ValueError):
                platform.validate_guardian_report(bad, 'qualify', nonce)
        with self.assertRaises(ValueError):
            platform.validate_guardian_report(text.replace(nonce, '0' * 32), 'qualify', '0' * 32)
        with self.assertRaisesRegex(ValueError, 'contradicts'):
            platform.validate_guardian_report(
                resident.replace('trial_watchdog_300s_exact=1', 'trial_watchdog_300s_exact=0'),
                'resident', nonce)
        with self.assertRaisesRegex(ValueError, 'did not inherit'):
            platform.validate_guardian_report(
                resident.replace('guardian_slot=boot', 'guardian_slot=trial')
                        .replace('trial_watchdog=02000085', 'trial_watchdog=00000080')
                        .replace('trial_watchdog_300s_exact=1', 'trial_watchdog_300s_exact=0'),
                'resident', nonce)
        with self.assertRaisesRegex(ValueError, 'invalid guardian mode'):
            platform.validate_guardian_report(text, 'other', nonce)

    def writer_report(self, nonce):
        values = {
            'transmeta_romctl': '1', 'operation': 'first-write',
            'flash_commands': 'fixed-normal-sector-write-with-stock-rescue', 'flash_sector': '0x0c',
            'restore_value': '0x06', 'writer_mode': 'writer-withheld', 'writer_nonce': nonce,
            'writer_slot': 'trial', 'baseline_bank3_bytes': '524288', 'baseline_bank3_zero': '42512',
            'baseline_bank3_ff': '165295', 'baseline_bank3_fnv1a': '15fd1be7',
            'baseline_bank3_first16': 'f'*32, 'baseline_bank3_last16': 'ea6a5500f0'+'f'*22,
            'baseline_bank3_sha256': 'c41bece0836ac298156e0a4451c681d8715af49c8ea1b2df027e83127c5078ce',
            'baseline_bank3_exact': '1',
        }
        for prefix, vendor, device in [('host', '0x1279', '0x0395'), ('isa', '0x10b9', '0x1533'),
                                        ('pmu', '0x10b9', '0x7101')]:
            values[f'{prefix}_vendor'], values[f'{prefix}_device'] = vendor, device
            for offset in range(0, 0x100, 0x10):
                values[f'{prefix}_{offset:02x}'] = '0'*32
        values.update(host_00='79129503'+'0'*24, host_a0='0006'+'0'*28,
                      isa_00='b9103315'+'0'*24, pmu_00='b9100171'+'0'*24,
                      pmu_c0='0'*24+'85000002', a1_initial='06,06,06,06', identity_expected='1',
                      initial_exact='1', trial_watchdog='02000085', trial_watchdog_300s_exact='1',
                      trial_watchdog_safe='1', write_authorization_exact='0',
                      first_write_refused_before_bank_select='1', rom_window_writes='0', erase_commands='0',
                      program_commands='0', a1_final='06,06,06,06', pci_config_data_writes='0',
                      final_safe='1', confirmed='0')
        return '\n'.join(f'{key}={value}' for key, value in values.items())+'\n'

    def test_authorized_and_restored_receipts_match_full_simulation(self):
        evidence_name = os.environ.get('VAIO_AUTHORIZED_AUDIT_EVIDENCE')
        if not evidence_name:
            self.skipTest('set VAIO_AUTHORIZED_AUDIT_EVIDENCE for independent audit fixtures')
        evidence = Path(evidence_name)
        writer = (evidence/'writer.txt').read_text()
        resident = (evidence/'resident.txt').read_text()
        self.assertEqual(platform.validate_authorized_writer_report(writer, '74'*16)['confirmed'], '1')
        self.assertEqual(platform.validate_guardian_report(
            resident, 'resident', '73'*16, 'stock-restored')['rollback_commands'], '260216')
        with self.assertRaises(ValueError):
            platform.validate_authorized_writer_report(
                writer.replace('first_write_flash_command_writes=260216',
                               'first_write_flash_command_writes=260215'), '74'*16)
        with self.assertRaises(ValueError):
            platform.validate_guardian_report(
                resident.replace('pci_config_data_writes=26', 'pci_config_data_writes=25'),
                'resident', '73'*16, 'stock-restored')

    def test_power_gate_requires_latest_complete_online_sample(self):
        line = ('6,717,2419346110,-;powerd: powerd: ACPI sample Snapshot { valid: 1287, flags: 1280, '
                'started_ns: 2418537628411, finished_ns: 2418544139577, generation: 479, '
                'capacity_percent: 100, voltage_mv: 12548, current_ma: 6, temperature_mc: 0, '
                'full_charge_mah: 0, design_charge_mah: 0 }')
        sample = '2467.25\n--\n'+line+'\n'
        self.assertEqual(platform.parse_vaio_power(sample)['capacity'], 100)
        for bad in [sample.replace('flags: 1280', 'flags: 256'),
                    sample.replace('capacity_percent: 100', 'capacity_percent: 49'),
                    sample.replace('valid: 1287', 'valid: 1285'),
                    sample.replace('generation: 479', 'generation: 0'),
                    sample.replace('finished_ns: 2418544139577', 'finished_ns: 2417544139577'),
                    sample+'powerd: ACPI sample Snapshot { valid: 1287']:
            with self.assertRaises(ValueError):
                platform.parse_vaio_power(bad)

    def test_writer_report_requires_exact_withheld_no_write_evidence(self):
        nonce = '1234567890abcdef1234567890abcdef'
        text = self.writer_report(nonce)
        self.assertEqual(platform.validate_writer_report(text, nonce)['confirmed'], '0')
        for bad in [text.replace('pci_config_data_writes=0', 'pci_config_data_writes=1'),
                    text.replace('write_authorization_exact=0', 'write_authorization_exact=1'),
                    text.replace('program_commands=0', 'program_commands=1'),
                    text.replace('confirmed=0\n', 'first_write_programmed_bytes=1\nconfirmed=0\n'),
                    text.replace('host_a0=0006', 'host_a0=0002')]:
            with self.assertRaises(ValueError):
                platform.validate_writer_report(bad, nonce)

    def test_writer_trial_requires_refusal_then_fresh_resident_stock_report(self):
        name = 'vaio-cms-writer-withheld'
        guardian_source = '2'*40
        platform.save(self.state/'vaio-cms-guardian/build.json', {
            'source': guardian_source, 'directory': 'voyage:/guardian',
            'image': {'artifacts': {'boot.bin': {'sha256': OLD}}}})
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/writer',
                                                       'image': {'artifacts': VAIO_DROSS}})
        fallback = {'source': guardian_source, 'target': 'vaio-cms-guardian', 'method': 'vaio-dross',
                    'boot_sha256': OLD, 'out': '/guardian-install'}
        platform.save(self.state/'vaio/installed.json', {
            'source': SHA, 'target': name, 'method': 'vaio-dross', 'boot_sha256': BOOT,
            'trial': f'{BOOT}-9', 'previous_sha256': OLD, 'fallback_target': 'vaio-cms-guardian',
            'fallback_source': guardian_source, 'fallback_sha256': OLD,
            'fallback_guardian_report': 'transmeta-flash-rollback-guard-'+'1'*32+'.txt',
            'fallback_install_record': fallback})
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-9'))
        trial = state(60, None)
        reverted = state(40, slots('previous', OLD, None),
                         'trial failed: stage 1 went back to the previous image, which is current again')
        writer_name = 'transmeta-flash-first-write-gate-'+'2'*32+'.txt'
        guardian_name = 'transmeta-flash-rollback-guard-'+'3'*32+'.txt'
        writer_fields = {'confirmed': '0'}
        guardian_fields = {'guardian_slot': 'previous', 'rollback_action': 'none-stock'}
        with mock.patch.object(platform, 'say'), mock.patch.object(platform, 'vaio_state', side_effect=[before, trial]), \
                mock.patch.object(platform, 'writer_report_names', side_effect=[set(), {writer_name}]), \
                mock.patch.object(platform, 'guardian_report_names', side_effect=[set(), {guardian_name}]), \
                mock.patch.object(platform, 'forget_report'), \
                mock.patch.object(platform, 'dross_ssh', return_value=['ssh', 'reboot']), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')), \
                mock.patch.object(platform, 'vaio_new_start', return_value=(reverted, 130)), \
                mock.patch.object(platform, 'read_writer_report', side_effect=[
                    (writer_name, writer_fields, b'same'), (writer_name, writer_fields, b'same')]), \
                mock.patch.object(platform, 'read_guardian_report', return_value=(guardian_name, guardian_fields, b'g')), \
                mock.patch.object(platform, 'vaio_logs'), \
                mock.patch.dict(sys.modules, {'desktop_ready': mock.Mock(readiness=mock.Mock(return_value=(True, [])))}), \
                mock.patch.object(platform, 'stamp', return_value='writer-test'), mock.patch.object(platform.time, 'sleep'):
            platform.run_target(name, 60)
        result = json.loads((self.state/'vaio/sessions/writer-test/result.json').read_text())
        self.assertEqual((result['status'], result['slots']['slot']), ('pass', 'previous'))
        self.assertEqual(result['guardian']['rollback_action'], 'none-stock')
        self.assertEqual(json.loads((self.state/'vaio/installed.json').read_text()), fallback)
        self.assertIsNone(platform.active_session(name))

    def test_latest_safe_guardian_receipt_requires_exact_image_and_verified_report(self):
        out = self.state/'vaio/sessions/receipt'
        out.mkdir(parents=True)
        session = {'out': str(out), 'source': SHA, 'boot_sha256': BOOT,
                   'guardian_report': 'transmeta-flash-rollback-guard-'+'4'*32+'.txt',
                   'guardian': {'guardian_mode': 'resident', 'rollback_action': 'none-stock'}}
        platform.save(out/'session.json', session)
        platform.save(out/'result.json', {'phase': 'finished', 'safe_to_release': True})
        self.assertEqual(platform.latest_safe_session('vaio-cms-guardian', SHA, BOOT), session)
        self.assertIsNone(platform.latest_safe_session('vaio-cms-guardian', SHA, OLD))
        platform.save(out/'result.json', {'phase': 'finished', 'safe_to_release': False})
        self.assertIsNone(platform.latest_safe_session('vaio-cms-guardian', SHA, BOOT))

    def test_qualification_observes_report_then_records_cold_cycle_return(self):
        name = 'vaio-cms-guardian-qualify'
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage:/ordinary',
                                                    'image': {'artifacts': {'boot.bin': {'sha256': OLD}}}})
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/b',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': name, 'method': 'vaio-dross',
                                                        'boot_sha256': BOOT, 'trial': f'{BOOT}-2',
                                                        'previous_sha256': OLD, 'fallback_source': SHA,
                                                        'fallback_sha256': OLD})
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        trial = state(60, None)
        reverted = state(40, slots('previous', OLD, None),
                         'trial failed: stage 1 went back to the previous image, which is current again')
        fields = {'confirmed': '1'}
        filename = 'transmeta-flash-rollback-guard-'+'1'*32+'.txt'
        with mock.patch.object(platform, 'say'), mock.patch.object(platform, 'vaio_state', side_effect=[before, trial]), \
                mock.patch.object(platform, 'guardian_report_names', side_effect=[set(), {filename}]), \
                mock.patch.object(platform, 'forget_report'), \
                mock.patch.object(platform, 'dross_ssh', return_value=['ssh', 'reboot']), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')), \
                mock.patch.object(platform, 'vaio_new_start', return_value=(reverted, 130)), \
                mock.patch.object(platform, 'read_guardian_report', return_value=(filename, fields, b'same')), \
                mock.patch.object(platform, 'vaio_logs'), \
                mock.patch.dict(sys.modules, {'desktop_ready': mock.Mock(readiness=mock.Mock(return_value=(True, [])))}):
            with mock.patch.object(platform, 'stamp', return_value='test'), mock.patch.object(platform.time, 'sleep'):
                platform.run_target(name, 60)
        result = json.loads((self.state/'vaio/sessions/test/result.json').read_text())
        self.assertEqual((result['status'], result['slots']['slot']), ('pass', 'previous'))
        self.assertTrue(result['safe_to_release'])
        self.assertEqual(result['trial_observed_uptime_seconds'], 60)
        self.assertIsNone(platform.active_session(name))

    def test_qualification_rejects_a_new_invalid_report_immediately(self):
        name = 'vaio-cms-guardian-qualify'
        filename = 'transmeta-flash-rollback-guard-'+'2'*32+'.txt'
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage:/ordinary',
                                                    'image': {'artifacts': {'boot.bin': {'sha256': OLD}}}})
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/b',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': name, 'method': 'vaio-dross',
                                                        'boot_sha256': BOOT, 'trial': f'{BOOT}-2',
                                                        'previous_sha256': OLD, 'fallback_source': SHA,
                                                        'fallback_sha256': OLD})
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        trial = state(60, None)
        with mock.patch.object(platform, 'say'), mock.patch.object(platform, 'vaio_state', side_effect=[before, trial]), \
                mock.patch.object(platform, 'guardian_report_names', side_effect=[set(), {filename}]), \
                mock.patch.object(platform, 'forget_report'), \
                mock.patch.object(platform, 'dross_ssh', return_value=['ssh', 'reboot']), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')), \
                mock.patch.object(platform, 'read_guardian_report', side_effect=SystemExit('invalid evidence')), \
                mock.patch.object(platform, 'vaio_logs'), mock.patch.object(platform, 'stamp', return_value='bad'), \
                mock.patch.object(platform.time, 'sleep'), self.assertRaisesRegex(SystemExit, 'invalid evidence'):
            platform.run_target(name, 60)
        session = platform.active_session(name)
        self.assertIsNotNone(session)
        result = json.loads((self.state/'vaio/sessions/bad/result.json').read_text())
        self.assertFalse(result['safe_to_release'])

    def test_qualification_requires_identical_report_reread(self):
        name = 'vaio-cms-guardian-qualify'
        filename = 'transmeta-flash-rollback-guard-'+'3'*32+'.txt'
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage:/ordinary',
                                                    'image': {'artifacts': {'boot.bin': {'sha256': OLD}}}})
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/b',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': name, 'method': 'vaio-dross',
                                                        'boot_sha256': BOOT, 'trial': f'{BOOT}-2',
                                                        'previous_sha256': OLD, 'fallback_source': SHA,
                                                        'fallback_sha256': OLD})
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        trial = state(60, None)
        reverted = state(40, slots('previous', OLD, None),
                         'trial failed: stage 1 went back to the previous image, which is current again')
        reads = [(filename, {'confirmed': '1'}, b'first'), (filename, {'confirmed': '1'}, b'second')]
        with mock.patch.object(platform, 'say'), mock.patch.object(platform, 'vaio_state', side_effect=[before, trial]), \
                mock.patch.object(platform, 'guardian_report_names', side_effect=[set(), {filename}]), \
                mock.patch.object(platform, 'forget_report'), \
                mock.patch.object(platform, 'dross_ssh', return_value=['ssh', 'reboot']), \
                mock.patch.object(platform.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout='', stderr='')), \
                mock.patch.object(platform, 'vaio_new_start', return_value=(reverted, 130)), \
                mock.patch.object(platform, 'read_guardian_report', side_effect=reads), \
                mock.patch.object(platform, 'vaio_logs'), mock.patch.object(platform, 'stamp', return_value='changed'), \
                mock.patch.object(platform.time, 'sleep'), self.assertRaisesRegex(SystemExit, 'changed between exact reads'):
            platform.run_target(name, 60)
        result = json.loads((self.state/'vaio/sessions/changed/result.json').read_text())
        self.assertTrue(result['safe_to_release'])
        self.assertIsNone(platform.active_session(name))

    def test_qualification_safe_state_requires_reason_and_no_update(self):
        previous = OLD
        good = state(40, slots('previous', previous, None),
                     'trial failed: stage 1 went back to the previous image, which is current again')
        self.assertTrue(platform.safe_qualification_state(good, previous))
        wrong_reason = dict(good, result='installed something else')
        updating = dict(good, updating=True)
        self.assertFalse(platform.safe_qualification_state(wrong_reason, previous))
        self.assertFalse(platform.safe_qualification_state(updating, previous))

    def test_qualification_rejects_a_same_revision_resident_install(self):
        name = 'vaio-cms-guardian-qualify'
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/b',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': 'vaio-cms-guardian',
                                                        'method': 'vaio-dross', 'boot_sha256': BOOT})
        with mock.patch.object(platform, 'vaio_state') as read, self.assertRaisesRegex(SystemExit, 'exact build'):
            platform.run_target(name, 60)
        read.assert_not_called()

    def test_qualification_rejects_an_unknown_fallback_receipt(self):
        name = 'vaio-cms-guardian-qualify'
        platform.save(self.state/'vaio/build.json', {'source': SHA, 'directory': 'voyage:/ordinary',
                                                    'image': {'artifacts': {'boot.bin': {'sha256': 'b'*64}}}})
        platform.save(self.state/f'{name}/build.json', {'source': SHA, 'directory': 'voyage:/b',
                                                       'image': {'artifacts': VAIO_DROSS}})
        platform.save(self.state/'vaio/installed.json', {'source': SHA, 'target': name, 'method': 'vaio-dross',
                                                        'boot_sha256': BOOT, 'trial': f'{BOOT}-2',
                                                        'previous_sha256': OLD, 'fallback_source': SHA,
                                                        'fallback_sha256': OLD})
        before = state(500, slots('boot', BOOT, OLD, f'{BOOT}-2'))
        with mock.patch.object(platform, 'vaio_state', return_value=before), \
                self.assertRaisesRegex(SystemExit, 'fallback build receipt'):
            platform.run_target(name, 60)

    def test_empty_guardian_report_directory_is_not_an_error(self):
        with mock.patch.object(platform, 'dross_command', return_value=(0, '')) as command:
            self.assertEqual(platform.guardian_report_names('vaio'), set())
        self.assertIn('if test -f', command.call_args.args[1])



class VaioDiskPrograms(unittest.TestCase):
    """An image's disk programs on the VAIO's data disk: shipped beside its boot.bin, pruned with the slots. The shell
    lines run here, in a folder standing in for the data disk."""
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.disk = Path(self.dir.name)/'disk'
        (self.disk/'home').mkdir(parents=True)
        (self.disk/'home/letter.txt').write_text('the user\'s')
        # The data disk's first programs, from before images listed their own, and one that isn't a disk program.
        (self.disk/'oscar/bin/3').mkdir(parents=True)
        (self.disk/'oscar/bin/3/oscar-notepad').write_bytes(b'from the first data.img')
        (self.disk/'oscar/bin/3/oscar-notepad.source').write_text('1113b8c15c16 1797110492\n')
        (self.disk/'oscar/bin/3/oscar-other').write_bytes(b'not a disk program')
        tools = Path(self.dir.name)/'bin'
        tools.mkdir()
        if not shutil.which('sha256sum'):
            (tools/'sha256sum').write_text('#!/bin/sh\nexec shasum -a 256 "$@"\n')
            (tools/'sha256sum').chmod(0o755)
        # The machine's whole-disk sync stands for the data disk's; here it would flush every disk this one has.
        (tools/'sync').write_text('#!/bin/sh\n')
        (tools/'sync').chmod(0o755)
        # BusyBox df -k as fsd answers it, for a disk of SIZE KiB (1 GiB unless a test says otherwise).
        self.size = Path(self.dir.name)/'size'
        self.size.write_text(str(1 << 20))
        (tools/'df').write_text(f'#!/bin/sh\nused=$(du -sk {self.disk} | cut -f1)\n'
                                'echo "Filesystem 1K-blocks Used Available Use% Mounted on"\n'
                                f'echo "fsd2 $(cat {self.size}) $used $(($(cat {self.size}) - used)) 0% /disk"\n')
        (tools/'df').chmod(0o755)
        self.env = dict(os.environ, PATH=f'{tools}:{os.environ["PATH"]}')
        self.sent = []

    @classmethod
    def setUpClass(cls):
        graph = importlib.util.spec_from_file_location('build_graph_for_test', HERE.parent/'i586/build-graph.py')
        cls.graph = importlib.util.module_from_spec(graph)
        graph.loader.exec_module(cls.graph)

    def tearDown(self):
        self.dir.cleanup()

    def tar(self, programs):
        image, files = self.graph.disk_programs(programs)
        path = Path(self.dir.name)/f'{image}.tar'
        self.graph.write_tar(path, files)
        return image, path

    def patched(self):
        def ssh(name, command, timeout=10):
            if 'cat > ' in command or 'tee ' in command:
                self.sent.append(command)
            return ['env', f'PATH={self.env["PATH"]}', 'sh', '-c', command]

        def command(name, line, timeout=60):
            result = subprocess.run(['sh', '-c', line], capture_output=True, text=True, env=self.env)
            return result.returncode, result.stdout
        return [mock.patch.object(platform, 'vaio_staging', return_value=str(self.disk)),
                mock.patch.object(platform, 'dross_ssh', side_effect=lambda name, command, timeout=10: ssh(name, command)),
                mock.patch.object(platform, 'dross_command', side_effect=command),
                mock.patch.object(platform, 'say')]

    def test_ship_sends_what_the_store_lacks_and_prune_keeps_the_slots_images(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            first, path = self.tar({'oscar-notepad': b'notepad 1', 'oscar-six': b'six'})
            self.assertEqual(platform.ship_disk_programs('vaio', path, 'x'*64), first)
            second, path = self.tar({'oscar-notepad': b'notepad 2', 'oscar-six': b'six'})
            platform.ship_disk_programs('vaio', path, 'y'*64)
            third, path = self.tar({'oscar-notepad': b'notepad 3', 'oscar-six': b'six'})
            platform.ship_disk_programs('vaio', path, 'z'*64)
            # Once more, the same image: nothing to send, its boot image named once.
            platform.ship_disk_programs('vaio', path, 'z'*64)
            platform.prune_disk_programs('vaio', {'z'*64, 'y'*64})
        self.assertEqual(len(self.sent), 2 + 1 + 1 + 3 + 1)  # each program its store lacked, then each list
        store = {file.name for file in (self.disk/'oscar/store').iterdir()}
        digest = lambda data: hashlib.sha256(data).hexdigest()
        self.assertEqual(store, {digest(b'notepad 2'), digest(b'notepad 3'), digest(b'six')})
        self.assertEqual({d.name for d in (self.disk/'oscar/images').iterdir()}, {second, third})
        self.assertEqual((self.disk/f'oscar/images/{third}/boot-images').read_text(), 'z'*64 + '\n')
        self.assertEqual((self.disk/f'oscar/images/{third}/programs').read_bytes(),
                         f'oscar-notepad {digest(b"notepad 3")}\noscar-six {digest(b"six")}\n'.encode())
        # The user's files stay, and so does the first data.img's program folder: nothing was short of room.
        self.assertEqual((self.disk/'home/letter.txt').read_text(), 'the user\'s')
        self.assertEqual(sorted(file.name for file in (self.disk/'oscar/bin/3').iterdir()),
                         ['oscar-notepad', 'oscar-notepad.source', 'oscar-other'])

    def test_the_first_install_keeps_a_new_data_disks_programs_for_going_back(self):
        # A data.img fresh from the build (vaio/xp.py resident's first time) holds its image's programs, listed as used
        # by that image's boot.bin; the first install's trial falls back to it.
        image, files = self.graph.disk_programs({'oscar-notepad': b'notepad 1', 'oscar-six': b'six'})
        for name, data in self.graph.first_disk_programs(image, files, 'x'*64).items():
            (self.disk/name).parent.mkdir(parents=True, exist_ok=True)
            (self.disk/name).write_bytes(data)
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            second, path = self.tar({'oscar-notepad': b'notepad 2', 'oscar-six': b'six'})
            platform.ship_disk_programs('vaio', path, 'y'*64)
            platform.prune_disk_programs('vaio', {'y'*64, 'x'*64})
        self.assertEqual({d.name for d in (self.disk/'oscar/images').iterdir()}, {image, second})
        self.assertIn(hashlib.sha256(b'notepad 1').hexdigest(), {file.name for file in (self.disk/'oscar/store').iterdir()})

    def leave(self, kib):
        """Makes the stand-in disk's size what it holds now and KIB more."""
        used = int(subprocess.run(['du', '-sk', self.disk], capture_output=True, text=True).stdout.split()[0])
        self.size.write_text(str(used + kib))

    def test_the_first_data_disks_copies_stay_while_an_image_in_the_slots_runs_them(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            image, path = self.tar({'oscar-notepad': b'notepad 1'})
            platform.ship_disk_programs('vaio', path, 'x'*64)
            # x's previous image, w, came before the lists: it runs bin/3's copies, short of room or not.
            platform.prune_disk_programs('vaio', {'x'*64, 'w'*64})
        self.assertEqual((self.disk/'oscar/bin/3/oscar-notepad').read_bytes(), b'from the first data.img')

    def test_no_room_preserves_both_live_slots_and_a_shipped_override(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            first, path = self.tar({'oscar-notepad': b'n'*(4 << 20)})
            platform.ship_disk_programs('vaio', path, 'x'*64)
            second, path = self.tar({'oscar-notepad': b'm'*(4 << 20)})
            platform.ship_disk_programs('vaio', path, 'y'*64)
            # Either deleting the previous slot's exclusive program or deleting a copy shipped by the user would
            # make room. Neither is safe: boot-update hasn't changed the slots yet.
            override = self.disk/'oscar/bin/3/oscar-notepad'
            override.write_bytes(b'f'*(4 << 20))
            self.leave((platform.VAIO_DISK_SPARE + (4 << 20)) >> 10)
            third, path = self.tar({'oscar-notepad': b'o'*(4 << 20)})
            self.sent.clear()
            with self.assertRaisesRegex(SystemExit, 'Nothing was installed'):
                platform.ship_disk_programs('vaio', path, 'z'*64, room=2 << 20, keep={'x'*64, 'y'*64})
        self.assertEqual(self.sent, [])
        self.assertEqual({d.name for d in (self.disk/'oscar/images').iterdir()}, {first, second})
        self.assertEqual({p.read_bytes()[:1] for p in (self.disk/'oscar/store').iterdir()}, {b'n', b'm'})
        self.assertEqual(override.read_bytes(), b'f'*(4 << 20))

    def test_without_room_even_so_nothing_is_sent(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            first, path = self.tar({'oscar-notepad': b'n'*(4 << 20)})
            platform.ship_disk_programs('vaio', path, 'x'*64)
            self.sent.clear()
            self.leave((platform.VAIO_DISK_SPARE + (4 << 20)) >> 10)
            second, path = self.tar({'oscar-notepad': b'm'*(4 << 20)})
            with self.assertRaises(SystemExit) as raised:
                platform.ship_disk_programs('vaio', path, 'y'*64, room=2 << 20, keep={'x'*64})
        self.assertIn('Nothing was installed', str(raised.exception))
        self.assertEqual(self.sent, [])
        self.assertFalse((self.disk/f'oscar/images/{second}').exists())
        self.assertTrue((self.disk/f'oscar/images/{first}/programs').exists())

    def test_prune_with_no_listed_image_removes_nothing(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            image, path = self.tar({'oscar-notepad': b'notepad 1'})
            platform.ship_disk_programs('vaio', path, 'x'*64)
            platform.prune_disk_programs('vaio', {'q'*64})
        self.assertTrue((self.disk/f'oscar/images/{image}/programs').exists())

    def test_a_damaged_send_writes_no_list(self):
        import contextlib
        with contextlib.ExitStack() as stack:
            for patch in self.patched():
                stack.enter_context(patch)
            image, path = self.tar({'oscar-notepad': b'notepad 1'})
            real = platform.subprocess.run

            def damaging(argv, **kwargs):
                if 'input' in kwargs and b'notepad' in kwargs['input']:
                    kwargs['input'] = b'damaged'
                return real(argv, **kwargs)
            stack.enter_context(mock.patch.object(platform.subprocess, 'run', side_effect=damaging))
            with self.assertRaises(SystemExit) as raised:
                platform.ship_disk_programs('vaio', path, 'x'*64)
        self.assertIn('damaged', str(raised.exception))
        self.assertFalse((self.disk/f'oscar/images/{image}/programs').exists())

    def test_the_build_writes_what_install_reads(self):
        image, path = self.tar({'oscar-notepad': b'notepad', 'six-run': b'run'})
        read, store, listing = platform.read_disk_programs(path)
        self.assertEqual((read, len(store)), (image, 2))
        self.assertEqual(image, hashlib.sha256(listing).hexdigest()[:32])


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


import vm_session  # noqa: E402
import nightly_builds  # noqa: E402

# From x86-vm's first `cargo xtask run` (86f30ab42, voyage, 2026-11-23).
VM_LOG = '''[    3.072574] oscar-launcher: launcher: lists terminal notepad scrawl recorder six oscar-chat lichess webb3 rag python controls gps settings camera doom browser
[    3.075104] oscar-launcher: launcher: 16 programs
[    3.075687] unixd: busybox: DROSS_SOURCE_SHA=86f30ab4247ff1f85cefad17300af3274fc5f500
[    3.179348] oscar-launcher: launcher: started oscar-term
'''
VM_SHA = '86f30ab4247ff1f85cefad17300af3274fc5f500'


class VirtualMachines(unittest.TestCase):
    def test_every_vm_target_names_a_kind_and_host(self):
        for name, target in platform.TARGETS.items():
            if target['run'] != 'vm':
                continue
            with self.subTest(name):
                self.assertIn(target['vm']['kind'], vm_session.KINDS)
                self.assertEqual(target['install'], 'none')
                kind = vm_session.KINDS[target['vm']['kind']]
                self.assertTrue(target['vm']['host'])
                if not kind.get('direct'):
                    runner = HERE.parent/kind['runner']
                    self.assertTrue(runner.exists(), runner)

    def test_q800_ready_only_after_serial_interaction_at_the_built_revision(self):
        boot = f'DROSS_SOURCE_SHA={VM_SHA}\nDross/m68k: MMU on\n'
        self.assertFalse(vm_session.serial_readiness(boot + vm_session.Q800_PROMPT, VM_SHA)[0])
        self.assertFalse(vm_session.serial_readiness(boot + vm_session.Q800_UNAME, VM_SHA)[0])
        transcript = boot + vm_session.Q800_INIT + vm_session.Q800_UNAME
        self.assertEqual(vm_session.serial_readiness(transcript, VM_SHA), (True, []))
        self.assertFalse(vm_session.serial_readiness(transcript, '1'*40)[0])
        self.assertFalse(vm_session.serial_readiness(transcript + '\nDross/m68k: user fault\n', VM_SHA)[0])

    def test_q800_desktop_requires_notepad_and_catalog_at_built_revision(self):
        text = (f'DROSS_SOURCE_SHA={VM_SHA}\ninit: all checks passed\n'
                'windowd: first frame on the display at 500 ms\nlauncher: lists notepad controls\n')
        self.assertFalse(vm_session.q800_readiness(text, VM_SHA, ['notepad', 'controls'])[0])
        text += 'launcher: started oscar-notepad\n'
        self.assertFalse(vm_session.q800_readiness(text, VM_SHA, ['notepad', 'controls'])[0])
        text += 'windowd: client 1 first window frame "Untitled - Notepad"\n'
        self.assertTrue(vm_session.q800_readiness(text, VM_SHA, ['notepad', 'controls'])[0])
        self.assertFalse(vm_session.q800_readiness(text, VM_SHA, ['notepad'])[0])
        self.assertFalse(vm_session.q800_readiness(text + 'crash: pid 9\n', VM_SHA)[0])

    def test_q800_storage_requires_the_drain_before_power_off(self):
        request = 'initctl: power-off requested by pid 0\n'
        fs = vm_session.Q800_FS_DRAINED + '\n'
        scsi = "power: q800-scsi stopped for the session's end (30 ms, exit 0)\n"
        drain = 'power: disks finished in 30 ms\n'
        off = vm_session.Q800_OFF + '\n'
        failed = vm_session.Q800_OFF_FAILED + 'init: failed run or incomplete storage drain; halting\n'
        clean = request + fs + scsi + drain + off
        self.assertTrue(vm_session.q800_storage_finished(clean))
        self.assertTrue(vm_session.q800_clean_end(clean, 0))
        self.assertFalse(vm_session.q800_clean_end(clean, 1))
        self.assertFalse(vm_session.q800_storage_finished(request + scsi + drain + off))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + drain + off))
        self.assertFalse(vm_session.q800_storage_finished(request + drain + fs + scsi + off))
        self.assertFalse(vm_session.q800_storage_finished(fs + request + scsi + drain + off))
        self.assertFalse(vm_session.q800_storage_finished(request + drain + fs + off))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + scsi + off))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + scsi + off + drain))
        self.assertFalse(vm_session.q800_storage_finished(drain + request + fs + scsi + off))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + scsi + drain + off + request))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + scsi + 'power: storage drain incomplete\n' + off))
        self.assertFalse(vm_session.q800_storage_finished(request + fs + scsi + drain + failed))
        self.assertFalse(vm_session.q800_clean_end(request + fs + scsi + drain + failed, 0))
        kernel_failed = (request + fs + scsi
                         + 'system: init storage drain incomplete (Transport(TimedOut)); forcing exit\n'
                         + vm_session.Q800_OFF_FAILED + 'init: failed run or incomplete storage drain; halting\n')
        self.assertFalse(vm_session.q800_storage_finished(kernel_failed))
        self.assertFalse(vm_session.q800_clean_end(kernel_failed, 0))
        self.assertFalse(vm_session.q800_storage_finished(
            request + fs + "power: q800-scsi stopped for the session's end (30 ms, exit 1)\n" + drain + off))
        self.assertFalse(vm_session.q800_storage_finished(
            request + fs + scsi + 'power: disks finished in 30 ms\npower: q800-scsi controller stop incomplete (exit Some(1))\n' + off))
        self.assertFalse(vm_session.q800_clean_end(request + fs + scsi + drain + failed, 0))
        self.assertFalse(vm_session.q800_clean_end(request + off, 0))
        self.assertFalse(vm_session.q800_clean_end(
            request + fs + "power: q800-scsi stopped for the session's end (30 ms, exit 1)\n" + drain + off, 0))

    def test_q800_drain_stops_on_explicit_failed_poweroff(self):
        failed = ('initctl: power-off requested by pid 0\n'
                  + vm_session.Q800_FS_DRAINED + '\n'
                  + 'power: storage drain incomplete\n'
                  + vm_session.Q800_OFF_FAILED + 'init: failed run or incomplete storage drain; halting\n')
        class Child:
            def poll(self):
                return None
        with mock.patch.object(vm_session, 'q800_request_poweroff') as request:
            with self.assertRaisesRegex(RuntimeError, 'clean storage shutdown'):
                vm_session.q800_drain(Child(), lambda: failed, Path('/nonexistent'))
        request.assert_not_called()

    def test_q800_disk_never_formats_an_existing_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp)
            disk = store/'data.img'
            disk.write_bytes(b'not our disk')
            disk.chmod(0o600)
            with mock.patch.object(vm_session.subprocess, 'run') as command:
                with self.assertRaises(ValueError):
                    vm_session.q800_disk(store)
                command.assert_not_called()
            self.assertEqual(disk.read_bytes(), b'not our disk')

    def test_q800_finalizes_qemu_wav_without_touching_pcm(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'audio.wav'
            pcm = b'\x01\x02\x03\x04' * 23
            path.write_bytes(b'RIFF\0\0\0\0WAVEfmt ' +
                             struct.pack('<IHHIIHH', 16, 1, 2, 44100, 176400, 4, 16) +
                             b'data\0\0\0\0' + pcm)
            vm_session.finalize_q800_wave(path)
            with wave.open(str(path), 'rb') as audio:
                self.assertEqual(audio.getnframes(), 23)
                self.assertEqual(audio.readframes(23), pcm)
            finalized = path.read_bytes()
            vm_session.finalize_q800_wave(path)
            self.assertEqual(path.read_bytes(), finalized)

    def test_q800_never_uses_android_formatter_from_path(self):
        with mock.patch.object(vm_session.sys, 'platform', 'linux'):
            with mock.patch.object(vm_session.shutil, 'which', side_effect={'mkfs.ext4': None, 'mke2fs': '/android/mke2fs'}.get):
                with self.assertRaisesRegex(FileNotFoundError, 'mkfs.ext4 from e2fsprogs'):
                    vm_session.ext4_formatter()

    def test_q800_uses_homebrew_ext4_when_not_on_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp)/'sbin/mkfs.ext4'
            tool.parent.mkdir()
            tool.touch(mode=0o700)
            with mock.patch.object(vm_session.sys, 'platform', 'darwin'):
                with mock.patch.object(vm_session.shutil, 'which', side_effect={'brew': '/brew'}.get):
                    with mock.patch.object(vm_session.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, tmp+'\n')) as run:
                        self.assertEqual(vm_session.ext4_formatter(), str(tool))
                        run.assert_called_once_with(['/brew', '--prefix', 'e2fsprogs'], text=True, capture_output=True, timeout=10)

    def test_q800_disk_is_persistent_and_exclusive(self):
        try:
            vm_session.ext4_formatter()
        except FileNotFoundError:
            self.skipTest('requires e2fsprogs')
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp)
            disk, lock = vm_session.q800_disk(store)
            original = disk.stat()
            with lock:
                with self.assertRaises(BlockingIOError):
                    vm_session.q800_disk(store)
            with mock.patch.object(vm_session.subprocess, 'run') as command:
                reopened, lock = vm_session.q800_disk(store)
                lock.close()
                command.assert_not_called()
            self.assertEqual(reopened.stat().st_ino, original.st_ino)
            self.assertEqual(reopened.stat().st_size, vm_session.Q800_DISK_SIZE)

    def test_x86_and_riscv_never_run_on_the_mac(self):
        # KVM for x86-vm and vaio-vm, TCG for five-vm: on an x86_64 host, never under TCG on pinkerton.
        for name in ('x86-vm', 'five-vm', 'vaio-vm'):
            self.assertNotEqual(platform.TARGETS[name]['vm']['host'], 'pinkerton', name)
        self.assertEqual(platform.TARGETS['aarch64']['vm']['host'], 'pinkerton')

    def test_vaio_vm_uses_the_built_catalog_not_a_newer_checkouts(self):
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp)
            text = b'# exported by the build\nterminal oscar-term linux 760x500 resources Terminal\n'
            (image/'apps.conf').write_bytes(text)
            (image/'manifest.json').write_text(json.dumps({'modules': {'apps.conf': {'sha256': hashlib.sha256(text).hexdigest()}}}))
            self.assertIn('apps.conf', vm_session.KINDS['vaio-vm']['files'])
            self.assertEqual(vm_session.catalog_apps(platform.DROSS, 'vaio', ('localhost', tmp)), ['terminal'])
            (image/'apps.conf').write_bytes(text+b'notepad oscar-notepad native 560x420 files Notepad\n')
            with self.assertRaisesRegex(SystemExit, 'does not match'):
                vm_session.catalog_apps(platform.DROSS, 'vaio', ('localhost', tmp))

    def test_run_rebuilds_only_a_pruned_directory_at_its_recorded_revision(self):
        name, target = 'vaio-vm', platform.TARGETS['vaio-vm']
        with tempfile.TemporaryDirectory(prefix='vm trial ') as tmp, mock.patch.object(platform, 'build') as build, \
                mock.patch.object(platform, 'builder', return_value={'root': tmp, 'host': 'localhost'}):
            directory = Path(tmp)/'builds'/name/(VM_SHA[:12]+'-test')
            receipt = {'target': name, 'source': VM_SHA, 'directory': 'localhost:'+str(directory),
                       'image': {'source': VM_SHA, 'platform': name, 'artifacts': {'boot.img': {}}}}
            directory.mkdir(parents=True)
            files = [*vm_session.KINDS[name]['files'], 'ssh-client', 'boot.img']
            for file in files:
                (directory/file).write_bytes(b'test')
            self.assertIs(platform.vm_build_for_run(name, target, receipt), receipt)
            (directory/'boot.img').unlink()
            with self.assertRaisesRegex(SystemExit, 'cannot check recorded build'):
                platform.vm_build_for_run(name, target, receipt)
            shutil.rmtree(directory)
            directory.symlink_to(directory.with_name('dangling'))
            with self.assertRaisesRegex(SystemExit, 'cannot check recorded build'):
                platform.vm_build_for_run(name, target, receipt)
            directory.unlink()
            for override in ({'source': 'HEAD'}, {'target': 'vaio'}, {'source': '0'*40}):
                with self.assertRaises(SystemExit):
                    platform.vm_build_for_run(name, target, receipt | override)
            build.assert_not_called()
            self.assertIs(platform.vm_build_for_run(name, target, receipt), build.return_value)
            build.assert_called_once_with(name, VM_SHA)

    def test_run_does_not_rebuild_a_vm_on_transport_failure(self):
        with mock.patch.object(vm_session, 'on_host', return_value=mock.Mock(returncode=255)), \
                mock.patch.object(platform, 'build') as build:
            with self.assertRaisesRegex(SystemExit, 'cannot check recorded build'):
                platform.vm_build_for_run('vaio-vm', platform.TARGETS['vaio-vm'],
                                          {'source': VM_SHA, 'target': 'vaio-vm', 'directory': 'builder:/some/build',
                                           'image': {'source': VM_SHA, 'platform': 'vaio-vm', 'artifacts': {}}})
            build.assert_not_called()

    def test_a_real_vm_log_is_ready(self):
        apps = VM_LOG.split('launcher: lists ')[1].split('\n')[0].split()
        self.assertEqual(vm_session.readiness(VM_LOG, VM_SHA, apps), (True, []))

    def test_other_apps_than_the_catalog_are_not_ready(self):
        ready, problems = vm_session.readiness(VM_LOG, VM_SHA, ['terminal', 'notepad'])
        self.assertFalse(ready)
        self.assertTrue(problems[0].startswith('failed: the launcher listed terminal notepad scrawl'))

    def test_missing_fonts_or_a_panic_fail_the_vm(self):
        for line in ['oscar-scrawl: no fonts: start this program with the resources reach',
                     "oscar-term: panicked at 'x'", 'oscar-launcher: launcher: quake: could not delegate x: Denied']:
            with self.subTest(line):
                ready, problems = vm_session.readiness(VM_LOG+line+'\n', VM_SHA)
                self.assertFalse(ready)
                self.assertTrue(problems and problems[0].startswith('failed: '))

    def test_the_cpu_browser_is_not_an_error_in_a_vm(self):
        line = 'oscar-launcher: launcher: browser has no GPU (NotFound); rendering on the CPU'
        self.assertEqual(vm_session.problems(line), [])

    def test_runners_that_take_a_log_write_it_in_the_run(self):
        run = Path('/runs/x')
        self.assertEqual(vm_session.serial_path(run, vm_session.KINDS['vaio-vm']), run/'serial.log')
        self.assertEqual(vm_session.serial_path(run, vm_session.KINDS['five-vm']), run/'serial.log')

    def test_an_echo_that_could_not_run_is_not_the_commit(self):
        # vaio-vm's first run: no Unix layer yet, and init names the echo it couldn't start.
        text = VM_LOG.replace(f'unixd: busybox: DROSS_SOURCE_SHA={VM_SHA}',
                              f'init: /bin/busybox echo DROSS_SOURCE_SHA={VM_SHA}: no Unix launch endpoint')
        apps = VM_LOG.split('launcher: lists ')[1].split('\n')[0].split()
        self.assertEqual(vm_session.readiness(text, VM_SHA, apps), (False, ['missing: DROSS_SOURCE_SHA='+VM_SHA]))
        self.assertEqual(vm_session.readiness(VM_LOG.replace('\n', '\r\n'), VM_SHA, apps), (True, []))

    def test_another_build_is_not_ready(self):
        ready, problems = vm_session.readiness(VM_LOG, '0'*40)
        self.assertEqual((ready, problems), (False, ['missing: DROSS_SOURCE_SHA='+'0'*40]))


class Nightly(unittest.TestCase):
    def check(self, outcomes, before=()):
        """Runs nightly_builds.run with each target's build faked to `outcomes[target]`."""
        with tempfile.TemporaryDirectory() as home:
            home = Path(home)
            for record in before:
                with (home/'results.jsonl').open('a') as out:
                    out.write(json.dumps(record)+'\n')
            def build_one(name, log, state):
                log.write_text('log')
                ok = outcomes[name]
                return ('pass' if ok else 'fail'), 1, ('h:/b/builds/x' if ok else None), (0 if ok else 1), None
            sent = []
            with mock.patch.object(nightly_builds, 'HOME', home), \
                    mock.patch.object(nightly_builds, 'build_one', build_one), \
                    mock.patch.object(nightly_builds, 'prune', lambda name, results: []), \
                    mock.patch.object(nightly_builds, 'notify', lambda *a: sent.append(a) or {}), \
                    mock.patch('builtins.print'):
                code = nightly_builds.run('main', list(outcomes))
            return code, sent, json.loads((home/'latest/summary.json').read_text()), nightly_builds.records

    def test_a_target_that_stops_building_is_reported(self):
        before = [{'target': 'five', 'branch': 'main', 'status': 'pass'}, {'target': 'x86-vm', 'branch': 'main',
                                                                           'status': 'fail'}]
        code, sent, summary, _ = self.check({'five': False, 'x86-vm': False}, before)
        self.assertEqual(code, 1)
        self.assertEqual(summary['stopped_building'], ['five'])
        self.assertEqual([r['target'] for r in sent[0][2]], ['five'])

    def test_a_first_failure_or_a_pass_says_nothing(self):
        code, sent, summary, _ = self.check({'five': False, 'x86-vm': True})
        self.assertEqual((code, sent, summary['stopped_building']), (1, [], []))

    def test_each_result_has_commit_duration_and_log(self):
        _, _, summary, _ = self.check({'five': True})
        record = summary['results'][0]
        for key in ('status', 'commit', 'seconds', 'log', 'directory', 'branch'):
            self.assertIn(key, record)


class Prune(unittest.TestCase):
    def test_keeps_the_newest_and_the_logs_of_the_rest(self):
        with tempfile.TemporaryDirectory() as root:
            builds = Path(root)
            for i in range(4):
                out = builds/f'b{i}'
                out.mkdir()
                (out/'build.log').write_text(f'log {i}')
                (out/'kernel.Image').write_bytes(b'x' * 100)
                (builds/f'b{i}.inputs.log').write_text(f'inputs {i}')
                os.utime(out, (1000 + i, 1000 + i))
            (builds/'latest').symlink_to('b3')
            (builds/'gone.99999999.partial').mkdir()
            platform.prune(builds, 2)
            self.assertEqual(sorted(p.name for p in builds.iterdir() if p.is_dir() and not p.is_symlink()),
                             ['b2', 'b3', 'logs'])
            self.assertTrue((builds/'latest').is_symlink())
            self.assertEqual((builds/'logs/b0--build.log').read_text(), 'log 0')
            self.assertEqual((builds/'logs/b1.inputs.log').read_text(), 'inputs 1')
            self.assertTrue((builds/'b3.inputs.log').exists())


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
