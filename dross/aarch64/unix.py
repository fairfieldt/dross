#!/usr/bin/env python3
"""Boot the staged AArch64 Unix image (unix/build.py --arch aarch64) on QEMU virt and run its probe, or with --conf,
the shared init with that init.conf."""
import argparse
import os
from pathlib import Path
import platform
import selectors
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cpus', type=int, default=4)
    parser.add_argument('--memory', default='2G')
    parser.add_argument('--timeout', type=float, default=240)
    parser.add_argument('--log', type=Path, default=ROOT / 'target/aarch64-unix/qemu.log')
    parser.add_argument('--accel', default='hvf' if platform.system() == 'Darwin' else 'kvm')
    parser.add_argument('--module', action='append', default=[], metavar='NAME=PATH')
    parser.add_argument('--conf', type=Path)
    parser.add_argument('--rootfs', type=Path)
    args = parser.parse_args()
    unix = ROOT / 'unix/target/aarch64'
    staged = unix / 'esp/modules'
    modules = [(path.name, path) for path in sorted(staged.iterdir()) if path.name != 'entropy.seed']
    if args.conf:
        modules = [('unixd', staged / 'unixd'), ('rootfs.tar', args.rootfs or staged / 'rootfs.tar')]
        modules += [('init', unix / 'kernel/aarch64-unknown-none/release/init'), ('init.conf', args.conf)]
    modules += [item.split('=', 1) for item in args.module]
    args.log.parent.mkdir(parents=True, exist_ok=True)
    bundle = args.log.with_suffix('.modules')
    pack(bundle, modules)
    kernel = args.log.with_suffix('.Image')
    subprocess.run([sys.executable, str(ROOT / 'aarch64/image.py'),
                    str(unix / 'kernel/aarch64-unknown-none-softfloat/release/dross'), str(kernel)],
                   check=True, stdout=subprocess.DEVNULL)
    command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', args.accel,
               '-cpu', 'max' if args.accel == 'tcg' else 'host', '-smp', str(args.cpus), '-m', args.memory,
               '-kernel', str(kernel), '-initrd', str(bundle), '-nographic', '-monitor', 'none',
               '-no-reboot', '-nic', 'none']
    output = bytearray()
    pending = bytearray()
    with args.log.open('wb') as log, subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                                      stderr=subprocess.STDOUT, cwd=ROOT) as child:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        deadline = time.monotonic() + args.timeout
        try:
            while True:
                if time.monotonic() >= deadline:
                    raise RuntimeError(f'QEMU timed out; see {args.log}')
                if not selector.select(.1):
                    continue
                chunk = os.read(child.stdout.fileno(), 65536)
                if not chunk:
                    break
                output.extend(chunk)
                pending.extend(chunk)
                log.write(chunk)
                log.flush()
                while b'\n' in pending:
                    line, _, pending = pending.partition(b'\n')
                    print(line.decode(errors='replace').rstrip('\r'), flush=True)
            code = child.wait(timeout=2)
            for failure in [b'panic on cpu', b'panicked at', b'checks FAILED', b'aarch64: shutdown (failure)']:
                if failure in output:
                    raise RuntimeError(f'Guest failed ({failure.decode()}); see {args.log}')
            if code or b'all checks passed' not in output or b'aarch64: shutdown (success)' not in output:
                raise RuntimeError(f'Guest status {code} without successful checks; see {args.log}')
        finally:
            selector.close()
            if child.poll() is None:
                child.kill()
                child.wait()
    print(f'PASS: AArch64 Unix, {args.accel}, {args.cpus} CPUs; {args.log}')


if __name__ == '__main__':
    main()
