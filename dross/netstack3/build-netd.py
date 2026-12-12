#!/usr/bin/env python3
"""Build the userspace network service with its pinned Netstack3 toolchain."""
import os
import argparse
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'riscv64', 'aarch64', 'i586'], default='x86_64')
    args = parser.parse_args()
    target = {'x86_64': 'x86_64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf',
              'aarch64': 'aarch64-unknown-none', 'i586': 'i586-unknown-none'}[args.arch]
    # 32-bit x86 has no target of Rust's own without an operating system: its spec is i586/i586-unknown-none.json, and
    # core and alloc are built with the service (i586/README.md).
    chosen = ['--target', target] if args.arch != 'i586' else [
        '-Zjson-target-spec', '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '--target', str(HERE.parent / 'i586' / f'{target}.json')]
    if os.environ.get('RUSTFLAGS') or os.environ.get('CARGO_ENCODED_RUSTFLAGS'):
        raise SystemExit('Unset RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS to use the target config')
    subprocess.run([sys.executable, HERE / 'prepare.py'], cwd=HERE, check=True)
    build = HERE / 'target/service-build' if args.arch == 'x86_64' else HERE / 'target/service-build' / args.arch
    environment = dict(os.environ, CARGO_TARGET_DIR=str(build))
    subprocess.run(['cargo', 'build', '--locked', '-p', 'oscar-netd', *chosen, '--release'],
                   cwd=HERE, env=environment, check=True)
    out = HERE.parent / 'unix/target'
    if args.arch != 'x86_64':
        out = out / args.arch
    destination = out / 'native' / target / 'release'
    destination.mkdir(parents=True, exist_ok=True)
    for name in ['unix-netd', 'native-net-test']:
        shutil.copy2(build / target / 'release' / name, destination / name)


if __name__ == '__main__':
    main()
