#!/usr/bin/env python3
"""One read-only look at hallow's dross-data: boot an image whose /system fsd runs %check=1, keep the check's lines,
find the directories it names (find -inum) and list them, then restart. Nothing is written to /system.
Usage: system-check-boot.py --ticket T --tools TOOLS --inputs DIR --out results/...
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from hallow_gate import PRIMARY, KEY, claim_when_up, ensure_proxy, restart_dross

ADDRESSES = ('192.168.0.27', '192.168.0.206')


def ssh(command, timeout=60):
    for host in ADDRESSES:
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=4',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + host, command]
        try:
            result = subprocess.run(argv, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            continue
        if result.returncode != 255:
            return host, result
    return None, None


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--ticket', type=int, required=True)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--inputs', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', args.inputs / 'desktop.bundle']).returncode:
        p.error('power_checklist.py refuses the bundle')
    if '%check=1' not in (args.inputs / 'init.conf').read_text():
        p.error('the image runs no %check')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    record = {}
    try:
        record['proxy'] = ensure_proxy(proxyclient)
        with (args.out / 'run.log').open('w') as log:
            status = subprocess.run([args.tools / 'venv/bin/python', '-u', HERE / 'run.py', args.inputs / 'kernel.Image',
                                     '--initrd', args.inputs / 'desktop.bundle', '--tools', args.tools, '--ticket',
                                     str(args.ticket), '--open-session', '--no-camera', '--port', PRIMARY,
                                     '--out', args.out / 'run'], stdout=log, stderr=subprocess.STDOUT, timeout=600).returncode
        if status != 0:
            raise RuntimeError(f'run.py failed ({status})')
        host = None
        until = time.monotonic() + 180
        while time.monotonic() < until and host is None:
            h, r = ssh('cat /proc/uptime', timeout=10)
            host = h if r is not None and r.returncode == 0 else None
            time.sleep(5)
        if host is None:
            raise RuntimeError('no SSH')
        _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60)
        text = out.stdout.decode(errors='replace') if out else ''
        (args.out / 'kmsg.txt').write_text(text)
        record['check'] = [l for l in text.splitlines() if 'fsd: check:' in l]
        dirs = sorted({int(m) for m in re.findall(r'directory (\d+)', '\n'.join(record['check']))})
        record['directories'] = {}
        for ino in dirs[:4]:
            _, found = ssh(f'find /system -xdev -inum {ino} 2>&1 | head -3', timeout=60)
            path = found.stdout.decode(errors='replace').strip() if found else ''
            _, listing = ssh(f'ls -lia {path.splitlines()[0] if path else "/nonexistent"} 2>&1 | head -40', timeout=60)
            record['directories'][str(ino)] = {'path': path, 'listing': listing.stdout.decode(errors='replace') if listing else ''}
        record['restart'] = restart_dross()
        record['claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)


if __name__ == '__main__':
    main()
