#!/usr/bin/env python3
import importlib.util
import json
from pathlib import Path
import tempfile
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

SPEC = importlib.util.spec_from_file_location('hardware_server', Path(__file__).with_name('hardware-server.py'))
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class HardwareServerTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.out = Path(self.temporary.name)
        self.server = MODULE.make_server('127.0.0.1', 0, self.out)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f'http://127.0.0.1:{self.server.server_address[1]}'

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temporary.cleanup()

    def request(self, path, body=None):
        return urlopen(Request(self.url + path, data=None if body is None else json.dumps(body).encode(),
                               headers={'Content-Type': 'application/json'}), timeout=5)

    def test_page_payload_and_navigation_keep_identity(self):
        with self.request('/?target=hallow&run=first') as response:
            self.assertEqual(response.headers['Cache-Control'], 'no-store')
            self.assertIn(b'WebAssembly.instantiate', response.read())
        with self.request('/payload?target=hallow&run=first') as response:
            self.assertEqual(json.load(response), {'target': 'hallow', 'run': 'first', 'text': 'Café 日本語', 'values': [17, 20, 5]})
        with self.request('/navigate?target=hallow&run=first') as response:
            self.assertIn(b'location.replace', response.read())

    def test_reports_preserve_independent_targets_and_failures(self):
        for target, passed in [('hallow', True), ('five', False)]:
            body = {'target': target, 'run': 'first', 'stage': 'complete', 'passed': passed, 'checks': []}
            with self.request(f'/report?target={target}&run=first', body) as response:
                self.assertEqual(json.load(response), {'recorded': True})
        rows = [json.loads(line)['report'] for line in (self.out / 'reports.jsonl').read_text().splitlines()]
        self.assertEqual([(row['target'], row['passed']) for row in rows], [('hallow', True), ('five', False)])

    def test_rejects_missing_mismatched_and_oversized_reports(self):
        for path, body in [('/report?target=hallow&run=x', {'target': 'five', 'run': 'x'}),
                           ('/report?target=hallow&run=x', {'target': 'hallow', 'run': 'x', 'text': 'x' * 65536}),
                           ('/?target=../hallow&run=x', None)]:
            with self.assertRaises(HTTPError) as result:
                self.request(path, body)
            self.assertEqual(result.exception.code, 400)
            result.exception.close()
        self.assertFalse((self.out / 'reports.jsonl').exists())


if __name__ == '__main__':
    unittest.main()
