#!/usr/bin/env python3
"""Capture a stopped guest's CPU state before terminating a timed-out QEMU."""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import sys
import time


def capture(monitor, output):
    evidence = {'monitor': str(monitor), 'captured_at': time.time(), 'commands': []}
    deadline = time.monotonic() + 8
    try:
        with socket.socket(socket.AF_UNIX) as connection:
            connection.settimeout(1)
            connection.connect(str(monitor))
            for command in ['stop', 'info status', 'info cpus', 'info registers -a', 'info irq']:
                connection.sendall(command.encode() + b'\n')
                received = bytearray()
                while time.monotonic() < deadline and len(received) < 1 << 20:
                    try:
                        block = connection.recv(65536)
                    except socket.timeout:
                        break
                    if not block:
                        break
                    received.extend(block)
                    # Initial banner may precede the command response; a short
                    # receive timeout also bounds unsupported HMP commands.
                    connection.settimeout(.2)
                evidence['commands'].append({'command': command, 'output': received.decode(errors='replace')})
                if time.monotonic() >= deadline:
                    break
    except OSError as error:
        evidence['error'] = str(error)
    output.write_text(json.dumps(evidence, indent=2) + '\n')
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--seconds', type=float, required=True)
    parser.add_argument('--monitor', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ['--'] else args.command
    with subprocess.Popen(command) as process:
        try:
            code = process.wait(timeout=args.seconds)
        except subprocess.TimeoutExpired:
            try:
                capture(args.monitor, args.out)
            except Exception as error:
                print('diagnostic capture failed: '+repr(error), file=sys.stderr)
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            return 124
    return code if code >= 0 else 128 - code


if __name__ == '__main__':
    raise SystemExit(main())
