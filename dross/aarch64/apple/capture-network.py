#!/usr/bin/env python3
"""Observe a bounded Hallow run with timed SSH stage markers and client traces."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
CHECKOUT = ROOT.parent


def stop_probe(probe):
    # gpuq may put SSH in a separate process group. Find groups belonging to
    # this host probe before stopping its wrapper; no guest process is killed.
    rows = [tuple(map(int, line.split())) for line in subprocess.check_output(
        ['ps', '-axo', 'pid=,ppid=,pgid='], text=True, timeout=1
    ).splitlines() if line.strip()]
    owned = {probe.pid}
    while True:
        children = {pid for pid, parent, _ in rows if parent in owned}
        if children <= owned:
            break
        owned.update(children)
    groups = {probe.pid} | {group for pid, _, group in rows
                            if pid in owned and group in owned}

    def send(sig):
        for group in groups:
            try:
                os.killpg(group, sig)
            except ProcessLookupError:
                pass

    send(signal.SIGTERM)
    try:
        data, _ = probe.communicate(timeout=2)
    except subprocess.TimeoutExpired:
        send(signal.SIGKILL)
        data, _ = probe.communicate()
    return data, sorted(groups)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--inputs', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--runtime', type=int, default=0)
    parser.add_argument('--no-camera', action='store_true', help='Skip host camera captures.')
    args = parser.parse_args()
    inputs, out = args.inputs.resolve(), args.out.resolve()
    if not inputs.is_relative_to(CHECKOUT / 'target') or not all(
        (inputs / name).is_file() for name in ['kernel.Image', 'desktop.bundle', 'init.conf']
    ):
        parser.error('--inputs must contain prepared images under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a new persistent results directory')
    if not 0 <= args.runtime <= 86400:
        parser.error('--runtime must be between 0 and 86400 seconds')
    out.mkdir(parents=True)
    tools = CHECKOUT / 'target/apple-m2'
    credentials = Path.home() / '.config/dross/apple-m2-20261110/aarch64'
    ticket = str(args.ticket)
    command = [
        'gpuq', '--on', 'hallow', 'run', ticket, '--',
        str(tools / 'venv/bin/python'), '-u', str(ROOT / 'aarch64/apple/run.py'),
        str(inputs / 'kernel.Image'), '--initrd', str(inputs / 'desktop.bundle'),
        '--tools', str(tools), '--ticket', ticket, '--runtime', str(args.runtime),
        '--port', '/dev/cu.usbmodemRP40JV9R5W1', '--out', str(out / 'hardware'),
    ]
    if args.no_camera:
        command.append('--no-camera')
    child = subprocess.Popen(command, cwd=CHECKOUT, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True)
    failures = []

    def capture():
        try:
            armed = None
            while child.poll() is None:
                log = out / 'hardware/native.log'
                if log.exists():
                    match = re.search(r'host-monotonic=([0-9.]+)', log.read_text(errors='replace'))
                    if match:
                        armed = float(match[1])
                        break
                time.sleep(.1)
            if armed is None:
                return
            # Finish each eight-second observation before the 60s watchdog can
            # reset a runtime0 guest; a late reset cannot masquerade as a hang.
            offsets = {12, 24, 36, 48}
            if args.runtime:
                offsets.update([args.runtime, args.runtime + 30, args.runtime + 60])
            for index, offset in enumerate(sorted(offsets), 1):
                while child.poll() is None and time.monotonic() < armed + offset:
                    time.sleep(.1)
                if child.poll() is not None:
                    return
                remote = (
                    "printf 'SSH_EXEC_START\\n'; "
                    f'/usr/bin/kmsg /tmp/m2-network-{index}.log && '
                    "printf 'KMSG_DONE\\n' && "
                    f'cat /tmp/m2-network-{index}.log'
                )
                ssh = [
                    'gpuq', '--on', 'hallow', 'run', ticket, '--', 'ssh', '-vvv',
                    '-E', str(out / f'ssh-{index}.debug.log'),
                    '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
                    '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
                    '-o', 'AddKeysToAgent=no',
                    '-o', 'ServerAliveInterval=2', '-o', 'ServerAliveCountMax=2',
                    '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
                    '-o', 'UserKnownHostsFile=' + str(credentials / 'known_hosts'),
                    '-i', str(credentials / 'test-client'), 'root@192.168.0.206', remote,
                ]
                start = time.monotonic()
                probe = subprocess.Popen(ssh, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                         start_new_session=True)
                try:
                    data, _ = probe.communicate(timeout=8)
                    status = probe.returncode
                    stopped_groups = []
                except subprocess.TimeoutExpired:
                    data, stopped_groups = stop_probe(probe)
                    status = 'timeout'
                elapsed = time.monotonic() - start
                (out / f'network-log-{index}.log').write_bytes(data)
                record = {
                    'command': ssh, 'status': status, 'after_watchdog_seconds': start - armed,
                    'elapsed_seconds': elapsed, 'bytes': len(data),
                    'remote_exec_started': b'SSH_EXEC_START\n' in data,
                    'kmsg_completed': b'KMSG_DONE\n' in data,
                    'stopped_host_process_groups': stopped_groups,
                }
                (out / f'network-log-{index}.json').write_text(json.dumps(record, indent=2) + '\n')
                print(f'Network evidence {index}: status={status} '
                      f'exec={record["remote_exec_started"]} '
                      f'kmsg={record["kmsg_completed"]} elapsed={elapsed:.3f}s', flush=True)
        except Exception as error:
            failures.append(repr(error))

    worker = threading.Thread(target=capture)
    worker.start()
    with (out / 'driver.log').open('w') as log:
        for line in child.stdout:
            print(line, end='', flush=True)
            log.write(line)
            log.flush()
    status = child.wait()
    worker.join()
    (out / 'driver.json').write_text(json.dumps({
        'command': command, 'status': status, 'observer_errors': failures,
        'source_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
    }, indent=2) + '\n')
    raise SystemExit(status if status else int(bool(failures)))


if __name__ == '__main__':
    main()
