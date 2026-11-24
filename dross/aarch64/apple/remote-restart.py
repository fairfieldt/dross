#!/usr/bin/env python3
"""Restart a hallow whose session end is stuck, over SSH, through its SMC.

Builds apple-smc with the restart-now feature and ships it as the running SMC owner's replacement
(/tmp/services/apple-smc and `initctl restart apple-smc`, as ship.py --restart does; images that still poll for shipped
builds pick the file up by themselves). Init stops the running owner, which hands over the SMC;
the new run takes it over and sends the SMC restart at once. Nothing is unmounted first: use it only when
`reboot` has failed. Needs an image whose apple-smc runs from a `service` line (integration 71361045 or later).
A reboot needs the hallow lease, so run it under `gpuq --on hallow run ID --`.

  remote-restart.py --host hallow-dross-1
"""
import argparse
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
TARGET = ROOT / 'target/restart-now'


def ssh(host, command, data=None, timeout=30):
    return subprocess.run(['ssh', '-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=8', '-o', 'IdentitiesOnly=yes',
                           '-i', str(KEY), f'root@{host}', command], input=data, capture_output=True, timeout=timeout)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--host', required=True, help='e.g. hallow-dross-1, or what hallow_host.py host prints')
    parser.add_argument('--key', type=Path, default=KEY, help='the client key the image authorizes (default hallow\'s test key)')
    args = parser.parse_args()
    globals()['KEY'] = args.key
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'apple-smc',
                    '--features', 'restart-now', '--target-dir', str(TARGET)], cwd=ROOT, check=True)
    sys.path.insert(0, str(ROOT / 'rv64'))
    from module import compact
    program = compact((TARGET / 'aarch64-unknown-none/release/apple-smc').read_bytes())
    # init logs each service start; the first may have scrolled out of the kernel log, but not out of boot.log.
    starts = ssh(args.host, '{ cat /tmp/boot.log; /usr/bin/kmsg; } 2>/dev/null | grep -c "service apple-smc: start"')
    if starts.returncode not in (0, 1):
        sys.exit(f'{args.host}: no SSH')
    if starts.stdout.strip() in (b'', b'0'):
        sys.exit(f'{args.host}: apple-smc is not an init service on this image; it cannot be replaced while running')
    put = ssh(args.host, 'mkdir -p /tmp/services && cat > /tmp/services/apple-smc.new && chmod 755 /tmp/services/apple-smc.new'
              ' && mv /tmp/services/apple-smc.new /tmp/services/apple-smc', data=program)
    if put.returncode != 0:
        sys.exit(f'{args.host}: shipping failed: {put.stderr.decode(errors="replace").strip()}')
    print(f'shipped {len(program)} bytes; init replaces the SMC owner and the machine restarts')
    try:
        # No answer is expected: the machine restarts while initctl waits. Older images have no initctl and poll.
        ssh(args.host, 'test -x /usr/bin/initctl && /usr/bin/initctl restart apple-smc', timeout=10)
    except subprocess.TimeoutExpired:
        pass
    until = time.monotonic() + 30
    while time.monotonic() < until:
        time.sleep(2)
        try:
            if ssh(args.host, 'true', timeout=6).returncode != 0:
                print('the machine stopped answering: restarting')
                return 0
        except subprocess.TimeoutExpired:
            print('the machine stopped answering: restarting')
            return 0
    sys.exit(f'{args.host} still answers after 30 s; read its kernel log for "SMC: remote restart"')


if __name__ == '__main__':
    sys.exit(main())
