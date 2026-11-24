#!/usr/bin/env python3
"""Serve pinned media through an ordinary website; no test-image or hardware grants.

Open /?target=NAME&run=UNIQUE_ID. Reports establish image/video/audio decoding and
muted playback control, not audible playback, physical input, or scanout.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import struct
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
UPSTREAM_REVISION = '9b0603ab09b999895e0b9309391dfa7387e8d62d'
FIXTURES = {
    '/grid.png': ('Tests/LibWeb/Ref/expected/wpt-import/jpegxl/resources/3x3_srgb_lossless.png', '55f0286afc2ef2c68b27eae139356b6ece5f060e5d42938a861853e43c7094f7', 'image/png'),
    '/grid.jxl': ('Tests/LibWeb/Ref/input/wpt-import/jpegxl/resources/3x3_srgb_lossless.jxl', '5267a5d6c4352d39705cec58b621d12be4cf1837aa83a38549156c878b928451', 'image/jxl'),
    '/clip.webm': ('Tests/LibMedia/vp9_in_webm.webm', 'b198699eaab14ecd789104f66889d56ffbbbbd1ada0fb7c7427c95dda45b0440', 'video/webm'),
}


def wave():
    samples = struct.pack('<hh', 8192, -8192) * 480
    return (b'RIFF' + struct.pack('<I', 36 + len(samples)) + b'WAVEfmt ' +
            struct.pack('<IHHIIHH', 16, 1, 2, 48000, 192000, 4, 16) +
            b'data' + struct.pack('<I', len(samples)) + samples)


def load_assets(source):
    assets = {}
    for url, (name, expected, kind) in FIXTURES.items():
        data = (source / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != expected:
            raise ValueError(f'Pinned media changed: {name}')
        assets[url] = (data, kind)
    assets['/samples.wav'] = (wave(), 'audio/wav')
    return assets


def byte_range(value, size):
    if value is None:
        return 0, size - 1
    match = re.fullmatch(r'bytes=(\d*)-(\d*)', value)
    if not match or not any(match.groups()):
        raise ValueError('invalid range')
    first, last = match.groups()
    if not first:
        count = int(last)
        if count <= 0:
            raise ValueError('invalid suffix')
        return max(0, size - count), size - 1
    start, end = int(first), int(last) if last else size - 1
    if start >= size or end < start:
        raise ValueError('range outside media')
    return start, min(end, size - 1)


def make_server(bind, port, source, out):
    assets = load_assets(source)
    page = (HERE / 'ladybird-media-page.html').read_bytes()
    shared = ROOT / 'dross/desktop/ladybird/vm/hardware-server.py'
    spec = importlib.util.spec_from_file_location('ladybird_hardware_server', shared)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    server = module.make_server(bind, port, out)
    base = server.RequestHandlerClass

    class MediaHandler(base):
        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/' and self.identity() is not None:
                self.reply(200, page, 'text/html; charset=utf-8')
                return
            if path not in assets:
                super().do_GET()
                return
            data, kind = assets[path]
            try:
                start, end = byte_range(self.headers.get('Range'), len(data))
            except ValueError:
                self.send_response(416)
                self.send_header('Content-Range', f'bytes */{len(data)}')
                self.send_header('Content-Length', '0')
                self.end_headers()
                return
            partial = self.headers.get('Range') is not None
            self.send_response(206 if partial else 200)
            self.send_header('Content-Type', kind)
            self.send_header('Content-Length', str(end - start + 1))
            self.send_header('Accept-Ranges', 'bytes')
            self.send_header('Cache-Control', 'no-store')
            if partial:
                self.send_header('Content-Range', f'bytes {start}-{end}/{len(data)}')
            self.end_headers()
            if self.command != 'HEAD':
                self.wfile.write(data[start:end + 1])

        def do_HEAD(self):
            if urlsplit(self.path).path in assets:
                self.do_GET()
            else:
                self.send_error(405)

    server.RequestHandlerClass = MediaHandler
    manifest = {'upstream_revision': UPSTREAM_REVISION, 'source': str(source.resolve()),
                'bind': bind, 'port': server.server_address[1],
                'assets': {url: {'sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data), 'content_type': kind} for url, (data, kind) in assets.items()},
                'page_sha256': hashlib.sha256(page).hexdigest(),
                'server_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                'shared_server_sha256': hashlib.sha256(shared.read_bytes()).hexdigest(),
                'claims': 'Image/PCM/video decode and muted playback controls; no audible, HID or scanout claim'}
    (out / 'server.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return server


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bind', required=True)
    parser.add_argument('--port', type=int, default=8125)
    parser.add_argument('--source', type=Path, default=ROOT / 'dross/desktop/ladybird/target/upstream')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    server = make_server(args.bind, args.port, args.source, args.out)
    print(f'Listening on {args.bind}:{server.server_address[1]}', flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == '__main__':
    main()
