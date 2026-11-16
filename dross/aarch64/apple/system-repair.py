#!/usr/bin/env python3
"""Repair hallow's dross-data (/system) by making its filesystem again: three boots under one hallow lease.

Boot 1 (check image, %check=1): every readable file on /system is hashed on hallow (sha256sum) and copied as one tar
to ~/.config/dross/hallow-system-backup/ on this host, 0600 in a 0700 folder, never into results or a log; each file
in the tar must hash as it did on hallow. Unreadable files are named in the record. Then a shell reboot.
Boot 2 (remake image: the system fsd line has %replace equal to its %uuid): fsd must log that it made the filesystem
again; the tar goes back, every file must hash as before. The kernel log is streamed through this boot's end, then a
shell reboot. The remake image is booted once and never again.
Boot 3 (check image): fsd's check of /system must say clean, the superblock clean, every file hash as before. Only
then is the copy on this host deleted; otherwise it stays and the record says so.
The record (results) names files and whether they matched; hashes and contents stay in the 0600 folder.
Usage: system-repair.py --ticket T --tools TOOLS --check-inputs DIR --remake-inputs DIR --out results/...
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from hallow_gate import PRIMARY, KEY, claim_when_up, ensure_proxy, restart_dross

ADDRESSES = ('192.168.0.27', '192.168.0.206')
UUID = '70bccb5d-3c54-44cf-b96e-ce82d70d6244'
BACKUP = Path.home() / '.config/dross/hallow-system-backup'
# Every regular file under /system with its hash, one `HASH  ./path` line each; unreadable ones fail on stderr.
HASHES = "cd /system && find . -xdev -type f | while IFS= read -r f; do sha256sum \"$f\"; done"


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


def hashes(host):
    """{path: sha256} for every file sha256sum read on /system, and the stderr naming the ones it couldn't."""
    _, out = ssh(HASHES, timeout=300, address=host)
    if out is None:
        raise RuntimeError('no answer listing /system')
    found = {}
    for line in out.stdout.decode(errors='replace').splitlines():
        m = re.match(r'([0-9a-f]{64})\s+(\S.*)$', line)
        if m:
            found[os.path.normpath(m.group(2))] = m.group(1)
    return found, out.stderr.decode(errors='replace')


