#!/usr/bin/env python3
"""apple-ans restarted mid-write on hallow, with only the internal dross-data partition writable (the image's USB data
disk read-only). Two boots of one image under a hallow lease, the kernel log streamed (kmsg-follow.py) through boot 1.

Boot 1: a writer appends a 4 KiB block to /system/ans-restart/log and syncs, every 100 ms, and also copies a 2 MiB
file of known bytes; `initctl restart apple-ans` lands among those writes. Then: the new run says it took the last
run's memory over (`ans: run 2 took over`), the writer goes on with no I/O error, a second 2 MiB copy made after the
restart reads back exactly, and both copies' SHA-256 match. Then one shell `reboot`. Boot 2: fsd's `ext4: state` for
/system says clean (0x1, no recover bit) and both copies read back.
Before the restart, /system's Wi-Fi network and Tailscale enrollment are copied to a 0600 file under
~/.config/dross/hallow-system-backup/ (never into results or a log): put back on boot 2 if /system isn't clean or the
copies don't read back, deleted once boot 2 checks clean.
Usage: ans-restart-test.py --ticket T --tools TOOLS --inputs DIR --out results/...
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from hallow_gate import PRIMARY, KEY, claim_when_up, ensure_proxy, restart_dross

ADDRESSES = ('192.168.0.27', '192.168.0.206')
DIR = '/system/ans-restart'
BACKUP = Path.home() / '.config/dross/hallow-system-backup'


def back_up(host):
    """/system's tailscale and wifi folders as a tar on this host, 0600 in a 0700 folder. The path, or None."""
    BACKUP.mkdir(parents=True, exist_ok=True)
    BACKUP.chmod(0o700)
    path = BACKUP / f'system-{time.strftime("%Y%m%dT%H%M%S")}.tar'
    _, out = ssh('cd /system && tar -cf - $(ls -d tailscale wifi 2>/dev/null)', timeout=120, address=host)
    if out is None or out.returncode != 0 or not out.stdout:
        return None
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'wb') as f:
        f.write(out.stdout)
    return path


def restore(host, path):
    _, out = ssh('cd /system && tar -xf - && sync', stdin=path.read_bytes(), timeout=120, address=host)
    return out is not None and out.returncode == 0


