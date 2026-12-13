#!/usr/bin/env python3
"""OS updates on a running dross machine: `ship.py --boot IMAGE` calls ship_boot(). Generic over platforms; the
platform's boot-update service and its slot backend do the platform part (hallow: DROSSBOOT through apple-ans).

1. Copies IMAGE to the platform's staging folder, {boot-staging}/.dross-boot/update/boot.bin, and checks its SHA-256
   there. On hallow that is /system, the internal dross-data partition, so an update needs no USB data disk.
2. Writes .dross-boot/update/pending (the SHA-256, and `trial` for a trial).
3. Restarts the boot-update service (initctl), which installs the image, keeping the current one as previous.bin,
   and writes .dross-boot/update/result. A machine without initctl installs it at its next start instead.
4. Reads the result and, if it installed, restarts dross once into the new image.
boot-staging comes from the platform's graph data (desktop/oscar/platforms/PLATFORM.toml).
A machine whose root has no scp (the VAIO's) gets the image streamed through `cat` instead (stream=True), and KEY may
be several keys, tried in turn (each build's image authorizes its own builder's key).
Usage: ship_boot.py [--host root@HOST] --platform hallow IMAGE [--trial] [--no-restart]
On hallow, --host defaults to root at the name aarch64/apple/hallow_host.py finds.
"""
import argparse
import hashlib
from pathlib import Path
import shlex
import subprocess
import sys
import time
import tomllib

DESKTOP = Path(__file__).resolve().parents[1]
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'


class NotInstalled(RuntimeError):
    """boot-update's result was not `installed ...`; RESULT is what it wrote (empty when it wrote nothing in time)."""

    def __init__(self, result):
        super().__init__('the image was not installed; the machine still boots its previous image')
        self.result = result


def keys(key):
    return [key] if isinstance(key, (str, Path)) else list(key)


def identities(key):
    return [option for one in keys(key) for option in ('-i', str(one))]


def ssh_argv(host, key, timeout=8):
    return ['/usr/bin/ssh', *identities(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', f'ConnectTimeout={timeout}',
            '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', host]


def run(host, key, command, timeout=60, check=True):
    result = subprocess.run(ssh_argv(host, key) + [command], capture_output=True, text=True, timeout=timeout)
    if check and result.returncode != 0:
        raise RuntimeError(f'{command!r} on {host}: {result.returncode} {result.stderr.strip()}')
    return result.stdout


def staging(platform):
    data = tomllib.loads((DESKTOP / 'oscar/platforms' / f'{platform}.toml').read_text())
    if 'boot-staging' not in data:
        raise RuntimeError(f'{platform} has no boot-staging: it takes no OS updates over SSH')
    return data['boot-staging']


def uptime(host, key):
    try:
        return float(run(host, key, 'cut -d" " -f1 /proc/uptime', timeout=15).strip())
    except Exception:
        return None


def restart_and_wait(host, key, log, timeout=300):
    before = uptime(host, key)
    subprocess.run(ssh_argv(host, key) + ['reboot'], capture_output=True, timeout=30)
    log(f'restarting {host}')
    deadline = time.monotonic() + timeout
    time.sleep(10)
    while time.monotonic() < deadline:
        now = uptime(host, key)
        if now is not None and (before is None or now < before):
            log(f'{host} is back, up {now:.0f} s')
            return now
        time.sleep(3)
    raise RuntimeError(f'{host} did not come back within {timeout} s')


def ship_boot(host, platform, image, trial=False, restart=True, key=KEY, log=print, restart_after=True, stream=False,
              result_wait=180):
    image = Path(image)
    data = image.read_bytes()
    sha = hashlib.sha256(data).hexdigest()
    update = staging(platform) + '/.dross-boot/update'
    run(host, key, f'mkdir -p {shlex.quote(update)} && rm -f {shlex.quote(update)}/pending {shlex.quote(update)}/result')
    log(f'copying {image.name} ({len(data) >> 20} MiB, sha256 {sha[:12]}) to {host}:{update}')
    if stream:
        # At 100 KB/s at worst (USB 1.1 under a busy desktop), and never less than 10 minutes.
        with image.open('rb') as source:
            copy = subprocess.run(ssh_argv(host, key) + [f'cat > {shlex.quote(update)}/boot.bin.part'], stdin=source,
                                  capture_output=True, text=True, timeout=max(600, len(data) // 100_000))
    else:
        copy = subprocess.run(['/usr/bin/scp', '-q', *identities(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes',
                               '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o',
                               'LogLevel=ERROR', str(image), f'{host}:{update}/boot.bin.part'],
                              capture_output=True, text=True)
    if copy.returncode != 0:
        raise RuntimeError('copy failed: ' + copy.stderr.strip())
    there = run(host, key, f'sha256sum {shlex.quote(update)}/boot.bin.part', timeout=300).split()[0]
    if there != sha:
        raise RuntimeError(f'the copy reads back as {there}, not {sha}')
    run(host, key, f'mv {shlex.quote(update)}/boot.bin.part {shlex.quote(update)}/boot.bin && '
                   f'echo {sha}{" trial" if trial else ""} > {shlex.quote(update)}/pending && sync')
    if not restart:
        log('staged; boot-update installs it at the next start')
        return None
    if run(host, key, 'test -x /usr/bin/initctl && echo yes || true').strip() == 'yes':
        run(host, key, 'initctl restart boot-update')
        log('restarted boot-update')
    else:
        restart_and_wait(host, key, log)
    result = ''
    deadline = time.monotonic() + result_wait
    while time.monotonic() < deadline:
        result = run(host, key, f'cat {shlex.quote(update)}/result 2>/dev/null', check=False).strip()
        if result:
            break
        time.sleep(3)
    log('boot-update: ' + (result or 'no result'))
    if not result.startswith('installed '):
        raise NotInstalled(result)
    if restart_after:
        # restart_after=False: the caller restarts it (hallow's cargo xtask install boots it through the gate).
        restart_and_wait(host, key, log)
    return result

def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('image', type=Path)
    p.add_argument('--host', help='default for hallow: root at the name aarch64/apple/hallow_host.py finds')
    p.add_argument('--platform', default='hallow')
    p.add_argument('--trial', action='store_true')
    p.add_argument('--no-restart', action='store_true', help='only stage the image')
    a = p.parse_args()
    if not a.host:
        if a.platform != 'hallow':
            p.error('--host is needed for ' + a.platform)
        sys.path.insert(0, str(DESKTOP.parent / 'aarch64/apple'))
        import hallow_host
        a.host = 'root@' + hallow_host.host()
    try:
        ship_boot(a.host, a.platform, a.image, a.trial, not a.no_restart)
    except Exception as error:
        sys.exit(f'ship --boot: {error}')


if __name__ == '__main__':
    main()
