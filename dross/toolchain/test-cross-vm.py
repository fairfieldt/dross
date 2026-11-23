#!/usr/bin/env python3
"""Run the same std/thread smoke on the ARM and RV native kernels."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time
from evidence import snapshot
from elf import check

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
parser = argparse.ArgumentParser()
parser.add_argument('--arch', choices=['aarch64', 'riscv64'], required=True)
parser.add_argument('--out', type=Path, required=True)
parser.add_argument('--seconds', type=int, default=60, help='Maximum VM execution time')
parser.add_argument('--smp', type=int, choices=range(1, 65), default=4, metavar='1-64', help="CPUs, up to the kernel's 64")
parser.add_argument('--program', type=Path, help='Run this native executable instead of the std fixture')
parser.add_argument('--marker', help='Required success text for --program')
parser.add_argument('--source-manifest-only', action='store_true', help='Record source hashes without a rebuildable source archive')
args = parser.parse_args()
if args.program and not args.marker:
    parser.error('--program requires --marker')
args.out = args.out.resolve()
args.out.mkdir(parents=True, exist_ok=True)
out = HERE / 'target' / args.arch
out.mkdir(parents=True, exist_ok=True)
app = args.program.resolve() if args.program else HERE / f'target/build/{args.arch}-unknown-dross/release/dross-std-smoke'
target = 'aarch64-unknown-none' if args.arch == 'aarch64' else 'riscv64gc-unknown-none-elf'
kernel_target = 'aarch64-unknown-none-softfloat' if args.arch == 'aarch64' else target
supervisor = out / f'{target}/release/dross-std-supervisor'
env = dict(os.environ, DROSS_STD_APP=str(app), DROSS_STD_CUSTOM_PROGRAM='1' if args.program else '0')
with (args.out / 'build.log').open('w') as log:
    subprocess.run(['cargo', 'build', '--release', '--manifest-path', str(HERE / 'supervisor/Cargo.toml'),
                    '--target', target, '--target-dir', str(out)], cwd=DROSS, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    variable = 'DROSS_A64_INIT' if args.arch == 'aarch64' else 'DROSS_RV_INIT'
    env[variable] = str(supervisor)
    subprocess.run(['cargo', 'build', '--release', '-p', 'dross', '--target', kernel_target,
                    '--target-dir', str(out)], cwd=DROSS, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    image_script = 'aarch64/image.py' if args.arch == 'aarch64' else 'rv64/image.py'
    subprocess.run(['python3', str(DROSS / image_script), str(out / f'{kernel_target}/release/dross'),
                    str(out / 'kernel.Image')], stdout=log, stderr=subprocess.STDOUT, check=True)
command = [f'qemu-system-{args.arch}', '-machine', 'virt,gic-version=3' if args.arch == 'aarch64' else 'virt',
           '-accel', 'tcg,thread=multi', '-cpu', 'cortex-a72' if args.arch == 'aarch64' else 'sifive-u54',
           '-smp', str(args.smp), '-m', '512M', '-kernel', str(out / 'kernel.Image'),
           '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
record = snapshot(DROSS, args.out, app, command,
                  paths=['toolchain', 'abi', 'kernel', 'user/rt', 'stage-image.py'],
                  archive_source=not args.source_manifest_only)
record['elf'] = check(app, args.arch)
start = time.monotonic()
with (args.out / 'serial.log').open('w') as log:
    result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, timeout=args.seconds)
record.update(returncode=result.returncode, seconds=time.monotonic() - start)
(args.out / 'run.json').write_text(json.dumps(record, indent=2) + '\n')
serial = (args.out / 'serial.log').read_text(errors='replace')
print(serial[-4000:])
assert result.returncode == 0 and (args.marker or 'std-smoke: allocation') in serial and 'std-supervisor: exit=0' in serial
assert '(failure)' not in serial
