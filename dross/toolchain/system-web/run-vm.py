#!/usr/bin/env python3
"""Build the native Axum application and run its x86_64 Oscar VM."""
import argparse
import http.client
import json
from pathlib import Path
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import network_vm


def request(port, path):
    connection = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
    try:
        connection.request('GET', path)
        response = connection.getresponse()
        if response.status != 200:
            raise ValueError(f'{path} returned HTTP {response.status}')
        return response.headers.get_content_type(), response.read()
    finally:
        connection.close()


def check(port):
    content_type, body = request(port, '/api/system')
    if content_type != 'application/json':
        raise ValueError('Expected application/json for /api/system')
    data = json.loads(body)
    if not (data['architecture'] == 'x86_64' and data['cpu_count'] == 4 and
            data['memory_bytes'] > 0 and data['uptime_seconds'] >= 0):
        raise ValueError(f'Unexpected guest system information: {data}')
    content_type, body = request(port, '/')
    if content_type != 'text/html' or b'Physical memory' not in body:
        raise ValueError('Missing system page')
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', type=int, default=8080, help='Loopback port on the host (default 8080)')
    parser.add_argument('--check', action='store_true', help='Verify the HTML and JSON over HTTP, then stop the VM')
    parser.add_argument('--log', type=Path, help='New file for the guest console')
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error('--port must be in 1..65535')
    out = HERE / 'target/vm'
    toolchain = HERE.parent
    subprocess.run([sys.executable, HERE / 'build.py'], check=True)
    web = toolchain / 'target/build/x86_64-unknown-dross/release/oscar-system-web'
    image = network_vm.stage(out, HERE / 'init.conf', {'oscar-system-web': web})
    if args.log:
        log = args.log
    else:
        trees = subprocess.check_output(['git', 'worktree', 'list', '--porcelain', '-z'], cwd=HERE)
        primary = Path(trees.split(b'\0', 1)[0].removeprefix(b'worktree ').decode())
        log = primary / 'results/system-web' / f'console-{time.time_ns()}.log'
    url = f'http://127.0.0.1:{args.port}'
    print(f'Guest console: {log}', flush=True)
    with network_vm.boot(image, log, args.port, 8080) as guest:
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            if guest.poll() is not None:
                raise SystemExit(f'Guest exited with {guest.returncode}. See {log}')
            if 'netd: Netstack3 ready' not in log.read_text(errors='replace'):
                time.sleep(.25)
                continue
            try:
                data = check(args.port)
                break
            except (TimeoutError, ConnectionError):
                time.sleep(.25)
        else:
            raise SystemExit(f'No HTTP response from guest. See {log}')
        print(f'{url}/  {json.dumps(data)}', flush=True)
        if not args.check:
            try:
                raise SystemExit(guest.wait())
            except KeyboardInterrupt:
                pass


if __name__ == '__main__':
    main()
