import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import deck_run
import mac_check
import mac_remote
import mac_run
import run_manifest

SOURCE = 'a'*40


def archive(path, files):
    with tarfile.open(path, 'w') as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name); info.size = len(data); tar.addfile(info, io.BytesIO(data))


class JudgeTests(unittest.TestCase):
    def test_source_markers_and_failures(self):
        options = {'required': ['all checks passed']}
        good = f'1 x unixd: busybox: DROSS_SOURCE_SHA={SOURCE}\n2 x init: all checks passed\n'
        self.assertEqual(mac_check.judge(good, SOURCE, options),
                         {'native_seen': True, 'native_source': SOURCE, 'source_matches': True, 'native_failures': []})
        bad = mac_check.judge(f'DROSS_SOURCE_SHA={"b"*40}\ninit: panic: oops\n', SOURCE, options)
        self.assertFalse(bad['source_matches'])
        self.assertEqual(bad['native_failures'], [': panic', 'missing: all checks passed'])
        self.assertFalse(mac_check.judge('', SOURCE, {})['native_seen'])


class DiskTests(unittest.TestCase):
    def test_disk_files_are_flat_and_hashed(self):
        with tempfile.TemporaryDirectory() as temp:
            ok = Path(temp)/'ok.tar'; archive(ok, {'gpud': b'elf', './libgpud_drm.so': b'so'})
            self.assertEqual(set(mac_check.disk_files(ok)), {'gpud', 'libgpud_drm.so'})
            for name in ('sub/x', '../x', '.owner'):
                bad = Path(temp)/'bad.tar'; archive(bad, {name: b'x'})
                with self.assertRaises(ValueError): mac_check.disk_files(bad)

    def test_remote_stage_and_restore_own_only_their_folder(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); disk = root/'disk'; disk.mkdir(); (disk/'oscar').mkdir()
            tar = root/'files.tar'; archive(tar, {'gpud': b'elf'})
            files = mac_check.disk_files(tar)
            config = {'target': 'indite', 'token': 'c'*32, 'disk_sha256': mac_check.files_digest(files)}
            mount = lambda target, token: ('/dev/sdz1', disk)
            with patch.object(mac_remote, 'oscar_mount', mount), patch.object(mac_remote, 'oscar_unmount', lambda m: None), \
                 patch.object(sys, 'stdin', io.TextIOWrapper(io.BytesIO(tar.read_bytes()))):
                self.assertEqual(mac_remote.disk_stage(config)['disk_files'], files)
            self.assertEqual((disk/'dross-run/gpud').read_bytes(), b'elf')
            # A second run doesn't stage over the first's folder, nor remove it.
            with patch.object(mac_remote, 'oscar_mount', mount), patch.object(mac_remote, 'oscar_unmount', lambda m: None), \
                 patch.object(sys, 'stdin', io.TextIOWrapper(io.BytesIO(tar.read_bytes()))):
                with self.assertRaises(ValueError): mac_remote.disk_stage({**config, 'token': 'd'*32})
                with self.assertRaises(ValueError): mac_remote.disk_restore({**config, 'token': 'd'*32})
            fsck = lambda *a, **k: subprocess.CompletedProcess(a, 0, 'clean\n', '')
            with patch.object(mac_remote, 'oscar_mount', mount), patch.object(mac_remote, 'oscar_unmount', lambda m: None), \
                 patch.object(mac_remote.subprocess, 'run', fsck):
                self.assertTrue(mac_remote.disk_restore(config)['disk_restored'])
            self.assertEqual(sorted(p.name for p in disk.iterdir()), ['oscar'])
            failing = lambda *a, **k: subprocess.CompletedProcess(a, 4, 'errors\n', '')
            with patch.object(mac_remote, 'oscar_mount', mount), patch.object(mac_remote, 'oscar_unmount', lambda m: None), \
                 patch.object(mac_remote.subprocess, 'run', failing):
                with self.assertRaises(ValueError): mac_remote.disk_restore(config)


