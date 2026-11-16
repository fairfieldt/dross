#!/usr/bin/env python3
"""The browser's storage on a VM desktop: SQLite locking through the file service, and what it keeps.

One boot of a `cargo xtask image` output, x86-vm under KVM (desktop/tools/run-x86-vm.py) or aarch64 (aarch64/run-desktop.py):
over SSH, `open browser` loads the test server's /locking page (desktop/browser/tools/serve-test-page.py). The page
writes and reads localStorage and puts into IndexedDB N times, each in its own transaction, so the browser's SQLite
(toolchain/sqlite) takes and releases its locks N times. The browser then has to stay up for STAY seconds with no
failed lock in its log. Then `close browser` and `open browser` again: the page must find what it kept.

    test-browser-storage.py --platform x86-vm --image OUT --work NEW_DIR --out NEW_DIR
    test-browser-storage.py --platform aarch64 --image OUT/image --work NEW_DIR --out NEW_DIR
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time

DROSS = Path(__file__).resolve().parents[2]
SERVE = DROSS/'desktop/browser/tools/serve-test-page.py'
PLATFORMS = {
    'x86-vm': (DROSS/'desktop/tools/run-x86-vm.py', DROSS/'unix/target/test-client'),
    'aarch64': (DROSS/'aarch64/run-desktop.py', DROSS/'unix/target/aarch64/test-client'),
}
# What the browser's storage failing looks like in the log (toolchain/sqlite says which lock call failed).
FAILURES = [r'sqlite: lock \d+ failed', r'ClientStorage', r'disk I/O error', r'panicked at', r'panic on cpu']


def reports(log):
    return [json.loads(line)['path'].removeprefix('/report?state=') for line in log.read_text().splitlines()
            if line.strip() and json.loads(line)['path'].startswith('/report')]


def wait_report(log, pattern, seconds, what):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        for state in reports(log):
            if re.fullmatch(pattern, state):
                return state
        time.sleep(.5)
    raise RuntimeError(f'{what}: no report matching {pattern} within {seconds}s; saw {reports(log)}')


def wait_for(path, pattern, seconds, what):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if path.exists() and (found := re.search(pattern, path.read_text(errors='replace'))):
            return found
        time.sleep(.5)
    raise RuntimeError(f'{what}: {pattern!r} not in {path} within {seconds}s')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--platform', choices=sorted(PLATFORMS), required=True)
    parser.add_argument('--image', type=Path, required=True, help="the image directory the platform's runner takes")
    parser.add_argument('--work', type=Path, required=True, help='new directory for a copy of the image and its disk')
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory')
    parser.add_argument('--rounds', type=int, default=200)
    parser.add_argument('--stay', type=int, default=60, help='seconds the browser must stay up after the page')
    parser.add_argument('--port', type=int, default=18091, help='the test server, on this host')
    parser.add_argument('--ssh', type=int, default=22291, help="host port forwarded to the guest's SSH")
    a = parser.parse_args()
    runner, key = PLATFORMS[a.platform]
    work, out = a.work.resolve(), a.out.resolve()
    out.mkdir(parents=True)
    shutil.copytree(a.image.resolve(), work)
    server_log = out/'server.jsonl'
    server_log.touch()
    server = subprocess.Popen([sys.executable, str(SERVE), '--bind', '127.0.0.1', '--port', str(a.port),
                               '--title', 'Locking', '--log', str(server_log)],
                              stdout=subprocess.DEVNULL, stderr=(out/'server.log').open('w'))
    base = f'http://10.0.2.2:{a.port}/locking'
    ssh = ['ssh', '-p', str(a.ssh), '-i', str(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes',
           '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'ConnectTimeout=5',
           '-o', 'LogLevel=ERROR', 'root@127.0.0.1']
    vm = subprocess.Popen([sys.executable, str(runner), str(work), '--headless', '--ssh', str(a.ssh)],
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)
    checks, run = {}, None
    try:
        for line in vm.stdout:
            if line.startswith('RUN_DIRECTORY='):
                run = Path(line.split('=', 1)[1].strip())
                break
        assert run, f'{runner.name} did not start'
        serial = run/'serial.log'
        wait_for(serial, r'launcher: \d+ programs', 180, 'the launcher')
        deadline = time.monotonic() + 120
        while subprocess.run([*ssh, 'true'], capture_output=True).returncode != 0:
            if time.monotonic() > deadline:
                raise RuntimeError('no SSH into the guest')
            time.sleep(3)
        def shell(command):
            done = subprocess.run([*ssh, command], capture_output=True, text=True, timeout=90)
            return done.returncode, (done.stdout + done.stderr).strip()
        checks['opened'] = shell(f'open browser {base}?n={a.rounds}')
        checks['rounds'] = wait_report(server_log, rf'locking-(ok-{a.rounds}-(\d+|none)|failed-.*)', 300, 'the page')
        time.sleep(a.stay)
        checks['closed'] = shell('close browser')
        checks['reopened'] = shell(f'open browser {base}?check')
        checks['kept'] = wait_report(server_log, r'locking-kept-.*', 120, 'what the page kept')
        time.sleep(5)
    finally:
        os.killpg(vm.pid, signal.SIGTERM)
        try:
            vm.wait(timeout=30)
        except subprocess.TimeoutExpired:
            os.killpg(vm.pid, signal.SIGKILL)
            vm.wait(timeout=30)
        server.terminate()
        server.wait(timeout=10)
        if run and (run/'serial.log').exists():
            shutil.copyfile(run/'serial.log', out/'serial.log')
    text = (out/'serial.log').read_text(errors='replace')
    failures = [line for line in text.splitlines() if any(re.search(f, line) for f in FAILURES)]
    rounds = re.fullmatch(r'locking-ok-(\d+)-(\d+|none)', checks['rounds'])
    idb = rounds[2] if rounds else None
    passed = (checks['opened'][0] == 0 and rounds is not None and idb in (str(a.rounds), 'none')
              and checks['kept'] == f'locking-kept-{a.rounds}-{idb}' and checks['closed'][0] == 0
              and checks['reopened'][0] == 0 and not failures)
    (out/'result.json').write_text(json.dumps({'passed': passed, 'platform': a.platform, 'rounds': a.rounds,
                                               'checks': checks, 'failures': failures[:20]}, indent=2) + '\n')
    print(f'browser storage on {a.platform}:', 'PASS' if passed else 'FAIL', checks['rounds'], checks['kept'],
          f'{len(failures)} failure lines')
    return int(not passed)


if __name__ == '__main__':
    raise SystemExit(main())
