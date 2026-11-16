#!/usr/bin/env python3
"""Capture one reviewed headless RO probe and wired logs during a bounded native boot."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import threading
import time

import hallow_host

ROOT = Path(__file__).resolve().parents[3]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ticket', type=int, required=True)
    parser.add_argument('--inputs', type=Path, required=True)
    parser.add_argument('--pack', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--probe', choices=['wifi-dart', 'audio-transport'], required=True)
    args = parser.parse_args()
    inputs, out = args.inputs.resolve(), args.out.resolve()
    if args.ticket <= 0 or not inputs.is_relative_to(ROOT / 'target'):
        parser.error('Use a positive active ticket and inputs under this checkout target/.')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a NEW persistent results directory.')
    pack = json.loads(args.pack.read_text())
    assert pack['probe'] == args.probe and pack['passed_pack_readback']
    assert pack['packed_payload_readback_verified'] and pack['include_entropy'] is False
    assert pack['native_high_available'] is False and pack['external_watchdog_seconds_required'] == 60
    assert not any('cpucheck' in name for name in pack['source_modules'])
    assert not pack['usb_writable'] and pack['watchdog_runtime_seconds'] == 0
    for name in ['kernel.Image', 'desktop.bundle', 'init.conf']:
        assert sha(inputs / name) == pack['files'][name]['sha256'], name
    assert '%writable' not in (inputs / 'init.conf').read_text()
    observer_path = Path(__file__).with_name('network-progress.py')
    run_path = Path(__file__).with_name('run.py')
    loaded_sources = {str(p): sha(p) for p in [Path(__file__), observer_path, run_path]}
    packet_before = {str(args.pack.resolve()): sha(args.pack),
                     **{str(inputs / name): sha(inputs / name)
                        for name in ['kernel.Image', 'desktop.bundle', 'init.conf']}}
    spec = importlib.util.spec_from_file_location('network_progress', observer_path)
    observer = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    sys.modules[spec.name] = observer
    spec.loader.exec_module(observer)
    os.umask(0o077)
    out.mkdir(parents=True, mode=0o700)
    os.chmod(out, 0o700)
    credentials = Path.home() / '.config/dross/apple-m2-20261110/aarch64'
    tools = ROOT / 'target/apple-m2'
    command = [
        'gpuq', '--on', 'hallow', 'run', str(args.ticket), '--',
        str(tools / 'venv/bin/python'), '-u', str(ROOT / 'dross/aarch64/apple/run.py'),
        str(inputs / 'kernel.Image'), '--initrd', str(inputs / 'desktop.bundle'),
        '--tools', str(tools), '--ticket', str(args.ticket), '--runtime', '0',
        '--port', '/dev/cu.usbmodemRP40JV9R5W1', '--out', str(out / 'hardware'),
    ]
    command.append('--no-camera')
    child = subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True)
    errors, captures = [], []

    # The packet's init.conf pins its wired address.
    target = hallow_host.names((inputs / 'init.conf').read_text())[0]

    def capture(name, remote, armed):
        ssh = [
            'gpuq', '--on', 'hallow', 'run', str(args.ticket), '--', 'ssh', '-vvv',
            '-E', str(out / (name + '.debug.log')),
            '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=6',
            '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-o', 'AddKeysToAgent=no',
            '-o', 'ServerAliveInterval=2', '-o', 'ServerAliveCountMax=2',
            '-o', 'StrictHostKeyChecking=yes', '-o', 'HostKeyAlias=hallow-m2-native',
            '-o', 'UserKnownHostsFile=' + str(credentials / 'known_hosts'),
            '-i', str(credentials / 'test-client'), 'root@' + target, remote,
        ]
        start = time.monotonic()
        result = observer.observe(ssh, out / name, '', 'raw', observer.Bounds(
            original_ns=8_000_000_000, observation_ns=8_000_000_000))
        record = {'name': name, 'after_watchdog_seconds': start - armed,
                  'result': str(out / name / 'result.json'),
                  'status': result['returncode'], 'timed_out': result['timed_out'],
                  'bytes': result['bytes'], 'sha256': result['sha256'],
                  'transport_passed': result['passed'],
                  'scope': 'Raw transport only; native provenance and AWDO/AATR acceptance are separate.'}
        captures.append(record)
        print(f'{name}: status={record["status"]} timeout={record["timed_out"]} '
              f'bytes={record["bytes"]["stdout"]}', flush=True)

    def collect():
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
            for offset in [12, 24, 36, 48]:
                while child.poll() is None and time.monotonic() < armed + offset:
                    time.sleep(.1)
                if child.poll() is not None:
                    return
                if offset == 12:
                    remote_file = {'wifi-dart': '/tmp/dross-wifi-dart/wifi-dart.snapshot',
                                   'audio-transport': '/tmp/dross-audio-transport/audio-transport.snapshot'}[args.probe]
                    capture('snapshot', 'cat ' + remote_file, armed)
                else:
                    capture('network-' + str(offset),
                            "printf 'SSH_EXEC_START\\n'; /usr/bin/kmsg /tmp/ro-probe-network-"
                            + str(offset) + ".log && printf 'KMSG_DONE\\n' && cat /tmp/ro-probe-network-"
                            + str(offset) + '.log', armed)
        except Exception as error:
            errors.append(repr(error))

    worker = threading.Thread(target=collect)
    worker.start()
    with (out / 'driver.log').open('x') as log:
        for line in child.stdout:
            log.write(line)
            log.flush()
            print(line, end='', flush=True)
    status = child.wait()
    worker.join()
    changed_sources = [str(p) for p, expected in loaded_sources.items() if sha(Path(p)) != expected]
    if changed_sources:
        errors.append('loaded source changed during capture')
    changed_packet = [p for p, digest in packet_before.items() if sha(Path(p)) != digest]
    if changed_packet:
        errors.append('packet or receipt changed during capture')
    record = {'probe': args.probe, 'camera_capture_enabled': False,
              'command': command, 'status': status, 'observer_errors': errors,
              'packet_before': packet_before, 'changed_packet': changed_packet,
              'loaded_sources': loaded_sources, 'changed_sources': changed_sources,
              'pack_sha256': sha(args.pack), 'source_sha256': sha(Path(__file__)),
              'process_observer_sha256': sha(observer_path), 'captures': captures,
              'scope': 'Private snapshot followed by three original eight-second wired-log observations; hardware recovery is recorded separately.'}
    (out / 'driver.json').write_text(json.dumps(record, indent=2) + '\n')
    raise SystemExit(status if status else int(bool(errors)))


if __name__ == '__main__':
    main()