class BackendTests(unittest.TestCase):
    def manifest(self, root, options):
        tar = root/'disk.tar'; archive(tar, {'gpud': b'elf'})
        return {'target': 'indite', 'profile': 'indite-check', 'source_commit_claimed': SOURCE, 'duration_seconds': 30,
                'artifacts': [{'path': str(root/'image'), 'sha256': 'b'*64, 'size': 1},
                              {'path': str(tar), 'sha256': run_manifest.digest(tar), 'size': tar.stat().st_size}],
                'options': options}

    def test_disk_goes_before_the_image_and_comes_off_after_restore(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); out = root/'out'; out.mkdir()
            backend = mac_check.CheckBackend(out, 'indite', 7, self.manifest(root, {}))
            calls = []
            def action(self, name, config, image=None):
                calls.append(name)
                if name == 'disk-stage': return {'disk_files': mac_check.disk_files(image)}
                if name == 'disk-restore': return {'disk_restored': True, 'e2fsck_exit': 0}
                return {'restored': True} if name == 'restore' else {'selected': 'ok'}
            with patch.object(mac_run.Backend, 'action', action):
                backend.action('stage', {'token': 'c'*32}, root/'image')
                self.assertTrue(backend.action('restore', {'token': 'c'*32})['disk']['disk_restored'])
            self.assertEqual(calls, ['disk-stage', 'stage', 'restore', 'disk-restore'])

    def test_unclean_disk_keeps_the_lease(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); out = root/'out'; out.mkdir()
            backend = mac_check.CheckBackend(out, 'indite', 7, self.manifest(root, {})); backend.disk_staged = True
            def action(self, name, config, image=None):
                return {'disk_restored': True, 'e2fsck_exit': 1} if name == 'disk-restore' else {'restored': True}
            with patch.object(mac_run.Backend, 'action', action):
                with self.assertRaises(RuntimeError): backend.action('restore', {'token': 'c'*32})

    def test_steps_run_after_their_marker_and_the_log_decides(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); out = root/'out'; out.mkdir()
            options = {'required': ['all checks passed'],
                       'native_ssh': {'identity': '/k', 'known_hosts': '/h'},
                       'during': [{'name': 'memory', 'after': 'gpud serving', 'native': 'free -m', 'expect': 'Mem:'},
                                  {'name': 'chat', 'after': 'gpud serving', 'native': 'free -m', 'expect': 'output_text'},
                                  {'name': 'never', 'after': 'not in the log', 'host': ['true']}]}
            backend = mac_check.CheckBackend(out, 'indite', 7, self.manifest(root, options))
            (out/'netlog.txt').write_text(f'DROSS_SOURCE_SHA={SOURCE}\ngpud serving\nall checks passed\n')
            ran = []
            def run(command, **kwargs):
                if command[-1] == 'free -m': ran.append(command); return subprocess.CompletedProcess(command, 0, b'Mem: 1\n', b'')
                return subprocess.CompletedProcess(command, 0, 'indite\n'+'1'*8+'-1111-1111-1111-'+'1'*12+'\n', '')
            with patch.object(mac_check.subprocess, 'run', run), patch.object(mac_check.time, 'sleep', lambda s: None):
                result = backend.observe('old', SOURCE, 30, lambda: False)
            self.assertTrue(result['returned'] and result['source_matches'])
            self.assertEqual(result['native_failures'], ['step not run: never', 'step output lacks its expected text: chat'])
            self.assertIn('-i', ran[0]); self.assertIn('root@192.168.0.66', ran[0])
            self.assertEqual((out/'during-memory.txt').read_bytes(), b'Mem: 1\n')

    def test_failed_or_timed_out_steps_fail_even_after_their_expected_marker(self):
        for exit_code in (7, 'timeout'):
            with self.subTest(exit_code=exit_code), tempfile.TemporaryDirectory() as temp:
                root = Path(temp); out = root/'out'; out.mkdir()
                options = {'required': ['all checks passed'], 'during': [
                    {'name': 'probe', 'after': 'ready', 'host': ['probe'], 'expect': 'expected'}]}
                backend = mac_check.CheckBackend(out, 'indite', 7, self.manifest(root, options))
                (out/'netlog.txt').write_text(f'DROSS_SOURCE_SHA={SOURCE}\nready\nall checks passed\n')
                def run(command, **kwargs):
                    if command == ['probe']:
                        if exit_code == 'timeout':
                            raise subprocess.TimeoutExpired(command, 1, output=b'expected\n')
                        return subprocess.CompletedProcess(command, exit_code, b'expected\n', b'')
                    return subprocess.CompletedProcess(command, 0, 'indite\n'+'1'*8+'-1111-1111-1111-'+'1'*12+'\n', '')
                with patch.object(mac_check.subprocess, 'run', run), patch.object(mac_check.time, 'sleep', lambda s: None):
                    result = backend.observe('old', SOURCE, 30, lambda: False)
                self.assertTrue(result['returned'] and result['source_matches'])
                self.assertTrue(result['during'][0]['expected_seen'])
                self.assertEqual(result['native_failures'], [f'step failed: probe (exit {exit_code})'])
                self.assertEqual((out/'during-probe.txt').read_bytes(), b'expected\n')

    def test_execute_fails_on_log_failure_but_restores(self):
        class Fake:
            def action(self, name, config, image=None):
                if name == 'baseline': return {'boot_id': 'old', 'efibootmgr': 'BootOrder: 0000,0080\n'}
                return {'restored': True} if name == 'restore' else {'selected': 'ok'}
            def reboot(self): return {'exit_code': 0}
            def observe(self, *args): return {'returned': True, 'boot_id': 'new', 'native_seen': True, 'native_source': SOURCE,
                                              'source_matches': True, 'native_failures': ['missing: all checks passed']}
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            manifest = {'target': 'indite', 'profile': 'indite-check', 'source_commit_claimed': SOURCE, 'duration_seconds': 30,
                        'artifacts': [{'sha256': 'b'*64, 'size': 1}]}
            state = deck_run.execute(manifest, root/'image', root, Fake())
            self.assertEqual(state['status'], 'fail'); self.assertTrue(state['safe_to_release'])


class ImageAndManifestTests(unittest.TestCase):
    def test_options_are_part_of_the_verified_manifest(self):
        with tempfile.TemporaryDirectory() as temp:
            p = Path(temp)/'BOOTX64.EFI'; p.write_bytes(b'efi')
            m = run_manifest.prepare('indite', SOURCE, 'indite-check', 60, [p], {'required': ['x']})
            self.assertEqual(run_manifest.verify(json.loads(json.dumps(m)))['options'], {'required': ['x']})
            p.write_bytes(b'changed')
            with self.assertRaises(ValueError): run_manifest.verify(m)
            self.assertNotIn('options', run_manifest.prepare('indite', SOURCE, 'indite-boot', 60, [p]))


if __name__ == '__main__': unittest.main()
