#!/usr/bin/env python3
"""CPU-only RV64 VM gate for the packaged read-only asset provider. Run on Linux."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

from pack import pack
ROOT = Path(__file__).resolve().parents[1]
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--assets', type=Path, required=True)
p.add_argument('--seconds', type=int, default=120)
a = p.parse_args()
if sys.platform != 'linux':
    p.error('run RV64 TCG on voyage')
a.out.mkdir(parents=True, exist_ok=False)
source = os.environ['DROSS_SOURCE_SHA']
commands = [
    ['cargo', 'build', '--locked', '--release', '--target', 'riscv64gc-unknown-none-elf', '-p', 'fsd', '-p', 'init', '-p', 'dross-serviced'],
    ['cargo', 'build', '--locked', '--release', '--manifest-path', 'rv64/quake-assets-check/Cargo.toml', '--target', 'riscv64gc-unknown-none-elf'],
    ['sh', 'rv64/build.sh', 'rv-plain'],
]
for i, command in enumerate(commands):
    with (a.out / f'build-{i}.log').open('w') as log:
        subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
config = a.out / 'init.conf'
config.write_text('check-timeout 60000\nnative-check rv-quake-assets-check 0 @module/fsd=module/fsd @module/quake-assets=module/quake-assets @module/serviced=module/serviced @module/unix-netd=module/unix-netd\nreboot\n')
native = ROOT / 'target/riscv64gc-unknown-none-elf/release'
modules = {'init': native / 'init', 'fsd': native / 'fsd', 'serviced': native / 'serviced',
           'rv-quake-assets-check': ROOT / 'rv64/quake-assets-check/target/riscv64gc-unknown-none-elf/release/rv-quake-assets-check',
           'unix-netd': ROOT / 'unix/target/riscv64/esp/modules/unix-netd', 'quake-assets': a.assets, 'init.conf': config}
bundle = a.out / 'bundle'
pack(bundle, list(modules.items()))
kernel = ROOT / 'target/dross-rv64-plain.Image'
command = ['timeout', str(a.seconds), os.environ.get('QEMU_RV64', 'qemu-system-riscv64'), '-machine', 'virt', '-cpu', 'sifive-u54',
           '-smp', '4', '-m', '2G', '-kernel', str(kernel), '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
with (a.out / 'serial.log').open('w') as log:
    result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT)
serial = (a.out / 'serial.log').read_text()
markers = [f'quake-assets-check: source {source}', 'ok: native RAM assets round 0', 'ok: native RAM assets round 1',
           'ok: native Quake broker datagram grant exchanges loopback UDP', 'ok: RAM assets preserve home registration and reap fsd/block worker', 'init: all checks passed']
def artifact(path):
    return {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
record = {'source': source, 'command': command, 'build_commands': commands, 'returncode': result.returncode,
          'kernel': artifact(kernel), 'modules': {name: artifact(path) for name, path in modules.items()},
          'passed': result.returncode == 0 and all(marker in serial for marker in markers)}
(a.out / 'run.json').write_text(json.dumps(record, indent=2) + '\n')
print(serial[-5000:])
raise SystemExit(0 if record['passed'] else 1)
