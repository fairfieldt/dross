#!/usr/bin/env python3
"""Probe hallow's wired SSH every few seconds during a boot: TCP connect time and a full SSH round trip.
Optionally also a timed pull of N bytes over that SSH (--pull) and a ping of each --ping address. Each row records
this host's route to every probed address: the interface it leaves by, and its ARP entry's flags, RTT and expiry
(`route -n get`; the MAC itself is not readable here).

Run under the boot's gpuq lease alongside capture-network.py. Writes one JSON line per probe with the host
monotonic time, so probes line up with the watchdog arming time in the run's native.log.
"""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import time

import hallow_host

CREDENTIALS = Path.home() / '.config/dross/apple-m2-20261110/aarch64'


def route(host):
    """Interface, flags, and the ARP entry's RTT and expiry for one address, from `route -n get`."""
    lines = subprocess.run(['route', '-n', 'get', host], capture_output=True, text=True).stdout.splitlines()
    out = {}
    for i, line in enumerate(lines):
        key, _, value = line.strip().partition(': ')
        if key in ('interface', 'flags', 'gateway'):
            out[key] = value
        if line.strip().startswith('recvpipe') and i + 1 < len(lines):
            numbers = dict(zip(line.split(), lines[i + 1].split()))
            out.update(rtt_ms=numbers.get('rtt,msec'), expire=numbers.get('expire'))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--seconds', type=int, required=True)
    parser.add_argument('--every', type=float, default=3)
    parser.add_argument('--host', help="default: hallow's wired address (hallow_host), or its name if hallow isn't up yet")
    parser.add_argument('--pull', type=int, default=0, metavar='BYTES', help='also time `head -c BYTES /dev/zero` over SSH')
    parser.add_argument('--ping', action='append', default=[], metavar='HOST', help='also ping this address (repeatable)')
    a = parser.parse_args()
    a.host = a.host or hallow_host.wired() or hallow_host.host()
    end = time.monotonic() + a.seconds
    with a.out.open('a', buffering=1) as log:
        while time.monotonic() < end:
            row = {'monotonic': time.monotonic()}
            start = time.monotonic()
            try:
                with socket.create_connection((a.host, 22), timeout=2) as s:
                    row['tcp_ms'] = round((time.monotonic() - start) * 1000, 1)
                    s.settimeout(2)
                    row['banner'] = s.recv(64).decode(errors='replace').strip()
            except OSError as error:
                row['tcp_error'] = type(error).__name__
            start = time.monotonic()
            try:
                ssh = subprocess.run(['ssh', '-T', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=3', '-o', 'IdentitiesOnly=yes',
                                  '-o', 'IdentityAgent=none', '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
                                  '-o', 'UserKnownHostsFile=' + str(CREDENTIALS / 'known_hosts'), '-i', str(CREDENTIALS / 'test-client'),
                                  'root@' + a.host, 'true'], capture_output=True, text=True, timeout=8) if row.get('tcp_ms') else None
            except subprocess.TimeoutExpired:
                ssh = None
                row['ssh_error'] = 'no answer within 8 s'
            if ssh:
                row['ssh_rc'] = ssh.returncode
                row['ssh_ms'] = round((time.monotonic() - start) * 1000, 1)
                if ssh.returncode:
                    row['ssh_error'] = ssh.stderr.strip()[-160:]
                elif a.pull:
                    start = time.monotonic()
                    try:
                        pull = subprocess.run(ssh.args[:-1] + [f'head -c {a.pull} /dev/zero'], capture_output=True,
                                              timeout=30)
                        row['pull_ms'] = round((time.monotonic() - start) * 1000, 1)
                        row['pull_bytes'] = len(pull.stdout)
                    except subprocess.TimeoutExpired as e:
                        row['pull_error'] = f'{len(e.stdout or b"")} bytes in 30 s'
            for host in a.ping:
                done = subprocess.run(['ping', '-c', '1', '-t', '2', host], capture_output=True, text=True)
                times = [w for w in done.stdout.split() if w.startswith('time=')]
                row[f'ping {host}'] = float(times[0][5:]) if times else None
            for host in dict.fromkeys([a.host, *a.ping]):
                row[f'route {host}'] = route(host)
            log.write(json.dumps(row) + '\n')
            time.sleep(max(0, a.every - (time.monotonic() - row['monotonic'])))


if __name__ == '__main__':
    main()
