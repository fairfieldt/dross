"""Check the shared input-store boundary with small authenticated fixtures."""
import hashlib
import json
import os
from pathlib import Path
import re
import tempfile
import unittest
from unittest.mock import patch

import dependencies


class PinnedInputs(unittest.TestCase):
    def setUp(self):
        target = Path(__file__).resolve().parent / 'target'
        target.mkdir(exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(prefix='input-check-', dir=target)
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.environment = patch.dict(os.environ, DROSS_INPUT_STORE=str(self.root / 'store'))
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.data = b'pinned native browser build input\n'
        self.sha256 = hashlib.sha256(self.data).hexdigest()
        self.sha512 = hashlib.sha512(self.data).hexdigest()
        self.lock = self.root / 'lock.json'
        self.lock.write_text(json.dumps({'inputs': [{
            'sha512': self.sha512, 'sha256': self.sha256, 'bytes': len(self.data),
        }]}))
        self.lock_patch = patch.object(dependencies, 'SHA256_LOCK', self.lock)
        self.lock_patch.start()
        self.addCleanup(self.lock_patch.stop)

    def test_shared_store_survives_removed_upstream(self):
        origin = self.root / 'upstream'
        origin.write_bytes(self.data)
        first = self.root / 'first/archive'
        dependencies.fetch(origin.as_uri(), first, self.sha512)
        self.assertEqual(first.read_bytes(), self.data)
        origin.unlink()
        with patch.object(dependencies.pinned, 'download', side_effect=AssertionError('network used')):
            second = dependencies.fetch(origin.as_uri(), self.root / 'second/archive', self.sha512)
        self.assertEqual(second.read_bytes(), self.data)

    def test_authenticated_existing_archive_populates_store(self):
        archive = self.root / 'archive'
        archive.write_bytes(self.data)
        dependencies.fetch(None, archive, self.sha256)
        self.assertEqual(dependencies.pinned.stored(self.sha256).read_bytes(), self.data)

    def test_corrupt_local_cache_is_rejected_without_network(self):
        archive = self.root / 'archive'
        archive.write_bytes(b'changed')
        with patch.object(dependencies.pinned, 'fetch', side_effect=AssertionError('cache was replaced')):
            with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                dependencies.fetch(None, archive, self.sha512)
        self.assertEqual(archive.read_bytes(), b'changed')

    def test_corrupt_shared_store_is_not_published(self):
        stored = dependencies.pinned.stored(self.sha256)
        stored.parent.mkdir(parents=True)
        stored.write_bytes(b'changed')
        archive = self.root / 'cache/archive'
        with self.assertRaises(ValueError):
            dependencies.fetch(None, archive, self.sha512)
        self.assertFalse(archive.exists())
        self.assertEqual(list(archive.parent.iterdir()), [])

    def test_bad_download_is_not_published(self):
        origin = self.root / 'upstream'
        origin.write_bytes(b'changed')
        archive = self.root / 'cache/archive'
        with self.assertRaises(ValueError):
            dependencies.fetch(origin.as_uri(), archive, self.sha512)
        self.assertFalse(archive.exists())
        self.assertEqual(list(archive.parent.iterdir()), [])

    def test_sha512_remains_required_even_with_matching_sha256(self):
        wrong_sha512 = '0' * 128
        self.lock.write_text(json.dumps({'inputs': [{
            'sha512': wrong_sha512, 'sha256': self.sha256, 'bytes': len(self.data),
        }]}))
        origin = self.root / 'upstream'
        origin.write_bytes(self.data)
        archive = self.root / 'cache/archive'
        with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
            dependencies.fetch(origin.as_uri(), archive, wrong_sha512)
        self.assertFalse(archive.exists())

    def test_unlocked_sha512_is_rejected(self):
        with self.assertRaisesRegex(ValueError, 'Missing or duplicate SHA-256 lock'):
            dependencies.fetch(None, self.root / 'archive', '1' * 128)

    def test_symlink_cache_is_rejected(self):
        target = self.root / 'outside'
        target.write_bytes(self.data)
        link = self.root / 'archive'
        link.symlink_to(target)
        with self.assertRaisesRegex(ValueError, 'regular archive'):
            dependencies.fetch(None, link, self.sha256)


class Sha256Lock(unittest.TestCase):
    def test_every_original_sha512_pin_has_one_sha256_entry(self):
        root = Path(__file__).resolve().parent
        sources = ['native-deps/pins.json', 'native-deps/protocols-pins.json',
                   'native-deps/build.py', 'unicode/build.py', 'renderer/build.py', 'network/curl.py']
        expected = {value for source in sources
                    for value in re.findall(r'[a-f0-9]{128}', (root / source).read_text())}
        lock = json.loads((root / 'inputs-sha256.json').read_text())
        entries = lock['inputs']
        self.assertEqual(lock['schema'], 1)
        self.assertEqual(len(entries), len(expected))
        self.assertEqual({entry['sha512'] for entry in entries}, expected)
        for entry in entries:
            self.assertRegex(entry['sha256'], r'^[a-f0-9]{64}$')
            self.assertGreater(entry['bytes'], 0)


if __name__ == '__main__':
    unittest.main()