def ssh(command, timeout=60, stdin=None, address=None):
    for host in (address,) if address else ADDRESSES:
        argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=4',
                '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR',
                'root@' + host, command]
        try:
            result = subprocess.run(argv, capture_output=True, timeout=timeout, input=stdin)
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
    # The panel shows the kernel log: the only record of where a boot without SSH stopped.
    panel = args.out / f'{name}-panel.jpg'
    subprocess.run(['gpuq', '--on', 'hallow', 'run', str(args.ticket), '--', 'sh', str(HERE.parents[2] / 'scripts/deck-camera.sh'),
                    str(panel)], capture_output=True, timeout=60)
    raise RuntimeError(f'{name}: no SSH (panel: {panel.name if panel.exists() else "no capture"})')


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
    conf = (args.inputs / 'init.conf').read_text()
    user_fsd = next((l for l in conf.splitlines() if l.startswith('native fsd @disk=')), '')
    if '%writable=1' in user_fsd.split():
        p.error('the USB data disk must be read-only for this test (only dross-data writable)')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    first, second = os.urandom(2 << 20), os.urandom(2 << 20)
    record = {'inputs': {n: hashlib.sha256((args.inputs / n).read_bytes()).hexdigest() for n in ('kernel.Image', 'desktop.bundle')},
              'first_sha256': hashlib.sha256(first).hexdigest(), 'second_sha256': hashlib.sha256(second).hexdigest()}
    stream = None
    backup = None
    kmsg = args.out / 'boot1-kmsg.log'
    streamed = lambda: kmsg.read_text(errors='replace') if kmsg.exists() else ''
    try:
        record['proxy'] = ensure_proxy(proxyclient)
        host = boot(args, 'boot1')
        record['boot1_address'] = host
        stream = subprocess.Popen([sys.executable, '-u', HERE / 'kmsg-follow.py', '--host', host, '--key', KEY, kmsg],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        until = time.monotonic() + 240
        while time.monotonic() < until and 'wait sysready' not in streamed():
            time.sleep(10)
        record['system_ready'] = 'wait sysready 60000: Ok' in streamed()
        ssh(f'mkdir -p {DIR} && rm -f {DIR}/*', address=host)
        _, put = ssh(f'cat > {DIR}/first && sync && sha256sum {DIR}/first', stdin=first, timeout=120, address=host)
        record['first_written'] = put is not None and record['first_sha256'] in put.stdout.decode()
        # The writer: one block and a sync every 100 ms, until told to stop; any failure is written down.
        ssh(f'(i=0; while [ ! -e {DIR}/stop ]; do dd if=/dev/urandom of={DIR}/log bs=4096 count=1 seek=$i conv=notrunc '
            f'2>/dev/null && sync || echo "fail at $i" >> {DIR}/failures; i=$((i+1)); sleep 0.1; done; echo $i > {DIR}/count) '
            '>/dev/null 2>&1 &', address=host, timeout=20)
        backup = back_up(host)
        record['backup'] = 'kept' if backup else 'failed'
        if backup is None:
            raise RuntimeError("couldn't copy /system's tailscale and wifi first: no restart")
        record['backup_bytes'] = backup.stat().st_size
        time.sleep(5)
        before = len(streamed().splitlines())
        _, restarted = ssh('initctl restart apple-ans', timeout=60, address=host)
        record['restart'] = restarted.stdout.decode().strip() if restarted else None
        time.sleep(10)
        _, put = ssh(f'cat > {DIR}/second && sync && sha256sum {DIR}/second', stdin=second, timeout=120, address=host)
        record['second_written'] = put is not None and record['second_sha256'] in put.stdout.decode()
        time.sleep(5)
        ssh(f'touch {DIR}/stop', address=host)
        time.sleep(2)
        _, state = ssh(f'cat {DIR}/count {DIR}/failures 2>/dev/null; sha256sum {DIR}/first {DIR}/second', address=host)
        record['after_restart'] = state.stdout.decode() if state else None
        record['writer_failures'] = 'fail at' in (record['after_restart'] or '')
        record['both_copies'] = bool(record['after_restart']) and all(h in record['after_restart']
                                                                      for h in (record['first_sha256'], record['second_sha256']))
        log = streamed().splitlines()[before:]
        record['ans_lines'] = [l for l in log if 'apple-ans' in l or 'ans:' in l or 'fsd:' in l][:40]
        record['took_over'] = any('took over the running controller' in l for l in log)
        record['refused'] = any('serves nothing' in l for l in log)
        record['boot1_restart'] = restart_dross(target='root@' + host)
        record['boot1_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
        time.sleep(5)
        stream.terminate()
        stream = None
        end = streamed()
        record['boot1_end'] = [l for l in end.splitlines() if any(w in l for w in ('power:', 'vfs:', 'session ending'))][-12:]
        host = boot(args, 'boot2')
        _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60, address=host)
        text = out.stdout.decode(errors='replace') if out else ''
        (args.out / 'boot2-kmsg.txt').write_text(text)
        states = re.findall(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', text)
        record['boot2_states'] = [f'state {s} incompat {i}' for s, i in states]
        record['boot2_clean'] = bool(states) and all(int(s, 16) == 1 and not int(i, 16) & 4 for s, i in states)
        _, back = ssh(f'sha256sum {DIR}/first {DIR}/second', address=host)
        record['boot2_read_back'] = back is not None and all(h in back.stdout.decode()
                                                             for h in (record['first_sha256'], record['second_sha256']))
        if backup and record['boot2_clean'] and record['boot2_read_back']:
            backup.unlink()
            record['backup'] = 'deleted: boot 2 clean'
        elif backup:
            record['backup'] = 'restored' if restore(host, backup) else 'restore failed; kept on pinkerton'
        record['boot2_restart'] = restart_dross(target='root@' + host)
        record['boot2_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    finally:
        if stream:
            stream.terminate()
    checks = ('system_ready', 'first_written', 'took_over', 'second_written', 'both_copies', 'boot2_clean', 'boot2_read_back')
    record['passed'] = 'stopped' not in record and all(record.get(c) for c in checks) and not record.get('writer_failures')
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
