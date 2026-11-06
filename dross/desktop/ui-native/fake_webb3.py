"""A webb3 server for test-qemu.py --webb3: one task, with a message and a picture. Records what the client asks."""
import base64, hashlib, json, socket, ssl, struct, threading, time, zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from fake_dns import NameServer

KEY = 'webb3-test-key'
NAME = 'webb3.test'
TASK = 'claude:1'


def png(width, height, colour):
    """A plain picture, so that the test needs no image library."""
    row = b'\0' + bytes(colour) * width
    chunk = lambda kind, body: struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(row * height)) + chunk(b'IEND', b''))


PICTURE = png(96, 64, (40, 120, 220))
BLOB = hashlib.sha256(PICTURE).hexdigest()
# A left-to-right, top-to-bottom gradient, 160x96, so that a wrong decode shows.
JPEG = base64.b64decode(
    '/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQA'
    'AAABAAAAoKADAAQAAAABAAAAYAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmA'
    'CZjs+EJ+/8AAEQgAYACgAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQE'
    'AAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldY'
    'WVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk'
    '5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMR'
    'BAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdo'
    'aWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz'
    '9PX29/j5+v/bAEMAAgICAgICBAICBAYEBAQGCAYGBgYICggICAgICgwKCgoKCgoMDAwMDAwMDA4ODg4ODhAQEBAQEhISEhISEhIS'
    'Ev/bAEMBAwMDBQQFCAQECBMNCw0TExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTExMTE//dAAQA'
    'Cv/aAAwDAQACEQMRAD8A/FGOx9qvR2PtXRx2PtV+Kx9q/oqeKPn8LjTnY7H2q/HY+1dHHY+1X47H2rkniz6LC47zOcjsfatCOx9q'
    '6KOx9qvxWPtXJPFn0WFxvmc7HY+1X4rH2ro47H2q/HY+1cc8UfRYXGnOR2PtWhHY+1dFHY+1X47H2rkniz6LC4052Kx9qvx2PtXR'
    'x2PtV+Ox9q454s+iwuO8znI7H2rQjsfauijsfar8dj7VyTxZ9Fhcb5nOx2PtV+Ox9q6OOx9qvx2PtXHPFn0WFxpzsdj7Vejsfauj'
    'jsfar8Vj7VyTxZ9Fhcac7HY+1X47H2ro47H2q/HY+1cc8WfRYXHeZ//Q/LSOx9q0I7H2roo7H2rQjsfav2WeLPy/C405yOx9qvx2'
    'PtXRx2PtV+Ox9q454s+jwuN8znY7H2q/HY+1dFHY+1aEdj7VyTxZ9Dhcd5nOR2PtV+Ox9q6OOx9qvx2PtXHPFn0eFx3mc7HY+1X4'
    '7H2roo7H2rQjsfauSeLPocLjTnI7H2q/HY+1dHHY+1X47H2rkniz6LC43zOdjsfar8dj7V0Udj7VoR2PtXHPFn0WFx3mc5HY+1X4'
    '7H2ro47H2q/HY+1ck8WfRYXHeZzkdj7VoR2PtXRR2PtWhHY+1cc8WfRYXGnOR2PtV+Ox9q6OOx9qvx2PtXJPFn0WFxvmf//R+GI7'
    'H2q/HY+1dHHY+1X47H2r7+eLPwDC47zOdjsfar8dj7V0Udj7VoR2PtXJPFn0WFxvmc5HY+1X4rH2ro47H2q/HY+1cc8WfRYXHeZz'
    'kdj7VoR2PtXRR2PtWhHY+1ck8WfRYXG+Zzkdj7Vfisfaujjsfar8dj7VxzxZ9Fhcd5nOR2PtWhHY+1dFHY+1aEdj7VyTxZ9Fhcb5'
    'nOR2PtV+Ox9q6OOx9qvx2PtXJPFn0WFx3mc7HY+1X47H2roo7H2rQjsfauOeKPosLjfM5yOx9qvx2PtXRx2PtV+Ox9q5J4s+iwuO'
    '8znY7H2q/HY+1dFHY+1aEdj7VxzxZ9Fhcb5n/9L58jsfar8Vj7V0cdj7Vfjsfavaniz+UcLjvM5yOx9q0I7H2roo7H2rQjsfauOe'
    'LPosLjvM5yOx9qvx2PtXRx2PtV+Ox9q5J4s+iwuN8znY7H2q/HY+1dFHY+1aEdj7VxzxZ9Fhcac5HY+1X47H2ro47H2q/HY+1ck8'
    'WfQ4XHeZzsdj7Vfjsfaujjsfar8dj7VxzxZ9Fhcd5nOR2PtV+Ox9q6OOx9qvx2PtXJPFn0WFxvmc7HY+1X47H2roo7H2rQjsfauS'
    'eLPosLjTnI7H2q/FY+1dHHY+1X47H2rjniz6LC47zOcjsfatCOx9q6KOx9q0I7H2rkniz6LC47zP/9PAjsfar8dj7V0Udj7VoR2P'
    'tXJPFn8Q4XHHOR2PtV+Ox9q6OOx9qvx2PtXHPFn0WFxvmc7HY+1X47H2ro47H2q/HY+1cc8WfRYXHHOR2PtV+Ox9q6OOx9qvx2Pt'
    'XJPFn0WFxpzsdj7VfisfauijsfatCOx9q454s+iwuOOcjsfar8dj7V0cdj7VfjsfauSeLPosLjfM5yOx9q0I7H2roo7H2rQjsfau'
    'SeLPosLjjnI7H2q/HY+1dHHY+1X47H2rjniz6LC4052Ox9qvx2PtXRR2PtWhHY+1ck8WfRYXHHOR2PtV+Ox9q6OOx9qvx2PtXHPF'
    'n0WFxvmf/9T0WOx9qvx2PtXRx2PtV+Ox9q+Oniz/ADywuOOcjsfar8dj7V0cdj7VfjsfauOeLPosLjvM52Ox9qvx2PtXRx2PtV+O'
    'x9q5J4s+iwuO8znI7H2q/HY+1dHHY+1X47H2rjniz6LC4052Ox9qvx2PtXRx2PtV+Ox9q5J4s+iwuOOcjsfar8dj7V0cdj7Vfjsf'
    'auOeLPosLjvM52Ox9qvx2PtXRx2PtV+Ox9q5J4s+iwuO8znI7H2q/HY+1dHHY+1X47H2rjniz6LC4052Ox9qvx2PtXRx2PtV+Ox9'
    'q5J4s+iwuOOcjsfar8dj7V0cdj7VfjsfauSeLPosLjvM/9k=')
