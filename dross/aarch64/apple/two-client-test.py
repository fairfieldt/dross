#!/usr/bin/env python3
"""Two clients of apple-ans at once on hallow: /system's fsd (dross-data) and boot-update (DROSSBOOT), the pair that
raced through the controller's shared window on 2026-11-15. One boot of an image with both served (system-disk and
--boot-update), under a hallow lease, the kernel log streamed.

A writer on /system writes 64 KiB blocks of known bytes, syncs, reads each back and compares (sha256), in a loop, while
boot-update is restarted N times (`initctl restart boot-update`), each run mounting DROSSBOOT's FAT and reading its
slots. Passes if every boot-update run logs `ok Status` (never CorruptedFileSystem), the writer saw no mismatch and no
I/O error, and both disks are clean on the next boot. The USB data disk is mounted read-only in the image.
Usage: two-client-test.py --ticket T --tools TOOLS --inputs DIR --out results/... [--restarts 20]
"""
import argparse
import hashlib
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
DIR = '/system/two-client'
# The writer: block i is 64 KiB of /dev/urandom; written, synced, read back and compared until told to stop.
WRITER = (f'(i=0; while [ ! -e {DIR}/stop ]; do dd if=/dev/urandom of={DIR}/b bs=65536 count=1 2>/dev/null && '
          f'a=$(sha256sum < {DIR}/b) && cp {DIR}/b {DIR}/c && sync && b=$(sha256sum < {DIR}/c) && '
          f'{{ [ "$a" = "$b" ] || echo "mismatch at $i" >> {DIR}/failures; }} || echo "error at $i" >> {DIR}/failures; '
          f'i=$((i+1)); done; echo $i > {DIR}/count) >/dev/null 2>&1 &')


def ssh(command, timeout=60, address=None):
    for host in (address,) if address else ADDRESSES:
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


def boot(args, name):
    with (args.out / f'{name}-run.log').open('w') as log:
        status = subprocess.run([args.tools / 'venv/bin/python', '-u', HERE / 'run.py', args.inputs / 'kernel.Image',
                                 '--initrd', args.inputs / 'desktop.bundle', '--tools', args.tools, '--ticket',
                                 str(args.ticket), '--open-session', '--no-camera', '--port', PRIMARY,
                                 '--out', args.out / f'{name}-run'], stdout=log, stderr=subprocess.STDOUT, timeout=600).returncode
    if status != 0:
        raise RuntimeError(f'{name}: run.py failed ({status})')
    until = time.monotonic() + 180
    while time.monotonic() < until:
        host, result = ssh('cat /proc/uptime', timeout=10)
        if result is not None and result.returncode == 0:
            return host
        time.sleep(5)
    raise RuntimeError(f'{name}: no SSH')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--ticket', type=int, required=True)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--inputs', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--restarts', type=int, default=20)
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', args.inputs / 'desktop.bundle']).returncode:
        p.error('power_checklist.py refuses the bundle')
    conf = (args.inputs / 'init.conf').read_text()
    services = [l.split()[1].rsplit('/', 1)[-1] for l in conf.splitlines() if l.startswith('service ') and len(l.split()) > 1]
    if 'boot-update' not in services or '@sysdisk=block' not in conf:
        p.error('the image must serve both /system and DROSSBOOT (system-disk and --boot-update)')
    user_fsd = next((l for l in conf.splitlines() if l.split()[:1] in (['native'], ['service'])
                     and l.split()[1].rsplit('/', 1)[-1] == 'fsd' and '@disk=block' in l.split()), '')
    if not user_fsd:
        p.error("no fsd line for the USB data disk (@disk=block) in the image")
    if '%writable=1' in user_fsd.split():
        p.error('the USB data disk must be read-only for this test')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    record = {'inputs': {n: hashlib.sha256((args.inputs / n).read_bytes()).hexdigest() for n in ('kernel.Image', 'desktop.bundle')}}
    kmsg = args.out / 'boot1-kmsg.log'
    streamed = lambda: kmsg.read_text(errors='replace') if kmsg.exists() else ''
    stream = None
    try:
        record['proxy'] = ensure_proxy(proxyclient)
        host = boot(args, 'boot1')
        stream = subprocess.Popen([sys.executable, '-u', HERE / 'kmsg-follow.py', '--host', host, '--key', KEY, kmsg],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        until = time.monotonic() + 240
        while time.monotonic() < until and 'boot-update: boot-update: ' not in streamed():
            time.sleep(10)
        first = [l for l in streamed().splitlines() if 'boot-update: boot-update: ok' in l or 'boot-update: boot-update: failed' in l]
        record['boot_read'] = first[:1]
        # fsd's read-only walk of dross-data before its mount (%check=1), the disk the race could have written.
        record['system_check'] = [l for l in streamed().splitlines() if 'fsd: check:' in l][:30]
        ssh(f'mkdir -p {DIR} && rm -f {DIR}/*', address=host)
        ssh(WRITER, address=host, timeout=20)
        time.sleep(3)
        for _ in range(args.restarts):
            ssh('initctl restart boot-update', address=host, timeout=60)
            time.sleep(2)
        ssh(f'touch {DIR}/stop', address=host)
        time.sleep(3)
        _, state = ssh(f'cat {DIR}/count; cat {DIR}/failures 2>/dev/null', address=host)
        record['writer'] = state.stdout.decode().split('\n') if state else None
        log = streamed().splitlines()
        runs = [l for l in log if 'boot-update: boot-update: ok' in l or 'boot-update: boot-update: failed' in l]
        record['boot_update_runs'] = len(runs)
        record['boot_update_failures'] = [l for l in runs if 'failed' in l]
        record['writer_failures'] = bool(record['writer']) and any('mismatch' in l or 'error' in l for l in record['writer'])
        record['writer_rounds'] = int(record['writer'][0]) if record['writer'] and record['writer'][0].isdigit() else 0
        record['boot1_restart'] = restart_dross(target='root@' + host)
        record['boot1_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
        time.sleep(5)
        stream.terminate()
        stream = None
        host = boot(args, 'boot2')
        _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60, address=host)
        text = out.stdout.decode(errors='replace') if out else ''
        (args.out / 'boot2-kmsg.txt').write_text(text)
        states = re.findall(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', text)
        record['boot2_states'] = [f'state {s} incompat {i}' for s, i in states]
        record['boot2_system_check'] = [l for l in text.splitlines() if 'fsd: check:' in l][:30]
        record['boot2_clean'] = bool(states) and all(int(s, 16) == 1 and not int(i, 16) & 4 for s, i in states)
        record['boot2_boot_update'] = [l for l in text.splitlines() if 'boot-update: boot-update: ok' in l or 'failed' in l][:2]
        record['boot2_restart'] = restart_dross(target='root@' + host)
        record['boot2_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    finally:
        if stream:
            stream.terminate()
    record['passed'] = ('stopped' not in record and record.get('boot_update_runs', 0) >= args.restarts
                        and not record.get('boot_update_failures') and not record.get('writer_failures')
                        and record.get('writer_rounds', 0) > 0 and record.get('boot2_clean'))
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
