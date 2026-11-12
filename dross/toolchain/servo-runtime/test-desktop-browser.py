#!/usr/bin/env python3
"""Use the Browser in the AArch64 VM desktop as a person would, across two boots.

Takes a desktop built with `cargo xtask image aarch64 --out DIR -- --browser ELF
--browser-roots PEM` and runs it headless twice on one copy of its data disk.
Each boot opens the launcher with Super-Space, starts Browser by name, focuses the
address bar with Ctrl-L and types a fixture URL served from this host (the guest
reaches it as 10.0.2.2). The first boot stores a fresh nonce in the page's
localStorage; the second loads the page without it and must report the stored
value, read back from the browser's profile on the disk. The page reports its
title to the fixture server, whose request log is the check; screen dumps and
serial logs are kept as evidence.
"""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parents[3]
SERVE = REPO/'dross/desktop/browser/tools/serve-test-page.py'
RUN = REPO/'dross/aarch64/run-desktop.py'


class Qmp:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(15)
        self.socket.connect(str(path))
        self.stream = self.socket.makefile('rwb', buffering=0)
        json.loads(self.stream.readline())
        self.command('qmp_capabilities')

    def command(self, name, arguments=None):
        self.stream.write(json.dumps({'execute': name, 'arguments': arguments or {}}).encode() + b'\n')
        while True:
            reply = json.loads(self.stream.readline())
            if 'error' in reply:
                raise RuntimeError(reply)
            if 'return' in reply:
                return reply['return']

    def key(self, code, down):
        self.command('input-send-event', {'events': [
            {'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': code}}}]})
        time.sleep(.08)

    def tap(self, code, *held):
        for modifier in held:
            self.key(modifier, True)
        self.key(code, True)
        self.key(code, False)
        for modifier in reversed(held):
            self.key(modifier, False)

    def type(self, text):
        names = {' ': 'spc', '-': 'minus', '/': 'slash', '.': 'dot', ':': 'semicolon', '?': 'slash',
                 '=': 'equal', '_': 'minus'}
        for character in text:
            shifted = character in ':?_' or character.isupper()
            code = names.get(character, character.lower())
            self.tap(code, *(['shift'] if shifted else []))


def wait_for(path, pattern, seconds, what):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if path.exists():
            match = re.search(pattern, path.read_text(errors='replace'))
            if match:
                return match
        time.sleep(.25)
    raise RuntimeError(f'{what}: not seen within {seconds}s')


def boot(desktop, out, name, url, expected, server_log):
    """One VM boot: start Browser from the launcher, load url, wait for the reported title."""
    process = subprocess.Popen([sys.executable, str(RUN), str(desktop), '--headless'],
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                               start_new_session=True)
    result = {'name': name, 'url': url, 'expected': expected, 'checks': {}}
    run = None
    try:
        for line in process.stdout:
            if line.startswith('RUN_DIRECTORY='):
                run = Path(line.split('=', 1)[1].strip())
                break
        assert run, 'run-desktop.py did not start'
        command = json.loads((run/'run.json').read_text())['command']
        qmp_path = Path(command[command.index('-qmp') + 1].removeprefix('unix:').split(',')[0])
        serial = run/'serial.log'
        wait_for(serial, r'launcher: \d+ programs', 120, 'launcher ready')
        time.sleep(3)
        qmp = Qmp(qmp_path)
        qmp.key('meta_l', True)
        qmp.tap('spc')
        qmp.key('meta_l', False)
        time.sleep(1.5)
        qmp.command('screendump', {'filename': str(out/f'{name}-launcher.ppm')})
        qmp.type('browser')
        qmp.tap('ret')
        wait_for(serial, r'launcher: started oscar-browser-window supervised', 30, 'Browser started from the launcher')
        result['checks']['started_from_launcher'] = True
        profile = wait_for(serial, r'browser: profile=(\S+)', 60, 'browser profile')
        result['checks']['profile'] = profile[1]
        wait_for(serial, r'browser: load=Complete', 60, 'start page loaded')
        time.sleep(2)
        qmp.tap('l', 'ctrl')
        time.sleep(.5)
        qmp.type(url)
        qmp.tap('ret')
        report = f'/report?state={expected}'
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            seen = [json.loads(line) for line in server_log.read_text().splitlines() if line.strip()]
            states = [row['path'] for row in seen if row['path'].startswith('/report')]
            if report in states:
                break
            time.sleep(.5)
        result['reports'] = states
        result['checks']['reported_title'] = report in states
        time.sleep(1)
        qmp.command('screendump', {'filename': str(out/f'{name}-page.ppm')})
        # Close the tab, then give the engine time to finish writing before power-off.
        qmp.tap('w', 'ctrl')
        time.sleep(5)
        qmp.command('quit')
    finally:
        try:
            process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGTERM)
            process.wait(timeout=30)
        if run and (run/'serial.log').exists():
            shutil.copyfile(run/'serial.log', out/f'{name}-serial.log')
    text = (out/f'{name}-serial.log').read_text(errors='replace')
    result['checks']['no_panic'] = 'panicked at' not in text and 'panic on cpu' not in text
    result['passed'] = all(result['checks'].get(key) for key in ['started_from_launcher', 'reported_title', 'no_panic'])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--desktop', type=Path, required=True, help='cargo xtask image aarch64 output (its image/ directory)')
    parser.add_argument('--work', type=Path, required=True, help='new directory for a copy of the desktop and its disk')
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory')
    parser.add_argument('--port', type=int, default=18090)
    a = parser.parse_args()
    desktop, work, out = a.desktop.resolve(), a.work.resolve(), a.out.resolve()
    work.mkdir(parents=True)
    out.mkdir(parents=True)
    for name in ['kernel.Image', 'desktop.bundle', 'manifest.json', 'data.img']:
        shutil.copyfile(desktop/name, work/name)
    server_log = out/'server.jsonl'
    server_log.touch()
    server = subprocess.Popen([sys.executable, str(SERVE), '--bind', '127.0.0.1', '--port', str(a.port),
                               '--title', 'Network-page', '--log', str(server_log)],
                              stdout=subprocess.DEVNULL, stderr=(out/'server.log').open('w'))
    nonce = secrets.token_hex(6)
    base = f'http://10.0.2.2:{a.port}/storage'
    try:
        time.sleep(1)
        results = [boot(work, out, 'store', f'{base}?nonce={nonce}', f'Stored-{nonce}', server_log),
                   boot(work, out, 'restore', base, f'Restored-{nonce}', server_log)]
    finally:
        server.terminate()
        server.wait(timeout=10)
    passed = all(r['passed'] for r in results)
    (out/'result.json').write_text(json.dumps({'passed': passed, 'nonce': nonce, 'boots': results,
        'desktop_manifest': json.loads((desktop/'manifest.json').read_text()).get('files'),
        'scope': 'VM desktop, software rendering; launcher palette, address bar, network page and profile across a reboot.'},
        indent=2) + '\n')
    print('desktop browser VM test:', passed)
    return int(not passed)


if __name__ == '__main__':
    raise SystemExit(main())
