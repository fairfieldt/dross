#!/usr/bin/env python3
"""Probe hallow's wired SSH every few seconds during a boot: TCP connect time and a full SSH round trip.

Run under the boot's gpuq lease alongside capture-network.py. Writes one JSON line per probe with the host
monotonic time, so probes line up with the watchdog arming time in the run's native.log.
"""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import time

CREDENTIALS = Path.home() / '.config/dross/apple-m2-20261110/aarch64'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--seconds', type=int, required=True)
    parser.add_argument('--every', type=float, default=3)
    parser.add_argument('--host', default='192.168.0.206')
    a = parser.parse_args()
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
            log.write(json.dumps(row) + '\n')
            time.sleep(max(0, a.every - (time.monotonic() - row['monotonic'])))


if __name__ == '__main__':
    main()
