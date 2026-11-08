import json
from pathlib import Path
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


if __name__ == '__main__': unittest.main()
