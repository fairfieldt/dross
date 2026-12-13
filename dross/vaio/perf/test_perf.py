"""Controller-only regression tests: no connection to a guest."""
import json
from pathlib import Path
import tempfile
import unittest

import perf


class PlatformRecords(unittest.TestCase):
    def test_pruned_vm_build_is_not_a_cache_hit(self):
        with tempfile.TemporaryDirectory(prefix="perf trial ") as tmp:
            folder = Path(tmp)
            record = folder/'build.json'
            self.assertFalse(perf.cached_vm_is_ready(record, 'abc'))
            record.write_text(json.dumps({'source': 'abc', 'directory': f'localhost:{folder}',
                                          'image': {'artifacts': {'boot.img': {}}}}))
            for name in ('disk.img', 'manifest.json', 'init.conf', 'apps.conf', 'boot.img', 'ssh-client'):
                (folder/name).write_bytes(b'test')
            self.assertTrue(perf.cached_vm_is_ready(record, 'abc'))
            self.assertFalse(perf.cached_vm_is_ready(record, 'def'))
            (folder/'boot.img').unlink()
            self.assertFalse(perf.cached_vm_is_ready(record, 'abc'))
            (folder/'boot.img').write_bytes(b'test')
            (folder/'disk.img').unlink()
            self.assertFalse(perf.cached_vm_is_ready(record, 'abc'))

    def test_resident_session_uses_its_saved_install_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            target = state/'vaio'
            (target/'keys').mkdir(parents=True)
            key = target/'keys'/'first.key'
            key.touch()
            (target/'session.json').write_text(json.dumps({'run': 'vaio-dross', 'source': 'abc',
                                                          'address': 'example.invalid'}))
            argv, session = perf.session_ssh('vaio', state)
            self.assertIn(str(key), argv)
            self.assertEqual(argv[-1], 'root@example.invalid')
            self.assertEqual(session['source'], 'abc')


if __name__ == '__main__':
    unittest.main()
