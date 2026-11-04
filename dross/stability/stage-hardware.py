#!/usr/bin/env python3
"""Package a finite hardware test from an archived native audit acceptance."""
import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
from run import check_memory


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True, help='Validation evidence directory')
    parser.add_argument('--machine', choices=['indite', 'enlight'], required=True)
    parser.add_argument('--receiver-ip', type=ipaddress.IPv4Address, required=True, help='Receiver tailnet address')
    parser.add_argument('--receiver-mac', required=True, help='Receiver LAN interface MAC')
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--out', type=Path, required=True, help='New image/evidence directory')
    parser.add_argument('--duration-ms', type=int, default=0, help='Timed single-boot churn (0 selects the finite gate)')
    args = parser.parse_args()
    if not 0 <= args.duration_ms <= 86_400_000:
        parser.error('duration must be between 0 and 86400000 ms')
    if not re.fullmatch(r'(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}', args.receiver_mac):
        parser.error('invalid receiver MAC')
    if not 1 <= args.port <= 65535:
        parser.error('invalid UDP port')
    base = args.baseline.resolve()
    report = json.loads((base / 'result.json').read_text())
    if report.get('status') != 'pass':
        parser.error('baseline suite must have completed successfully; partial or failed cohorts cannot be staged')
    if args.duration_ms and report.get('suite') != 'full':
        parser.error('timed hardware soak requires a passing full suite')
    name = 'native-soak-smp4'
    step = next((s for s in report['steps'] if s['name'] == name), None)
    if not step or step['status'] != 'pass':
        parser.error('baseline must contain a passing native-soak-smp4 step')
    memory_error = check_memory(step.get('memory', []))
    if memory_error:
        parser.error('baseline fails current reclamation gate: ' + memory_error)
    for item in step['artifacts']:
        path = base / name / 'artifacts' / item['path']
        if sha(path) != item['sha256']:
            parser.error(f'artifact hash mismatch: {path}')
    archive = base / 'source.tar.gz'
    if sha(archive) != report['source_sha256']:
        parser.error('source archive hash mismatch')
    esp = base / name / 'artifacts/target/esp'
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    stager = Path(__file__).read_bytes()
    (out / 'stage-hardware.py').write_bytes(stager)
    target_ip = {'indite': '192.168.0.66', 'enlight': '192.168.0.252'}[args.machine]
    conf = out / 'init.conf'
    conf.write_text(
        f'start ethd netlog 0000:0c:00.0 --ip {target_ip} --to {args.receiver_ip} '
        f'--to-mac {args.receiver_mac} --port {args.port}\n'
        'check posixtest 0 --check\ncheck dyntest 0\n'
        + (f'check-timeout {args.duration_ms + 600_000}\n' if args.duration_ms else '') +
        f'native-check selftest 0 @resource/system=system @module/selftest=image %mode=churn %duration-ms={args.duration_ms}\n'
        'sleep 5000\nreboot\n')
    with tempfile.TemporaryDirectory(prefix='oscar-hw-', dir='/tmp') as temporary:
        source = Path(temporary)
        with tarfile.open(archive) as tar:
            tar.extractall(source, filter='data')
        command = [sys.executable, str(source / 'dross/stage-image.py'), '--out', str(out / 'image'),
                   '--esp', str(esp), '--init-conf', str(conf), '--rootfs', str(esp / 'modules/rootfs.tar')]
        for module in ['ethd', 'posixtest', 'dyntest']:
            command.extend(['--module', f'{module}={esp}/modules/{module}'])
        for path in sorted((esp / 'modules').glob('test-*')):
            command.extend(['--module', f'{path.name}={path}'])
        (out / 'build-command.json').write_text(json.dumps(command, indent=2) + '\n')
        with (out / 'build.log').open('w') as log:
            subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True)
    provenance = {'baseline': str(base), 'source_sha256': report['source_sha256'],
                  'native_step': name, 'machine': args.machine, 'target_ip': target_ip,
                  'receiver_ip': str(args.receiver_ip), 'receiver_mac': args.receiver_mac,
                  'port': args.port, 'efi_sha256': sha(out / 'image/BOOTX64.EFI')}
    provenance['duration_ms'] = args.duration_ms
    provenance['stager_sha256'] = hashlib.sha256(stager).hexdigest()
    (out / 'inputs.json').write_text(json.dumps(provenance, indent=2) + '\n')
    print(out / 'image/BOOTX64.EFI')
    print(provenance['efi_sha256'])


if __name__ == '__main__':
    main()
