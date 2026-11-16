#!/usr/bin/env python3
"""apple-ans restarted (default) or killed (--kill) under writes on hallow, with only the internal dross-data partition
writable (the image's USB data disk read-only). One image under a hallow lease, the kernel log streamed through boot 1.

Boot 1: every file on /system is copied with its hash to ~/.config/dross/hallow-system-backup/ (0600, never into
results or a log; system_backup.py). A 2 MiB file of known bytes is written and synced. A writer then writes block i
of /system/ans-restart/log from a known 8 MiB pattern (pinkerton's, sent to /tmp), syncs, and only then appends i to
/system/ans-restart/synced and syncs, every 100 ms; `initctl restart apple-ans` (or `initctl kill apple-ans`) lands
among those writes. Then one shell `reboot`.
Restart: the new run takes the running controller over, the writer goes on with no I/O error, a second 2 MiB copy
made after the restart reads back exactly; boot 2 has /system clean (state 0x1, no recover bit) and fsd's check clean.
Kill: the new run serves nothing (a stopped ANS never wakes), so writes after the kill fail and the session ends with
/system unclean; boot 2 replays its journal, and a boot 3 after boot 2's clean end must have fsd's check clean.
Both: on the boot after the step, the first copy reads back, every block i named in `synced` matches the pattern, no
block of the log is anything but its pattern or zeros, and every other /system file is as copied. The copy is put back
if any of that fails, and deleted once it all holds.
Usage: ans-restart-test.py --ticket T --tools TOOLS --inputs DIR --out results/... [--kill]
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
from system_backup import back_up, compare, hashes

ADDRESSES = ('192.168.0.27', '192.168.0.206')
DIR = '/system/ans-restart'


BLOCKS = 2048
# Block i of the log comes from block i of /tmp/pattern; i goes into `synced` only after the block's sync returned.
WRITER = (f'(i=0; while [ ! -e /tmp/ans-stop ]; do b=$((i % {BLOCKS})); '
          f'if dd if=/tmp/pattern of={DIR}/log bs=4096 count=1 skip=$b seek=$b conv=notrunc 2>/dev/null && sync; '
          f'then echo $b >> {DIR}/synced && sync || echo "fail synced at $i" >> /tmp/ans-failures; '
          f'else echo "fail at $i" >> /tmp/ans-failures; fi; i=$((i+1)); sleep 0.1; done; echo $i > /tmp/ans-count) '
          '>/dev/null 2>&1 &')


def kernel_log(host, path):
    _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60, address=host)
    text = out.stdout.decode(errors='replace') if out else ''
    path.write_text(text)
    return text


def check_clean(check, states):
    """fsd's check of /system said clean, and every filesystem mounted clean (state 0x1, no recover bit)."""
    return (any('fsd: check: clean' in l for l in check) and not any('PROBLEMS' in l for l in check)
            and bool(states) and all(int(s, 16) == 1 and not int(i, 16) & 4 for s, i in states))