def boot(args, inputs, name):
    with (args.out / f'{name}-run.log').open('w') as log:
        status = subprocess.run([args.tools / 'venv/bin/python', '-u', HERE / 'run.py', inputs / 'kernel.Image',
                                 '--initrd', inputs / 'desktop.bundle', '--tools', args.tools, '--ticket',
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


def kmsg(host, path):
    _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; cat /tmp/k.log', timeout=60, address=host)
    text = out.stdout.decode(errors='replace') if out else ''
    path.write_text(text)
    return text


def system_ready(host):
    """Waits for /system to be mounted (fsd's ready line in the kernel log)."""
    until = time.monotonic() + 240
    while time.monotonic() < until:
        _, out = ssh('/usr/bin/kmsg /tmp/k.log >/dev/null 2>&1; grep -c "wait sysready 60000: Ok" /tmp/k.log', address=host)
        if out is not None and out.stdout.strip() not in (b'', b'0'):
            return True
        time.sleep(5)
    return False


def compare(expected, found):
    """Paths whose hash differs or that are missing, and paths that weren't there before."""
    wrong = sorted(p for p, h in expected.items() if found.get(p) != h)
    return wrong, sorted(set(found) - set(expected))


def reboot(proxyclient, host):
    restarted = restart_dross(target='root@' + host)
    claimed = claim_when_up(proxyclient, time.monotonic() + 720)
    return {'restart': restarted, 'claimed': claimed}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--ticket', type=int, required=True)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--check-inputs', type=Path, required=True)
    p.add_argument('--remake-inputs', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    if args.out.exists() or 'results' not in args.out.parts:
        p.error('--out must be a new directory under results/')
    for inputs in (args.check_inputs, args.remake_inputs):
        if subprocess.run([sys.executable, HERE / 'power_checklist.py', '--bundle', inputs / 'desktop.bundle']).returncode:
            p.error(f'power_checklist.py refuses {inputs}')
        conf = (inputs / 'init.conf').read_text()
        user_fsd = next((l for l in conf.splitlines() if l.split()[:2] in (['service', 'fsd'], ['native', 'fsd'])
                         and '@disk=block' in l.split()), '')
        if not user_fsd or '%writable=1' in user_fsd.split():
            p.error(f'{inputs}: the USB data disk must be read-only')
    system = lambda inputs: next(l for l in (inputs / 'init.conf').read_text().splitlines() if '@+sysdisk=block' in l)
    if '%check=1' not in system(args.check_inputs).split() or '%replace=' in system(args.check_inputs):
        p.error('the check image must run %check=1 and make nothing again')
    if f'%replace={UUID}' not in system(args.remake_inputs).split() or f'%uuid={UUID}' not in system(args.remake_inputs).split():
        p.error(f'the remake image must have %replace={UUID} %uuid={UUID} on its system fsd line')
    args.out.mkdir(parents=True)
    proxyclient = args.tools / 'vendor/m1n1/proxyclient'
    sys.path.insert(0, str(proxyclient))
    record = {'inputs': {str(i): hashlib.sha256((i / 'desktop.bundle').read_bytes()).hexdigest()
                         for i in (args.check_inputs, args.remake_inputs)}}
    BACKUP.mkdir(parents=True, exist_ok=True)
    BACKUP.chmod(0o700)
    stamp = time.strftime('%Y%m%dT%H%M%S')
    tar_path, hash_path = BACKUP / f'system-{stamp}.tar', BACKUP / f'system-{stamp}.sha256.json'
    expected = None
    stream = None
    try:
        record['proxy'] = ensure_proxy(proxyclient)
        # Boot 1: copy everything readable off, with its hashes.
        host = boot(args, args.check_inputs, 'boot1')
        record['boot1_ready'] = system_ready(host)
        text = kmsg(host, args.out / 'boot1-kmsg.txt')
        record['boot1_check'] = [l for l in text.splitlines() if 'fsd: check:' in l][:20]
        expected, unreadable = hashes(host)
        record['files'] = sorted(expected)
        record['unreadable'] = unreadable.strip().splitlines()[:40]
        _, out = ssh('cd /system && tar -cf - .', timeout=600, address=host)
        if out is None or not out.stdout:
            raise RuntimeError("couldn't copy /system off")
        record['tar_stderr'] = out.stderr.decode(errors='replace').strip().splitlines()[:40]
        fd = os.open(tar_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, 'wb') as f:
            f.write(out.stdout)
        fd = os.open(hash_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, 'w') as f:
            json.dump(expected, f, indent=1)
        copied = {}
        with tarfile.open(fileobj=io.BytesIO(out.stdout)) as tar:
            for member in tar:
                if member.isfile():
                    copied[os.path.normpath(member.name)] = hashlib.sha256(tar.extractfile(member).read()).hexdigest()
        wrong, extra = compare(expected, copied)
        record['backup'] = {'files': len(copied), 'bytes': len(out.stdout), 'wrong_or_missing': wrong, 'extra': extra}
        if wrong:
            raise RuntimeError(f'the copy on this host differs from /system for {len(wrong)} files: nothing remade')
        record['tailscale_files'] = sorted(p for p in expected if p.startswith('tailscale/'))
        record['boot1_end'] = reboot(proxyclient, host)
        # Boot 2: the filesystem made again; everything put back.
        host = boot(args, args.remake_inputs, 'boot2')
        stream = subprocess.Popen([sys.executable, '-u', HERE / 'kmsg-follow.py', '--host', host, '--key', KEY,
                                   args.out / 'boot2-kmsg.log'], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        record['boot2_ready'] = system_ready(host)
        text = kmsg(host, args.out / 'boot2-kmsg-start.txt')
        record['boot2_format'] = [l for l in text.splitlines() if 'fsd: format' in l or 'fsd: ext4:' in l][:20]
        record['remade'] = any('replacing the one %replace named' in l for l in record['boot2_format'])
        if not record['remade']:
            raise RuntimeError('fsd did not make /system again: nothing put back')
        before, _ = hashes(host)
        record['boot2_before_restore'] = sorted(before)
        _, put = ssh('cd /system && tar -xf - && sync', stdin=tar_path.read_bytes(), timeout=600, address=host)
        record['restore'] = {'status': put.returncode if put else None,
                             'stderr': put.stderr.decode(errors='replace').strip().splitlines()[:20] if put else None}
        found, _ = hashes(host)
        wrong, extra = compare(expected, found)
        record['boot2_after_restore'] = {'wrong_or_missing': wrong, 'extra': extra}
        record['boot2_end'] = reboot(proxyclient, host)
        time.sleep(5)
        stream.terminate()
        stream = None
        end = (args.out / 'boot2-kmsg.log').read_text(errors='replace') if (args.out / 'boot2-kmsg.log').exists() else ''
        record['boot2_session_end'] = [l for l in end.splitlines() if any(w in l for w in ('power:', 'vfs:'))][-12:]
        # Boot 3: the check must be clean and every file as it was.
        host = boot(args, args.check_inputs, 'boot3')
        record['boot3_ready'] = system_ready(host)
        text = kmsg(host, args.out / 'boot3-kmsg.txt')
        record['boot3_check'] = [l for l in text.splitlines() if 'fsd: check:' in l][:20]
        states = re.findall(r'fsd: ext4: state (0x[0-9a-f]+) .*?incompat (0x[0-9a-f]+)', text)
        record['boot3_states'] = [f'state {s} incompat {i}' for s, i in states]
        record['boot3_clean'] = (any('fsd: check: clean' in l for l in record['boot3_check'])
                                 and not any('PROBLEMS' in l for l in record['boot3_check'])
                                 and bool(states) and all(int(s, 16) == 1 and not int(i, 16) & 4 for s, i in states))
        found, _ = hashes(host)
        wrong, extra = compare(expected, found)
        record['boot3_files'] = {'wrong_or_missing': wrong, 'extra': extra}
        record['tailscale_survived'] = bool(record['tailscale_files']) and not any(p.startswith('tailscale/') for p in wrong)
        record['boot3_end'] = reboot(proxyclient, host)
    except Exception as error:
        record['stopped'] = f'{type(error).__name__}: {error}'
    finally:
        if stream:
            stream.terminate()
    record['passed'] = ('stopped' not in record and record.get('boot3_clean')
                        and not record.get('boot2_after_restore', {}).get('wrong_or_missing', [1])
                        and not record.get('boot3_files', {}).get('wrong_or_missing', [1]))
    if record['passed']:
        tar_path.unlink()
        hash_path.unlink()
        record['backup_copy'] = 'deleted: boot 3 clean, every file as before'
    elif tar_path.exists():
        record['backup_copy'] = f'kept: {tar_path}'
    (args.out / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=1), flush=True)
    sys.exit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
