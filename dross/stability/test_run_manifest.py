import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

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
