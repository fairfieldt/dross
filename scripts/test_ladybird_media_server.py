import hashlib
import http.client
import importlib.util
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location('media_server', HERE / 'ladybird-media-server.py')
MEDIA = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MEDIA)


class MediaHTTP(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.source = root / 'source'
        self.source.mkdir()
        self.payload = b'0123456789abcdef'
        (self.source / 'clip').write_bytes(self.payload)
        fixture = {'/clip.webm': ('clip', hashlib.sha256(self.payload).hexdigest(), 'video/webm')}
        patched = patch.dict(MEDIA.FIXTURES, fixture, clear=True)
        patched.start()
        self.addCleanup(patched.stop)
        self.server = MEDIA.make_server('127.0.0.1', 0, self.source, root / 'evidence')
        self.worker = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.worker.start()
        self.addCleanup(self.stop)

    def stop(self):
        self.server.shutdown()
        self.worker.join()
        self.server.server_close()

    def request(self, method='GET', value=None):
        connection = http.client.HTTPConnection(*self.server.server_address, timeout=3)
        try:
            connection.request(method, '/clip.webm', headers={} if value is None else {'Range': value})
            response = connection.getresponse()
            return response.status, dict(response.getheaders()), response.read()
        finally:
            connection.close()

    def test_ranges_return_only_requested_bytes_with_matching_headers(self):
        for value, start, end in [('bytes=2-6', 2, 6), ('bytes=12-', 12, 15), ('bytes=-3', 13, 15), ('bytes=14-99', 14, 15)]:
            with self.subTest(value=value):
                status, headers, body = self.request(value=value)
                self.assertEqual(status, 206)
                self.assertEqual(headers['Content-Range'], f'bytes {start}-{end}/16')
                self.assertEqual(int(headers['Content-Length']), len(body))
                self.assertEqual(body, self.payload[start:end + 1])

    def test_invalid_ranges_cannot_return_unrequested_media(self):
        for value in ('bytes=16-', 'bytes=5-2', 'bytes=-0', 'bytes=0-1,3-4', 'bytes=-'):
            with self.subTest(value=value):
                status, headers, body = self.request(value=value)
                self.assertEqual((status, headers['Content-Range'], body), (416, 'bytes */16', b''))

    def test_head_describes_identical_full_or_partial_resource_without_body(self):
        for value, expected in [(None, (200, '16')), ('bytes=2-6', (206, '5'))]:
            status, headers, body = self.request('HEAD', value)
            self.assertEqual((status, headers['Content-Length']), expected)
            self.assertEqual(body, b'')

    def test_changed_pinned_source_is_rejected_before_server_start(self):
        (self.source / 'clip').write_bytes(b'a changed fixture')
        with self.assertRaisesRegex(ValueError, 'Pinned media changed'):
            MEDIA.load_assets(self.source)


if __name__ == '__main__':
    unittest.main()
