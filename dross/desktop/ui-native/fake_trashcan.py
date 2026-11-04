"""A trashcan server and a name server for test-qemu.py --chat-network. Records what the client asks."""
import json, socket, struct, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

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
        self.names = []
        self.dns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.dns.bind(('127.0.0.1', 0))
        threading.Thread(target=self.answer_names, daemon=True).start()

    @property
    def port(self):
        return self.server_address[1]

    @property
    def dns_port(self):
        return self.dns.getsockname()[1]

    def record(self, method, path, body, host):
        with self.lock:
            self.requests.append((method, path, body, host))

    def seen(self, method, path):
        with self.lock:
            return [r for r in self.requests if r[0] == method and r[1] == path]

    def answer_names(self):
        """A record for NAME, in 10.0.2.2, the guest's address for this machine; no data for other questions."""
        while True:
            query, peer = self.dns.recvfrom(512)
            labels, at = [], 12
            while query[at]:
                labels.append(query[at + 1:at + 1 + query[at]].decode())
                at += query[at] + 1
            kind = struct.unpack('>H', query[at + 1:at + 3])[0]
            question = query[12:at + 5]
            name = '.'.join(labels)
            with self.lock:
                self.names.append((name, kind))
            answer = b''
            if name == NAME and kind == 1:
                answer = b'\xc0\x0c' + struct.pack('>HHIH', 1, 1, 60, 4) + bytes([10, 0, 2, 2])
            code = 0 if name == NAME else 3
            header = query[:2] + struct.pack('>HHHHH', 0x8180 | code, 1, 1 if answer else 0, 0, 0)
            self.dns.sendto(header + question + answer, peer)
