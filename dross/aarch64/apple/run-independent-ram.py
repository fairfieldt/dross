#!/usr/bin/env python3
"""RAM-boot native payload objects on hallow and check them over SSH; run under a hallow lease.

Each boot RAM-chainloads a standalone boot.bin through the installed proxy with
ram_payload_client.py (60 s external watchdog, P_VECTOR). A session object
(--session-seconds) boots dross; this script then reads time, keys, boot state
and the kernel log over SSH and waits for the watchdog to return hallow to the
installed proxy. The first SSH connection records the host key; later boots must
present the same key. An --installed object with the cable attached must come up
as the 'dross-installed' proxy instead of booting dross.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
INSTALLED_PROXY = 'm1n1 uartproxy v1.6.1'
ADDRESS = '192.168.0.206'
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'
REMOTE = ('uname -a; echo UTC $(date -u +%s); ls -la /etc/dropbear /disk/dross-m2/keys; '
          'ls -la /disk/dross-m2/home/.dross-boot; od -x /disk/dross-m2/home/.dross-boot/bootstrap.state; '
          '/usr/bin/kmsg /tmp/kmsg.log; tail -c 60000 /tmp/kmsg.log')


def ports():
    from serial.tools import list_ports
    return {p.device: p.description for p in list_ports.comports() if p.vid == 0x1209 and p.pid == 0x316d}


def wait_ports(primary, secondary, description, deadline):
    while time.monotonic() < deadline:
        found = ports()
        if found.get(primary, '').startswith(description) and found.get(secondary, '').startswith(description):
            return found
        time.sleep(1)
    return None


def ssh(out, strict, command, timeout=20):
    argv = ['/usr/bin/ssh', '-i', str(KEY), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=4',
            '-o', 'UserKnownHostsFile=' + str(out / 'known_hosts'),
            '-o', 'StrictHostKeyChecking=' + ('yes' if strict else 'accept-new'), 'root@' + ADDRESS, command]
    return subprocess.run(argv, capture_output=True, timeout=timeout)


def boot(args, case, payload, out):
    out.mkdir()
    record = {'case': case, 'payload': str(payload), 'payload_sha256': hashlib.sha256(payload.read_bytes()).hexdigest(),
              'host_monotonic_start': time.monotonic(), 'host_utc_start': time.time()}
    if not wait_ports(args.primary, args.secondary, INSTALLED_PROXY, time.monotonic() + 5):
        raise RuntimeError('start from the installed proxy on both ports')
    python = args.tools / 'venv/bin/python'
    with (out / 'chainload.log').open('wb') as log:
        status = subprocess.run([python, '-B', HERE / 'ram_payload_client.py', '--tools', args.tools, '--payload', payload,
                                 '--expected-sha', record['payload_sha256'], '--port', args.primary, '--armed', out / 'armed.json'],
                                stdout=log, stderr=subprocess.STDOUT, timeout=300).returncode
    record['client_status'] = status
    if not (out / 'armed.json').exists():
        (out / 'boot.json').write_text(json.dumps(record, indent=2) + '\n')
        raise RuntimeError('payload was not dispatched; see chainload.log')
    armed = json.loads((out / 'armed.json').read_text())['monotonic']
    if case == 'installed-gate':
        # Record every change of the m1n1 ports, and whether dross answers instead.
        seen, last, found = [], None, None
        while time.monotonic() < armed + 55 and not found:
            current = ports()
            if current != last:
                seen.append({'seconds': round(time.monotonic() - armed, 2), 'ports': current})
                last = current
            if all(current.get(port, '').startswith('m1n1 uartproxy dross-installed') for port in (args.primary, args.secondary)):
                found = current
            elif time.monotonic() > armed + 25 and 'ssh' not in record:
                result = ssh(out, False, 'uname -a; /usr/bin/kmsg /tmp/k.log; head -c 3000 /tmp/k.log', timeout=8)
                record['ssh'] = result.returncode
                (out / 'ssh.txt').write_bytes(result.stdout + result.stderr)
            time.sleep(0.5)
        record['port_changes'] = seen
        record['gate_proxy'] = found
        record['gate_proxy_seconds'] = time.monotonic() - armed if found else None
    else:
        # The first connection records the host key; later boots must match it.
        until = armed + args.session_seconds
        while time.monotonic() < until:
            result = ssh(out, args.strict or case != 'first', REMOTE, timeout=40)
            if result.returncode == 0:
                record['ssh_seconds'] = time.monotonic() - armed
                record['host_utc_at_ssh'] = time.time()
                (out / 'ssh.txt').write_bytes(result.stdout)
                (out / 'ssh-stderr.txt').write_bytes(result.stderr)
                break
            record['last_ssh_error'] = result.stderr.decode(errors='replace')[-400:]
            time.sleep(3)
        else:
            record['ssh_seconds'] = None
    # Session: fed for session-seconds, 45 s drain, 60 s timer, then installed m1n1 enumerates.
    limit = armed + (args.session_seconds + 45 if case != 'installed-gate' else 0) + 60 + 40
    back = wait_ports(args.primary, args.secondary, INSTALLED_PROXY, limit)
    record['recovered_seconds'] = time.monotonic() - armed if back else None
    (out / 'boot.json').write_text(json.dumps(record, indent=2, default=str) + '\n')
    if not back:
        raise RuntimeError('installed proxy did not return')
    return record


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--session', type=Path, help='session boot.bin')
    p.add_argument('--session-seconds', type=int, default=300)
    p.add_argument('--boots', type=int, default=2)
    p.add_argument('--installed', type=Path, help='installed-format boot.bin')
    p.add_argument('--strict', action='store_true', help='require the host key already in OUT/known_hosts')
    p.add_argument('--primary', default='/dev/cu.usbmodemRP40JV9R5W1')
    p.add_argument('--secondary', default='/dev/cu.usbmodemRP40JV9R5W3')
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    args.tools = args.tools.resolve()
    if 'results' not in args.out.parts:
        p.error('--out must be under results/')
    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=True)
    sys.path.insert(0, str(args.tools / 'vendor/m1n1/proxyclient'))
    summary = []
    try:
        if args.session:
            for index in range(args.boots):
                summary.append(boot(args, 'first' if index == 0 and not args.strict else 'repeat', args.session.resolve(),
                                    args.out / f'session-{index + 1}'))
        if args.installed:
            summary.append(boot(args, 'installed-gate', args.installed.resolve(), args.out / 'installed-gate'))
    finally:
        (args.out / 'summary.json').write_text(json.dumps(summary, indent=2, default=str) + '\n')


if __name__ == '__main__':
    main()
