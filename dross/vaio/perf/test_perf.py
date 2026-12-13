"""Controller-only regression tests: no connection to a guest."""
import json
from pathlib import Path
import tempfile
import unittest

import perf


class PlatformRecords(unittest.TestCase):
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
