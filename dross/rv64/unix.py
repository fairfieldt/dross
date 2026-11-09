#!/usr/bin/env python3
"""Boot source-built RV64 Linux programs through the native Unix server."""
import argparse
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import time
from pack import pack

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--init', type=Path, help='native init image (default: shared init)')
    parser.add_argument('--daemon', type=Path, help='native Unix server image')
    parser.add_argument('--rootfs', required=True, type=Path)
    parser.add_argument('--conf', required=True, type=Path)
    parser.add_argument('--module', action='append', default=[], metavar='NAME=PATH')
    parser.add_argument('--machine', choices=['virt', 'sifive_u'], default='virt')
    parser.add_argument('--cpus', type=int, choices=range(1, 65), default=4, metavar='1-64',
                        help="application harts, up to the kernel's 64 (at most 4 on sifive_u)")
    parser.add_argument('--memory', default='1G')
    parser.add_argument('--timeout', type=float, default=180)
    parser.add_argument('--log', type=Path, default=ROOT / 'target/rv64-unix/qemu.log')
    parser.add_argument('--no-build', action='store_true')
    args = parser.parse_args()
    if args.machine == 'sifive_u' and args.cpus > 4:
        parser.error('sifive_u has 4 application harts')
    if not args.no_build:
        subprocess.run([str(ROOT / 'rv64/build.sh'), 'rv-unix'], cwd=ROOT, check=True)
    native = ROOT / 'target/riscv64gc-unknown-none-elf/release'
    modules = [('init', args.init or native / 'init'), ('unixd', args.daemon or native / 'unixd'),
               ('rootfs.tar', args.rootfs), ('init.conf', args.conf)]
    modules += [item.split('=', 1) for item in args.module]
    args.log.parent.mkdir(parents=True, exist_ok=True)
    bundle = args.log.with_suffix('.modules')
    pack(bundle, modules)
    kernel = args.log.with_suffix(".Image")
    shutil.copyfile(ROOT / "target/dross-rv64-rv-unix.Image", kernel)
    command = ['qemu-system-riscv64', '-machine', args.machine, '-cpu', 'sifive-u54',
               '-smp', str(args.cpus + (args.machine == 'sifive_u')), '-m', args.memory,
               '-kernel', str(kernel),
               '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    output = bytearray()
    pending = bytearray()
    halted = False
    with args.log.open('wb') as log, subprocess.Popen(command, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=ROOT) as child:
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
                if not halted and b'rv64: shutdown unavailable; halted (success)' in output and b'all checks passed' in output:
                    halted = True
                    child.terminate()
                if b'panic on cpu' in output or b'checks FAILED' in output:
                    raise RuntimeError(f'Guest failed; see {args.log}')
            code = child.wait(timeout=2)
            if (code and not (halted and code == -15)) or b'all checks passed' not in output:
                raise RuntimeError(f'Guest status {code} without successful checks; see {args.log}')
        finally:
            selector.close()
            if child.poll() is None:
                child.kill()
                child.wait()
    print(f'PASS: RV64 Unix, {args.machine}, {args.cpus} application harts; {args.log}')


if __name__ == '__main__':
    main()
