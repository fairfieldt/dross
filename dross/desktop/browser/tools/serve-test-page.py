#!/usr/bin/env python3
"""Serve the browser's scripted test page over HTTP or HTTPS, and log each request.

The page is engine/m2/window-page.html with its title replaced, so the window
script can tell it from the built-in copy and run the same interaction on it.
Every request is appended to --log as one JSON line (client, method, path,
user agent, status), which records what the browser actually fetched.
"""
import argparse
import html
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
import time

PAGE = Path(__file__).resolve().parents[1]/'engine/m2/window-page.html'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True, help='Address to listen on')
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--title', required=True, help='Title for the served page')
    parser.add_argument('--log', type=Path, required=True)
    parser.add_argument('--cert', type=Path, help='PEM certificate chain: serve HTTPS')
    parser.add_argument('--key', type=Path, help='PEM private key for --cert')
    args = parser.parse_args()
    assert bool(args.cert) == bool(args.key), '--cert and --key go together'
    page = PAGE.read_text()
    assert page.count('Local page') == 2
    body = page.replace('<title>Local page</title>', f'<title>{html.escape(args.title)}</title>').encode()
    log = args.log.open('a', buffering=1)

    class Handler(BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'

        def do_GET(self):
            status = 200 if self.path == '/page' else 404
            data = body if status == 200 else b'not found\n'
            self.send_response(status)
            self.send_header('Content-Type', 'text/html; charset=utf-8' if status == 200 else 'text/plain')
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(data)
            log.write(json.dumps({'time': time.time(), 'client': self.client_address[0],
                                  'method': 'GET', 'path': self.path, 'status': status,
                                  'user_agent': self.headers.get('User-Agent'),
                                  'tls': args.cert is not None}) + '\n')

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer((args.bind, args.port), Handler)
    if args.cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(args.cert, args.key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
    print(f"serving {'https' if args.cert else 'http'}://{args.bind}:{args.port}/page title={args.title!r}", flush=True)
    server.serve_forever()


if __name__ == '__main__':
    main()
