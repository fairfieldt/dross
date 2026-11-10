import json
from pathlib import Path
import signal
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import run_manifest
import run_prepared


class PhoneRunTests(unittest.TestCase):
    def fixture(self, root):
        paths = []
        for name in ('kernel.Image', 'desktop.bundle', 'data.img'):
            p = root/name; p.write_bytes(name.encode()); paths.append(p)
        build = {'profile': '6t', 'source_sha': 'a'*40, 'files': {
            p.name: {'sha256': run_manifest.digest(p), 'bytes': p.stat().st_size} for p in paths[:2]}}
        p = root/'manifest.json'; p.write_text(json.dumps(build)); paths.append(p)
        record = run_manifest.prepare('phone-vm', 'a'*40, 'phone-boot', 1, paths)
        path = root/'prepared.json'; path.write_text(json.dumps(record)); return path

    def test_one_run_retains_marker_and_private_disk_copy(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); manifest = self.fixture(root)
            class Process:
                pid = 100
                def __init__(self, command, **kw):
                    runtime = Path(command[2])/'run-1'; runtime.mkdir()
                    (runtime/'serial.log').write_text('DROSS_SOURCE_SHA='+('a'*40)+'\n')
                def wait(self, timeout): raise subprocess.TimeoutExpired('qemu', timeout)
                def poll(self): return None
            with patch.object(run_prepared.subprocess, 'Popen', Process), patch.object(run_prepared, 'stop_group'):
                result = run_prepared.run_phone(manifest, root/'out')
            self.assertEqual(result['status'], 'pass')
            self.assertFalse(result['guest_shutdown_verified'])
            self.assertEqual(result['stop_reason'], 'profile-deadline')
            self.assertEqual((root/'out/vm/data.img').read_bytes(), (root/'data.img').read_bytes())
            self.assertEqual(json.loads((root/'out/result.json').read_text())['status'], 'pass')

    def test_changed_input_and_build_manifest_fail_before_run(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); manifest = self.fixture(root)
            (root/'data.img').write_text('changed')
            with self.assertRaises(ValueError): run_prepared.run_phone(manifest, root/'out')
            self.assertFalse((root/'out').exists())

    def test_missing_marker_and_nonzero_vm_exit_fail(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); manifest = self.fixture(root)
            class Process:
                pid = 100
                def __init__(self, command, **kw):
                    runtime = Path(command[2])/'run-1'; runtime.mkdir()
                    (runtime/'serial.log').write_text('wrong image\n')
                def wait(self, timeout): return 1
                def poll(self): return 1
            with patch.object(run_prepared.subprocess, 'Popen', Process):
                result = run_prepared.run_phone(manifest, root/'out')
            self.assertEqual(result['status'], 'fail')
            self.assertFalse(result['source_marker_seen'])


@patch.object(run_prepared.controller_identity, 'inspect', new=lambda target: {'test': True})
class DeckSupervisorTests(unittest.TestCase):
    def run_case(self, safe, profile='deck-boot'):
        from unittest.mock import patch
        temporary = tempfile.TemporaryDirectory(); self.addCleanup(temporary.cleanup)
        root = Path(temporary.name); image = root/'image'; image.write_bytes(b'efi')
        path = root/'prepared.json'; path.write_text(json.dumps(run_manifest.prepare('deck', 'a'*40, profile, 1, [image])))
        calls = []
        def run(cmd, **kwargs):
            calls.append(cmd)
            if 'request' in cmd: return subprocess.CompletedProcess(cmd, 0, json.dumps({'ticket': {'id': 7}}), '')
            if 'wait' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
            if 'status' in cmd: return subprocess.CompletedProcess(cmd, 0, json.dumps({'you': {'id': 7, 'state': 'running'}}), '')
            if 'release' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
            raise AssertionError(cmd)
        class Process:
            def __init__(self, command, **kw):
                calls.append(command)
                (root/'out/result.json').write_text(json.dumps({'status': 'pass' if safe else 'fail', 'safe_to_release': safe}))
            def wait(self): return 0
        with patch.object(run_prepared.subprocess, 'run', side_effect=run), patch.object(run_prepared.subprocess, 'Popen', Process), patch.object(run_prepared.platform, 'platform', return_value='test'):
            if safe:
                result = run_prepared.run_deck(path, root/'out')
                self.assertEqual(result['lease_action'], 'released')
            else:
                with self.assertRaisesRegex(RuntimeError, 'retain ticket'): run_prepared.run_deck(path, root/'out')
        return calls
    def test_observational_profile_uses_same_exclusions_and_scoped_release(self):
        calls=self.run_case(True,profile='deck-observe-return')
        runner=next(c for c in calls if 'lockf' in c)
        self.assertIn('/tmp/deck.lock',runner)
        release=next(c for c in calls if 'release' in c)
        self.assertIn('deck-observe-return',release[-1])
        unsafe=self.run_case(False,profile='deck-observe-return')
        self.assertFalse(any('release' in c or 'yield' in c for c in unsafe))

    def test_release_only_after_verified_restore_and_nested_lock(self):
        calls = self.run_case(True)
        runner = next(c for c in calls if 'lockf' in c)
        self.assertIn('/tmp/deck.lock', runner)
        self.assertTrue(any('release' in c for c in calls))
    def test_uncertain_restore_never_releases(self):
        calls = self.run_case(False)
        self.assertFalse(any('release' in c or 'yield' in c for c in calls))