JPEG_BLOB = hashlib.sha256(JPEG).hexdigest()
SESSION = {'id': TASK, 'number': 1, 'title': 'Check the fuses', 'lifecycle': 'waiting', 'machineName': 'trashcan',
           'project': 'dross', 'createdAt': 1, 'headSeq': 2, 'epoch': 1, 'reviewed': True,
           'control': {'can': {'send': True, 'interrupt': True}}}
ITEMS = [
    {'id': 'i1', 'ord': 1, 'seq': 1, 'kind': 'userMessage', 'content': [{'type': 'text', 'text': 'How are the fuses?'}]},
    {'id': 'i2', 'ord': 2, 'seq': 2, 'kind': 'agentMessage', 'content': [
        {'type': 'text', 'text': 'All **fine**. Here they are:'},
        {'type': 'image', 'mediaType': 'image/png', 'blob': BLOB},
        {'type': 'image', 'mediaType': 'image/jpeg', 'blob': JPEG_BLOB}]},
]


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def setup(self):
        if self.server.tls:
            self.request.do_handshake()
        super().setup()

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
        if path == f'/api/blobs/{JPEG_BLOB}':
            return self.respond(JPEG, 'image/jpeg')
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
        self.respond(b'{"blob":"feed"}' if self.path == '/api/blobs' else b'{}')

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


