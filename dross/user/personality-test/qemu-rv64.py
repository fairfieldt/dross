#!/usr/bin/env python3
"""Build and run the finite RV64 personality/controller checks locally."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import subprocess
import sys
import tarfile
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack


def run(command, **kwargs):
    return subprocess.run(command, cwd=ROOT, check=True, **kwargs)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--machine', choices=['virt', 'sifive_u'], default='virt')
    parser.add_argument('--smp', type=int, choices=range(1, 65), default=4, metavar='1-64',
                        help="application harts, up to the kernel's 64 (the sifive_u management hart is excluded; "
                             'that machine has 4)')
    parser.add_argument('--profile', choices=['release', 'debug'], default='release')
    parser.add_argument('--audit', action='store_true')
    parser.add_argument('--timeout', type=float, default=180)
    parser.add_argument('--output', type=Path, default=ROOT / 'target/personality-rv64/controller')
    parser.add_argument('--no-build', action='store_true')
    args = parser.parse_args()
    if args.machine == 'sifive_u' and args.smp > 4:
        parser.error('sifive_u has 4 application harts')
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    target = output / 'cargo'
    native = target / 'riscv64gc-unknown-none-elf' / args.profile
    kernel = output / f'dross-{args.profile}.Image'
    fixture = output / 'personality-fixture'
    if not args.no_build:
        env = dict(os.environ, CARGO_TARGET_DIR=str(target))
        profile = ['--release'] if args.profile == 'release' else []
        run(['cargo', 'build', '--target', 'riscv64gc-unknown-none-elf', *profile,
             '-p', 'rv-smoke', '-p', 'init', '-p', 'dross-unixd', '-p', 'personality-test'], env=env)
        env['DROSS_RV_INIT'] = str(native / 'rv-smoke')
        run(['cargo', 'build', '--target', 'riscv64gc-unknown-none-elf', *profile,
             '-p', 'dross', *(['--features', 'audit-test'] if args.audit else [])], env=env)
        run([sys.executable, 'rv64/image.py', str(native / 'dross'), str(kernel)])
        run(['zig', 'cc', '-target', 'riscv64-linux-musl', '-O2', '-ffreestanding',
             '-fno-builtin', '-fno-stack-protector', '-fno-pic', '-fno-pie', '-nostdlib',
             '-static', '-Wall', '-Wextra', '-Werror', 'user/personality-test/start.S',
             'user/personality-test/fixture.c', '-o', str(fixture)])
    modules = [('init', native / 'init'), ('unixd', native / 'unixd'),
               ('personality-test', native / 'personality-test'), ('personality-fixture', fixture)]
    for _, path in modules:
        if not path.is_file():
            raise SystemExit(f'missing input: {path}')
        data = path.read_bytes()
        if data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 243:
            raise SystemExit(f'not an RV64 ELF: {path}')
    rootfs = output / 'rootfs.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT) as archive:
        archive.add(fixture, arcname='fixture')
        archive.add(ROOT / 'linux/rootfs/etc', arcname='etc')
    conf = output / 'init.conf'
    conf.write_text('native-check personality-test 0 @module/unixd=server '
                    '@module/personality-fixture=fixture @module/rootfs.tar=rootfs '
                    '@resource/system=system\nreboot\n')
    modules += [('rootfs.tar', rootfs), ('init.conf', conf)]
    label = f'{args.profile}-{args.machine}-{args.smp}'
    required = [b'personality: concurrent calls', b'personality: server death',
                b'personality: overlapping syscall and native fault reached the generic supervisor',
                b'personality: memory protocol and expired call capability passed',
                b'personality: calls served without waking the caller passed',
                b'personality: sealed execution reads enforce rights and bounds',
                b'personality: generic process construction',
                b'all checks passed']
    manifest = {'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
                'git_status': subprocess.check_output(['git', 'status', '--short'], cwd=ROOT, text=True),
                'inputs': {name: {'path': str(path), 'sha256': sha(path)} for name, path in modules},
                'kernel': {'path': str(kernel), 'sha256': sha(kernel)},
                'qemu_version': subprocess.check_output(['qemu-system-riscv64', '--version'], text=True).splitlines()[0]}
    # The per-boot entropy module is private and removed after execution.
    with tempfile.TemporaryDirectory(prefix='.boot-', dir=output) as temporary:
        bundle = Path(temporary) / 'modules'
        pack(bundle, modules)
        command = ['qemu-system-riscv64', '-machine', args.machine, '-cpu', 'sifive-u54',
                   '-smp', str(args.smp + (args.machine == 'sifive_u')), '-m', '1G',
                   '-kernel', str(kernel), '-initrd', str(bundle), '-nographic',
                   '-monitor', 'none', '-no-reboot', '-nic', 'none']
        manifest['command'] = command
        (output / f'{label}.json').write_text(json.dumps(manifest, indent=2) + '\n')
        started = time.monotonic()
        content = bytearray()
        halted = False
        with (output / f'{label}.log').open('wb') as log, subprocess.Popen(command, cwd=ROOT,
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
            poll = selectors.DefaultSelector()
            poll.register(child.stdout, selectors.EVENT_READ)
            try:
                while True:
                    if time.monotonic() - started > args.timeout:
                        raise RuntimeError(f'QEMU timed out: {label}')
                    if not poll.select(.1):
                        continue
                    chunk = os.read(child.stdout.fileno(), 65536)
                    if not chunk:
                        break
                    content.extend(chunk)
                    log.write(chunk)
                    log.flush()
                    sys.stdout.buffer.write(chunk)
                    sys.stdout.buffer.flush()
                    if any(marker in content for marker in [b'panic on cpu', b'panicked at',
                                                            b'checks FAILED', b'halted (failure)']):
                        raise RuntimeError(f'guest failed: {label}')
                    if b'rv64: shutdown unavailable; halted (success)' in content:
                        halted = True
                        child.terminate()
                code = child.wait(timeout=2)
                missing = [marker.decode() for marker in required if marker not in content]
                if (code != 0 and not (halted and code == -15)) or missing:
                    raise RuntimeError(f'QEMU status {code}, missing {missing}: {label}')
            finally:
                poll.close()
                if child.poll() is None:
                    child.kill()
                    child.wait()
    (output / f'{label}-result.json').write_text(json.dumps(
        {'passed': True, 'elapsed_seconds': time.monotonic() - started,
         'log_sha256': sha(output / f'{label}.log')}, indent=2) + '\n')
    print(f'PASS personality/controller checks: {label}')


if __name__ == '__main__':
    main()
