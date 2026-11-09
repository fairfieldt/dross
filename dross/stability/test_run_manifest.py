import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import run_manifest

SCRIPT = Path(__file__).with_name('run_manifest.py')


class ManifestTest(unittest.TestCase):
    def test_prepare_reverify_and_detect_changed_image(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            image, manifest = root/'image', root/'manifest.json'
            image.write_bytes(b'finite test image')
            command = [sys.executable, str(SCRIPT), 'prepare', '--target', 'deck', '--source', 'a'*40,
                       '--profile', 'finite-smoke', '--seconds', '120', '--artifact', str(image), '--out', str(manifest)]
            self.assertEqual(subprocess.run(command).returncode, 0)
            self.assertEqual(subprocess.run([sys.executable, str(SCRIPT), 'verify', str(manifest)]).returncode, 0)
            self.assertEqual(json.loads(manifest.read_text())['source_commit_claimed'], 'a'*40)
            image.write_bytes(b'changed image')
            self.assertNotEqual(subprocess.run([sys.executable, str(SCRIPT), 'verify', str(manifest)], capture_output=True).returncode, 0)
            self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)

    def test_remote_artifact_hash_and_canonical_path_are_recorded(self):
        response = subprocess.CompletedProcess([], 0, json.dumps({'path':'/srv/results/image','size':42,'sha256':'a'*64}), '')
        with patch.object(run_manifest.subprocess, 'run', return_value=response) as run:
            record = run_manifest.artifact_info('builder.example:/srv/results/link')
        self.assertEqual(record['path'], 'builder.example:/srv/results/image')
        self.assertEqual(record['size'], 42)
        self.assertIn('builder.example', run.call_args.args[0])
        for path in ('builder.example:/srv/x/target/image', 'builder.example:/srv/../etc/image'):
            with self.assertRaises(ValueError): run_manifest.artifact_info(path)
        self.assertIsNone(run_manifest.remote('relative:image'))
        self.assertEqual(run_manifest.fetch_command('b.example:/a b')[-2:], ['b.example', "cat -- '/a b'"])

    def test_reject_unretained_or_unbounded_input(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root/'target').mkdir()
            image = root/'target/image'
            image.write_bytes(b'image')
            base = [sys.executable, str(SCRIPT), 'prepare', '--target', 'five', '--source', 'b'*40,
                    '--profile', 'smoke', '--artifact', str(image), '--out', str(root/'manifest')]
            for seconds in ('0', '100000', '60'):
                self.assertNotEqual(subprocess.run(base+['--seconds', seconds], capture_output=True).returncode, 0)
            self.assertFalse((root/'manifest').exists())


if __name__ == '__main__':
    unittest.main()