def read_back(host, record, pattern, backup):
    """The copies, the log's blocks against the pattern, and every other /system file against the copy."""
    result = {}
    _, back = ssh(f'sha256sum {DIR}/first {DIR}/second 2>/dev/null', address=host)
    text = back.stdout.decode() if back else ''
    result['first_read_back'] = record['first_sha256'] in text
    result['second_read_back'] = record['second_sha256'] in text
    _, synced = ssh(f'cat {DIR}/synced 2>/dev/null', address=host)
    names = {int(w) for w in synced.stdout.decode().split() if w.isdigit()} if synced else set()
    _, log = ssh(f'cat {DIR}/log 2>/dev/null', address=host, timeout=120)
    data = log.stdout if log else b''
    blocks = [data[n * 4096:(n + 1) * 4096] for n in range(len(data) // 4096)]
    expect = lambda n: pattern[n * 4096:(n + 1) * 4096]
    result['synced_blocks'] = len(names)
    result['log_blocks'] = len(blocks)
    result['synced_blocks_wrong'] = sorted(n for n in names if n >= len(blocks) or blocks[n] != expect(n))[:40]
    result['synced_blocks_match'] = bool(names) and not result['synced_blocks_wrong']
    result['zero_blocks'] = sum(1 for n, b in enumerate(blocks) if b != expect(n) and not any(b))
    result['foreign_blocks'] = sorted(n for n, b in enumerate(blocks) if b != expect(n) and any(b))[:40]
    found, _ = hashes(ssh, host)
    result['other_files_wrong'] = compare({p: h for p, h in backup.expected.items() if not p.startswith('ans-restart/')},
                                          found)[0]
    return result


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
    p.add_argument('--kill', action='store_true', help='initctl kill apple-ans rather than restart')
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', args.inputs / 'desktop.bundle']).returncode:
        p.error('power_checklist.py refuses the bundle')
    conf = (args.inputs / 'init.conf').read_text()
    user_fsd = next((l for l in conf.splitlines() if l.split()[:2] in (['service', 'fsd'], ['native', 'fsd'])
                     and '@disk=block' in l.split()), '')
    if not user_fsd or '%writable=1' in user_fsd.split():
        p.error('the USB data disk must be read-only for this test (only dross-data writable)')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    first, second, pattern = os.urandom(2 << 20), os.urandom(2 << 20), os.urandom(BLOCKS * 4096)
    record = {'inputs': {n: hashlib.sha256((args.inputs / n).read_bytes()).hexdigest() for n in ('kernel.Image', 'desktop.bundle')},
              'step': 'kill' if args.kill else 'restart',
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
        ssh(f'mkdir -p {DIR} && rm -f {DIR}/* && sync', address=host)
        backup = back_up(ssh, host, record)
        _, put = ssh(f'cat > {DIR}/first && sync && sha256sum {DIR}/first', stdin=first, timeout=120, address=host)
        record['first_written'] = put is not None and record['first_sha256'] in put.stdout.decode()
        _, put = ssh('cat > /tmp/pattern && sha256sum /tmp/pattern', stdin=pattern, timeout=120, address=host)
        if put is None or hashlib.sha256(pattern).hexdigest() not in put.stdout.decode():
            raise RuntimeError("couldn't send the pattern")
        ssh(WRITER, address=host, timeout=20)
        time.sleep(5)
        before = len(streamed().splitlines())
        step = 'kill' if args.kill else 'restart'
        _, done = ssh(f'initctl {step} apple-ans', timeout=60, address=host)
        record['step_answer'] = done.stdout.decode().strip() if done else None
        time.sleep(10)
        if not args.kill:
            _, put = ssh(f'cat > {DIR}/second && sync && sha256sum {DIR}/second', stdin=second, timeout=120, address=host)
            record['second_written'] = put is not None and record['second_sha256'] in put.stdout.decode()
        time.sleep(5)
        ssh(f'touch /tmp/ans-stop', address=host)
        time.sleep(2)
        _, state = ssh(f'cat /tmp/ans-count /tmp/ans-failures 2>/dev/null', address=host, timeout=30)
        record['writer'] = state.stdout.decode().split('\n')[:20] if state else None
        record['writer_failures'] = any('fail' in l for l in record['writer'] or [])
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
        text = kernel_log(host, args.out / 'boot2-kmsg.txt')
        record['boot2_check'] = [l for l in text.splitlines() if 'fsd: check:' in l][:20]
        states = re.findall(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', text)
        record['boot2_states'] = [f'state {s} incompat {i}' for s, i in states]
        record['boot2_clean'] = check_clean(record['boot2_check'], states)
        record.update(read_back(host, record, pattern, backup))
        if args.kill:
            record['boot2_restart'] = restart_dross(target='root@' + host)
            record['boot2_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
            host = boot(args, 'boot3')
            text = kernel_log(host, args.out / 'boot3-kmsg.txt')
            record['boot3_check'] = [l for l in text.splitlines() if 'fsd: check:' in l][:20]
            states = re.findall(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', text)
            record['boot3_states'] = [f'state {s} incompat {i}' for s, i in states]
            record['boot3_clean'] = check_clean(record['boot3_check'], states)
        if args.kill:
            checks = ('system_ready', 'first_written', 'refused', 'first_read_back', 'synced_blocks_match', 'boot3_clean')
        else:
            checks = ('system_ready', 'first_written', 'took_over', 'second_written', 'first_read_back', 'second_read_back',
                      'synced_blocks_match', 'boot2_clean')
        record['passed'] = (all(record.get(c) for c in checks) and not record.get('foreign_blocks')
                            and not record.get('other_files_wrong') and (args.kill or not record.get('writer_failures')))
        if record['passed']:
            backup.delete()
            record['backup_copy'] = 'deleted: every check held'
        else:
            wrong = backup.restore(ssh, host)
            record['backup_copy'] = (f'restored; kept at {backup.tar}' if wrong == [] else
                                     f'restore incomplete ({wrong}); kept at {backup.tar}')
        record['last_restart'] = restart_dross(target='root@' + host)
        record['last_claimed'] = claim_when_up(proxyclient, time.monotonic() + 720)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
        if backup:
            record['backup_copy'] = f'kept at {backup.tar}: the run stopped before its checks'
    finally:
        if stream:
            stream.terminate()
    record['passed'] = 'stopped' not in record and bool(record.get('passed'))
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