class LeaseWaitTests(unittest.TestCase):
    def test_desktop_stop_cancels_while_queued_without_waiting_an_hour(self):
        calls = []
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); stop = root/'STOP'
            def run(cmd, **kwargs):
                calls.append(cmd)
                if 'wait' in cmd:
                    self.assertEqual(cmd[-1], '30'); stop.touch()
                    return subprocess.CompletedProcess(cmd, 2, '', '')
                if 'cancel' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
                raise AssertionError(cmd)
            with patch.object(run_prepared.subprocess, 'run', side_effect=run):
                with self.assertRaisesRegex(RuntimeError, 'stopped while queued'):
                    run_prepared.await_lease('five', 5, root, stop)
        self.assertEqual(sum('wait' in c for c in calls), 1)
        self.assertIn('cancel', calls[-1])

    def wait_with(self, codes):
        calls = []
        def run(cmd, **kwargs):
            calls.append(cmd)
            if 'wait' in cmd: return subprocess.CompletedProcess(cmd, codes.pop(0), 'still waiting\n', '')
            if 'cancel' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
            raise AssertionError(cmd)
        with tempfile.TemporaryDirectory() as temp, patch.object(run_prepared.subprocess, 'run', side_effect=run):
            try: run_prepared.await_lease('indite', 5, Path(temp))
            except RuntimeError: pass
        return calls
    def test_keeps_waiting_while_queued(self):
        calls = self.wait_with([2, 2, 0])
        self.assertEqual(sum('wait' in c for c in calls), 3)
        self.assertFalse(any('cancel' in c for c in calls))
    def test_cancels_a_ticket_it_stops_waiting_for(self):
        calls = self.wait_with([2, 3])
        self.assertIn('cancel', calls[-1])

    def assert_failed_wait_cancels(self, fail, error_type):
        calls = []
        original = signal.getsignal(signal.SIGTERM)
        def run(cmd, **kwargs):
            calls.append(cmd)
            if 'wait' in cmd: return fail()
            if 'cancel' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
            raise AssertionError(cmd)
        with tempfile.TemporaryDirectory() as temp, patch.object(run_prepared.subprocess, 'run', side_effect=run):
            with self.assertRaises(error_type):
                run_prepared.await_lease('indite', 5, Path(temp))
        self.assertIn('cancel', calls[-1])
        self.assertEqual(signal.getsignal(signal.SIGTERM), original)

    def test_sigterm_cancels_queued_ticket_and_restores_handler(self):
        self.assert_failed_wait_cancels(lambda: signal.raise_signal(signal.SIGTERM), KeyboardInterrupt)

    def test_wait_process_timeout_cancels_queued_ticket(self):
        def timeout(): raise subprocess.TimeoutExpired(['gpuq', 'wait'], 3620)
        self.assert_failed_wait_cancels(timeout, subprocess.TimeoutExpired)


@patch.object(run_prepared.controller_identity, 'inspect', new=lambda target: {'test': True})
class FiveSupervisorTests(unittest.TestCase):
    def test_normal_board_lock_and_safe_release(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); a = root/'kernel'; b = root/'bundle'; a.write_bytes(b'a'); b.write_bytes(b'b')
            manifest = root/'prepared.json'
            manifest.write_text(json.dumps(run_manifest.prepare('five', 'a'*40, 'five-boot', 10, [a, b])))
            calls = []
            def run(cmd, **kwargs):
                calls.append(cmd)
                if 'request' in cmd: return subprocess.CompletedProcess(cmd, 0, json.dumps({'ticket': {'id': 9}}), '')
                if 'wait' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
                if 'status' in cmd: return subprocess.CompletedProcess(cmd, 0, json.dumps({'you': {'id': 9, 'state': 'running'}}), '')
                if 'release' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
                raise AssertionError(cmd)
            class Process:
                def __init__(self, command, **kwargs):
                    calls.append(command)
                    self.env = kwargs['env']
                    (root/'out/result.json').write_text(json.dumps({'status': 'pass', 'safe_to_release': True}))
                def wait(self): return 0
            with patch.object(run_prepared, 'stage_five'), patch.object(run_prepared.subprocess, 'run', side_effect=run), patch.object(run_prepared.subprocess, 'Popen', Process), patch.object(run_prepared.platform, 'platform', return_value='test'):
                result = run_prepared.run_five(manifest, root/'out')
            command = next(c for c in calls if any(str(x).endswith('five_guard.py') for x in c))
            self.assertIn('five_guard.py', ' '.join(command))
            self.assertEqual(result['lease_action'], 'released')

    def test_unsafe_desktop_result_never_releases_or_yields_gpuq(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); a = root/'kernel'; b = root/'bundle'; a.write_bytes(b'a'); b.write_bytes(b'b')
            manifest = root/'prepared.json'
            manifest.write_text(json.dumps(run_manifest.prepare('five', 'a'*40, 'five-desktop', 60, [a, b])))
            calls = []
            def run(cmd, **kwargs):
                calls.append(cmd)
                if 'request' in cmd: return subprocess.CompletedProcess(cmd, 0, json.dumps({'ticket': {'id': 9}}), '')
                if 'wait' in cmd: return subprocess.CompletedProcess(cmd, 0, '', '')
                raise AssertionError(cmd)
            class Process:
                def __init__(self, command, **kwargs):
                    calls.append(command)
                    (root/'out/result.json').write_text(json.dumps({'status': 'fail', 'safe_to_release': False}))
                def wait(self): return 1
            with patch.object(run_prepared, 'stage_five'), patch.object(run_prepared.subprocess, 'run', side_effect=run), patch.object(run_prepared.subprocess, 'Popen', Process), patch.object(run_prepared.platform, 'platform', return_value='test'):
                with self.assertRaisesRegex(RuntimeError, 'restoration not verified; retain ticket 9'):
                    run_prepared.run_five(manifest, root/'out')
            self.assertFalse(any('release' in c or 'yield' in c for c in calls))


if __name__ == '__main__': unittest.main()
