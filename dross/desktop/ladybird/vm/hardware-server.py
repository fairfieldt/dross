#!/usr/bin/env python3
"""Ordinary website for CPU browser hardware checks, without privileged desktop grants.

Run on a reachable private LAN address, then open URL/?target=NAME&run=UNIQUE_ID
through the normal launcher. Each POST is preserved in reports.jsonl; HTTP and
page source identities are retained beside it. The reports establish page/API
behavior, not physical input, displayed pixels, or hardware acceleration.
"""
import argparse
from datetime import datetime, timezone
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import threading
from urllib.parse import parse_qs, urlsplit

HERE = Path(__file__).resolve().parent
NAVIGATION = b'''<!doctype html><meta charset="utf-8"><title>Navigation check</title><p>Returning to the checks...</p><script>
const q=new URLSearchParams(location.search),key='ladybird.hardware.'+q.get('target')+'.'+q.get('run');
try {const result=JSON.parse(sessionStorage.getItem(key));result.navigation_seen=true;sessionStorage.setItem(key,JSON.stringify(result));q.set('stage','returned');location.replace('/?'+q);}
catch(error){document.body.textContent='Navigation failed: '+error;}
</script>'''


def make_server(bind, port, out):
    page = (HERE / 'hardware-page.html').read_bytes()
    out.mkdir(parents=True, exist_ok=True)
    lock = threading.Lock()

    def record(name, value):
        with lock, (out / name).open('a') as stream:
            stream.write(json.dumps({'utc': datetime.now(timezone.utc).isoformat(), **value}, ensure_ascii=False) + '\n')

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            record('http.jsonl', {'peer': self.client_address[0], 'message': fmt % args})

        def reply(self, status, body, kind='application/json; charset=utf-8'):
            self.send_response(status)
            self.send_header('Content-Type', kind)
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Cache-Control', 'no-store')
            self.send_header('X-Content-Type-Options', 'nosniff')
            self.end_headers()
            self.wfile.write(body)

        def identity(self):
            query = parse_qs(urlsplit(self.path).query)
            result = {key: query.get(key, [''])[0] for key in ('target', 'run')}
            if any(not re.fullmatch(r'[A-Za-z0-9_.-]{1,100}', value) for value in result.values()):
                return None
            return result

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/health':
                self.reply(200, b'{"ready":true}\n')
                return
            identity = self.identity()
            if identity is None:
                self.reply(400, b'{"error":"target and run are required"}\n')
            elif path == '/':
                self.reply(200, page, 'text/html; charset=utf-8')
            elif path == '/navigate':
                self.reply(200, NAVIGATION, 'text/html; charset=utf-8')
            elif path == '/payload':
                self.reply(200, json.dumps({**identity, 'text': 'Café 日本語', 'values': [17, 20, 5]}, ensure_ascii=False).encode())
            else:
                self.reply(404, b'{}\n')

        def do_POST(self):
            identity = self.identity()
            if urlsplit(self.path).path != '/report' or identity is None:
                self.reply(404, b'{}\n')
                return
            try:
                length = int(self.headers.get('Content-Length', '0'))
                if not 0 < length <= 65536:
                    raise ValueError('report length')
                self.connection.settimeout(10)
                body = json.loads(self.rfile.read(length))
                if not isinstance(body, dict) or any(body.get(k) != v for k, v in identity.items()):
                    raise ValueError('report identity')
            except (ValueError, OSError):
                self.reply(400, b'{"error":"invalid report"}\n')
                return
            record('reports.jsonl', {'peer': self.client_address[0], 'report': body})
            self.reply(200, b'{"recorded":true}\n')

    server = ThreadingHTTPServer((bind, port), Handler)
    server.daemon_threads = True
    manifest = {'bind': bind, 'port': server.server_address[1], 'page_sha256': hashlib.sha256(page).hexdigest(),
                'server_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                'report': str(out / 'reports.jsonl'), 'claims': 'Page/API checks; external physical captures and process lifecycle evidence required'}
    (out / 'server.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return server


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True)
    parser.add_argument('--port', type=int, default=8124)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    server = make_server(args.bind, args.port, args.out)
    print(f'Listening on {args.bind}:{server.server_address[1]}', flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == '__main__':
    main()
