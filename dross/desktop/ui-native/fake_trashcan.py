"""A trashcan server, with a name server, for test-qemu.py --chat-network. Records what the client asks."""
import json, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from fake_dns import NameServer

NAME = 'trashcan.test'
REPLY = ['Scram', ', ', 'I am busy', '!']


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.record('GET', self.path, None, self.headers.get('Host'))
        body = json.dumps({'data': [{'id': 'test-model'}]} if self.path == '/v1/models' else {'error': {'message': 'not here'}}).encode()
        self.send_response(200 if self.path == '/v1/models' else 404)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0))).decode(errors='replace')
        self.server.record('POST', self.path, body, self.headers.get('Host'))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        chunk = lambda text: self.wfile.write(f'{len(text):x}\r\n{text}\r\n'.encode())
        for delta in REPLY:
            chunk('data: ' + json.dumps({'type': 'response.output_text.delta', 'delta': delta}) + '\n\n')
            self.wfile.flush()
        chunk('data: {"type":"response.completed"}\n\n')
        self.wfile.write(b'0\r\n\r\n')
        self.close_connection = True


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        # On loopback: QEMU's user network connects from this machine for the guest's 10.0.2.2.
        super().__init__(('127.0.0.1', 0), Handler)
        self.lock = threading.Lock()
        self.requests = []
        self.dns = NameServer(NAME)

    @property
    def port(self):
        return self.server_address[1]

    def record(self, method, path, body, host):
        with self.lock:
            self.requests.append((method, path, body, host))

    def seen(self, method, path):
        with self.lock:
            return [r for r in self.requests if r[0] == method and r[1] == path]
