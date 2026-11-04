"""A webb3 server for test-qemu.py --webb3: one task, with a message and a picture. Records what the client asks."""
import hashlib, json, struct, threading, zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

KEY = 'webb3-test-key'
TASK = 'claude:1'


def png(width, height, colour):
    """A plain picture, so that the test needs no image library."""
    row = b'\0' + bytes(colour) * width
    chunk = lambda kind, body: struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(row * height)) + chunk(b'IEND', b''))


PICTURE = png(96, 64, (40, 120, 220))
BLOB = hashlib.sha256(PICTURE).hexdigest()
SESSION = {'id': TASK, 'number': 1, 'title': 'Check the fuses', 'lifecycle': 'waiting', 'machineName': 'trashcan',
           'project': 'dross', 'createdAt': 1, 'headSeq': 2, 'epoch': 1, 'reviewed': True,
           'control': {'can': {'send': True, 'interrupt': True}}}
ITEMS = [
    {'id': 'i1', 'ord': 1, 'seq': 1, 'kind': 'userMessage', 'content': [{'type': 'text', 'text': 'How are the fuses?'}]},
    {'id': 'i2', 'ord': 2, 'seq': 2, 'kind': 'agentMessage', 'content': [
        {'type': 'text', 'text': 'All **fine**. Here they are:'},
        {'type': 'image', 'mediaType': 'image/png', 'blob': BLOB}]},
]


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def respond(self, body, kind='application/json', status=200):
        self.send_response(status)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def authorized(self):
        return f'webb3_session={KEY}' in self.headers.get('Cookie', '')

    def do_GET(self):
        self.server.record('GET', self.path, None, self.authorized())
        if not self.authorized():
            return self.respond(b'{"error":"key"}', status=401)
        path = self.path.split('?')[0]
        if path == '/api/events':
            return self.events()
        if path == f'/api/blobs/{BLOB}':
            return self.respond(PICTURE, 'image/png')
        document = {
            '/api/sessions': {'sessions': [SESSION]},
            '/api/inbox': {'items': []},
            '/api/permissions': {'permissions': []},
            '/api/machines': {'machines': []},
            f'/api/sessions/{TASK}/items': {'epoch': 1, 'headSeq': 2, 'hasMore': False, 'items': ITEMS},
        }.get(path)
        if document is None:
            return self.respond(b'{"error":"not here"}', status=404)
        self.respond(json.dumps(document).encode())

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        self.server.record('POST', self.path, body.decode(errors='replace'), self.authorized())
        self.respond(b'{}')

    def events(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        chunk = lambda text: self.wfile.write(f'{len(text):x}\r\n{text}\r\n'.encode())
        try:
            chunk('event: hello\ndata: {}\n\n')
            self.wfile.flush()
            while not self.server.done.wait(5):
                chunk(': keep-alive\n\n')
                self.wfile.flush()
        except OSError:
            pass
        self.close_connection = True


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        # On loopback: QEMU's user network connects from this machine for the guest's 10.0.2.2.
        super().__init__(('127.0.0.1', 0), Handler)
        self.done = threading.Event()
        self.lock = threading.Lock()
        self.requests = []

    @property
    def port(self):
        return self.server_address[1]

    def record(self, method, path, body, authorized):
        with self.lock:
            self.requests.append((method, path, body, authorized))

    def seen(self, method, path):
        with self.lock:
            return [r for r in self.requests if r[0] == method and r[1].startswith(path)]
