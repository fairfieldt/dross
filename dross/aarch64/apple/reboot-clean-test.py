#!/usr/bin/env python3
"""Does a shell `reboot` on hallow finish the disks? Two boots of one image (a writable data disk and /system), under a
hallow lease, with the kernel log streamed (kmsg-follow.py) from the first boot's start through its end.

Boot 1: writes and syncs a file on /disk and on /system, then one `reboot` over SSH: unixd hands the session end to
powerd, init ends the session and finishes the disks, powerd restarts. The stream keeps every line up to the reset:
init's `power: finishing the disks`, unixd's `vfs: ... unmounted` or `not unmounted`, powerd's own restart if init was
late. Boot 2: fsd's `ext4: state ...` line for each disk says whether boot 1 left it clean (state 0x1, no recover bit
0x4 in incompat), and both files are read back.
Usage: reboot-clean-test.py --ticket T --tools TOOLS --inputs DIR --out results/...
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


def ssh(command, timeout=30):
    for address in ADDRESSES:
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=4',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + address, command]
        try:
            result = subprocess.run(argv, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            continue
        if result.returncode != 255:
            return address, result
    return None, None


def boot(args, out, name):
    with (out / f'{name}-run.log').open('w') as log:
        status = subprocess.run([args.tools / 'venv/bin/python', '-u', HERE / 'run.py', args.inputs / 'kernel.Image',
                                 '--initrd', args.inputs / 'desktop.bundle', '--tools', args.tools, '--ticket',
                                 str(args.ticket), '--open-session', '--no-camera', '--port', PRIMARY,
                                 '--out', out / f'{name}-run'], stdout=log, stderr=subprocess.STDOUT, timeout=600).returncode
    if status != 0:
        raise RuntimeError(f'{name}: run.py failed ({status}); see {out}/{name}-run.log')
    until = time.monotonic() + 180
    while time.monotonic() < until:
        address, result = ssh('cat /proc/uptime', timeout=10)
        if result is not None and result.returncode == 0:
            return address
        time.sleep(5)
    raise RuntimeError(f'{name}: no SSH')


def ext4_states(log):
    """Each fsd `ext4: state` line: (state, incompat), in the order the disks came up."""
    return [(int(m[1], 16), int(m[2], 16)) for m in re.finditer(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', log)]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--ticket', type=int, required=True)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--inputs', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', args.inputs / 'desktop.bundle']).returncode:
        p.error('power_checklist.py refuses the bundle')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    record = {'inputs': {n: hashlib.sha256((args.inputs / n).read_bytes()).hexdigest() for n in ('kernel.Image', 'desktop.bundle')}}
    stream = None
    try:
        record['proxy'] = ensure_proxy(proxyclient)
        address = boot(args, args.out, 'boot1')
        record['boot1_address'] = address
        stream = subprocess.Popen([sys.executable, '-u', HERE / 'kmsg-follow.py', '--host', address, '--key', KEY,
                                   args.out / 'boot1-kmsg.log'], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        # Both disks up (fsd's lines in the log), then a file on each.
        # kmsg-follow.py makes its file once it has connected: until then the log is empty.
        streamed = lambda: (args.out / 'boot1-kmsg.log').read_text(errors='replace') if (args.out / 'boot1-kmsg.log').exists() else ''
        until = time.monotonic() + 240
        while time.monotonic() < until and not all(x in streamed() for x in ('wait fsready', 'wait sysready')):
            time.sleep(10)
        record['boot1_disks_up'] = all(x in streamed() for x in ('wait fsready', 'wait sysready'))
        stamp = str(int(time.time()))
        _, wrote = ssh(f'echo {stamp} > /disk/home/reboot-clean && echo {stamp} > /system/reboot-clean && sync && echo written')
        record['boot1_written'] = wrote is not None and b'written' in wrote.stdout
        time.sleep(5)
        record['boot1_restart'] = restart_dross(target='root@' + address)
        record['boot1_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
        time.sleep(5)
        stream.terminate()
        stream = None
        end = streamed()
        record['boot1_end'] = [line for line in end.splitlines()
                               if any(w in line for w in ('session ending', 'power:', 'vfs:', 'graphics shutdown', 'powerd: the session end',
                                                          'powerd: Restart', 'did not finish'))][-24:]
        address = boot(args, args.out, 'boot2')
        _, log = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60)
        text = log.stdout.decode(errors='replace') if log else ''
        (args.out / 'boot2-kmsg.txt').write_text(text)
        record['boot2_states'] = [f'state {s:#x} incompat {i:#x}' for s, i in ext4_states(text)]
        record['boot2_clean'] = bool(ext4_states(text)) and all(s == 1 and not i & 4 for s, i in ext4_states(text))
        _, back = ssh('cat /disk/home/reboot-clean /system/reboot-clean')
        record['boot2_read_back'] = back is not None and back.stdout.decode().split() == [stamp, stamp]
        record['boot2_restart'] = restart_dross(target='root@' + address)
        record['boot2_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    finally:
        if stream:
            stream.terminate()
    record['passed'] = 'stopped' not in record and record.get('boot2_clean') and record.get('boot2_read_back')
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
