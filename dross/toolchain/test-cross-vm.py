#!/usr/bin/env python3
"""Run the same std/thread smoke on the ARM and RV native kernels."""
import argparse
import hashlib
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
parser.add_argument('--cpu', help='QEMU CPU model; defaults to cortex-a72 or sifive-u54')
parser.add_argument('--memory-mib', type=int, default=512, help='VM RAM in MiB (128–8192)')
parser.add_argument('--filesystem', action='store_true', help='Delegate a private ext4 profile on a disposable RAM disk')
parser.add_argument('--grant', action='append', default=[], metavar='NAME=PATH:HANDLE',
                    help='Embed PATH as module NAME and grant it to --program as HANDLE')
parser.add_argument('--program', type=Path, help='Run this native executable instead of the std fixture')
parser.add_argument('--marker', help='Required success text for --program')
parser.add_argument('--source-manifest-only', action='store_true', help='Record source hashes without a rebuildable source archive')
args = parser.parse_args()
if args.program and not args.marker:
    parser.error('--program requires --marker')
if not 128 <= args.memory_mib <= 8192 or args.seconds < 6:
    parser.error('--memory-mib must be 128–8192 and --seconds at least 6')
grants = []
for value in args.grant:
    name, equal, rest = value.partition('=')
    path, colon, handle = rest.rpartition(':')
    if not args.program or not equal or not colon or not name or not path or not handle or any(c in handle for c in '\t\n\r\0'):
        parser.error('--grant requires --program and NAME=PATH:HANDLE')
    path = str(Path(path).resolve())
    if any(c in path for c in '\t\n\r\0') or not Path(path).is_file():
        parser.error('--grant must name an existing file with no control characters in its path')
    grants.append((handle, path))
if len(grants) > 12 or len({handle for handle, _ in grants}) != len(grants):
    parser.error('at most 12 distinct bootstrap grants are supported')
args.out = args.out.resolve()
args.out.mkdir(parents=True, exist_ok=True)
out = HERE / 'target' / args.arch
out.mkdir(parents=True, exist_ok=True)
app = args.program.resolve() if args.program else HERE / f'target/build/{args.arch}-unknown-dross/release/dross-std-smoke'
target = 'aarch64-unknown-none' if args.arch == 'aarch64' else 'riscv64gc-unknown-none-elf'
kernel_target = 'aarch64-unknown-none-softfloat' if args.arch == 'aarch64' else target
supervisor = out / f'{target}/release/dross-std-supervisor'
env = dict(os.environ, DROSS_STD_APP=str(app), DROSS_STD_CUSTOM_PROGRAM='1' if args.program else '0')
env['DROSS_STD_GRANTS'] = '\n'.join(handle+'\t'+path for handle, path in grants)
env['DROSS_STD_TIMEOUT_MS'] = str((args.seconds-5)*1000)
env['DROSS_STD_BOOT_EPOCH'] = str(int(time.time()))
env.pop('DROSS_STD_FSD', None)
env.pop('DROSS_STD_RAMDISKD', None)
with (args.out / 'build.log').open('w') as log:
    if args.filesystem:
        subprocess.run(['cargo', 'build', '--release', '--locked', '-p', 'fsd', '-p', 'ramdiskd',
                        '--features', 'ramdiskd/native', '--bin', 'fsd', '--bin', 'ramdiskd',
                        '--target', target, '--target-dir', str(out)], cwd=DROSS,
                       stdout=log, stderr=subprocess.STDOUT, check=True)
        env['DROSS_STD_FSD'] = str(out/f'{target}/release/fsd')
        env['DROSS_STD_RAMDISKD'] = str(out/f'{target}/release/ramdiskd')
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
           '-accel', 'tcg,thread=multi', '-cpu', args.cpu or ('cortex-a72' if args.arch == 'aarch64' else 'sifive-u54'),
           '-smp', str(args.smp), '-m', str(args.memory_mib)+'M', '-kernel', str(out / 'kernel.Image'),
           '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
record = snapshot(DROSS, args.out, app, command,
                  paths=['toolchain', 'abi', 'kernel', 'user/rt', 'user/fsd', 'user/ramdiskd', 'stage-image.py'],
                  archive_source=not args.source_manifest_only)
record['elf'] = check(app, args.arch)
record['boot_epoch'] = int(env['DROSS_STD_BOOT_EPOCH'])
record['filesystem'] = args.filesystem
record['filesystem_services'] = {name: {'path': env[name], 'sha256': hashlib.sha256(Path(env[name]).read_bytes()).hexdigest()}
                                 for name in ['DROSS_STD_FSD', 'DROSS_STD_RAMDISKD'] if name in env}
record['grants'] = [{'handle': handle, 'path': path, 'sha256': hashlib.sha256(Path(path).read_bytes()).hexdigest()}
                    for handle, path in grants]
start = time.monotonic()
with (args.out / 'serial.log').open('w') as log:
    result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, timeout=args.seconds)
record.update(returncode=result.returncode, seconds=time.monotonic() - start)
(args.out / 'run.json').write_text(json.dumps(record, indent=2) + '\n')
serial = (args.out / 'serial.log').read_text(errors='replace')
print(serial[-4000:])
assert result.returncode == 0 and (args.marker or 'std-smoke: allocation') in serial and 'std-supervisor: exit=0' in serial
assert '(failure)' not in serial