class FaultHandler(Handler):
    """For test-qemu.py --webb3-net. Its streams end when the client goes, and it sees exactly when."""

    def hold(self):
        try:
            while self.connection.recv(4096):
                pass
        except OSError:
            pass

    def do_GET(self):
        s = self.server
        s.record('GET', self.path, None, True)
        cookie = self.headers.get('Cookie', '')
        if 'webb3_session=wrong' in cookie:
            return self.respond(b'{"error":"key"}', status=401)
        path, _, query = self.path.partition('?')
        if path == '/api/events':
            return self.stream(query, 'silent-stream' in cookie and 'list=1' in query)
        if path.startswith('/api/machines/'):
            return self.machine(path.split('/')[3])
        if path == '/api/blobs/good':
            return self.respond(PICTURE, 'image/png')
        if path == '/api/blobs/hold':
            return self.held(path)
        if path.startswith('/api/blobs/'):
            return self.respond(b'', status=403)
        self.respond(b'{}')

    def held(self, name):
        self.server.note(name, 'opened')
        self.hold()
        self.server.note(name, 'closed')
        self.close_connection = True

    def machine(self, name):
        if name == 'error':
            return self.respond(b'{"error":"it broke"}', status=500)
        if name == 'silent':
            return self.held(name)
        if name == 'hold':
            return self.held(name)
        if name == 'cut':
            self.wfile.write(b'HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx')
            self.close_connection = True
            return
        if name == 'reset':
            self.wfile.write(b'HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nx')
            self.wfile.flush()
            self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack('ii', 1, 0))
            self.close_connection = True
            return
        self.respond(b'{"folders":[]}')

    def stream(self, query, silent):
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        if not silent:
            text = 'event: hello\ndata: {}\n\n'
            self.wfile.write(f'{len(text):x}\r\n{text}\r\n'.encode())
        self.wfile.flush()
        if 'flood' in query:
            return self.flood(query)
        self.held(query)

    def flood(self, name):
        """As much as it will take, so that closing leaves data unread, until a write fails."""
        self.server.note(name, 'opened')
        text = ': ' + 'n' * 60000 + '\n'
        piece = f'{len(text):x}\r\n{text}\r\n'.encode()
        try:
            while True:
                self.wfile.write(piece)
                self.wfile.flush()
        except OSError:
            pass
        self.server.note(name, 'closed')
        self.close_connection = True

    def do_POST(self):
        length = int(self.headers.get('Content-Length', 0))
        if '/big/' not in self.path:
            self.rfile.read(length)
            return self.respond(b'{}')
        # Slowly, so that the client has to wait to write.
        body = b''
        while len(body) < length:
            body += self.rfile.read(min(1 << 17, length - len(body)))
            time.sleep(0.05)
        self.server.big = body
        self.respond(b'{}')


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, certificate=None, key=None):
        # On loopback: QEMU's user network connects from this machine for the guest's 10.0.2.2.
        super().__init__(('127.0.0.1', 0), Handler)
        self.tls = None
        if certificate:
            self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.tls.load_cert_chain(certificate, key)
        self.dns = NameServer(NAME)
        self.refused = 0
        self.done = threading.Event()
        self.lock = threading.Lock()
        self.requests = []

    def get_request(self):
        connection, peer = super().get_request()
        if self.tls:
            connection = self.tls.wrap_socket(connection, server_side=True, do_handshake_on_connect=False)
        return connection, peer

    def handle_error(self, request, client_address):
        with self.lock:
            self.refused += 1

    @property
    def port(self):
        return self.server_address[1]

    def record(self, method, path, body, authorized):
        with self.lock:
            self.requests.append((method, path, body, authorized))

    def seen(self, method, path):
        with self.lock:
            return [r for r in self.requests if r[0] == method and r[1].startswith(path)]


class FaultServer(Server):
    def __init__(self, certificate=None, key=None):
        super().__init__(certificate, key)
        self.RequestHandlerClass = FaultHandler
        self.big = None
        self.times = {}

    def note(self, name, what):
        with self.lock:
            self.times[name, what] = time.monotonic()
