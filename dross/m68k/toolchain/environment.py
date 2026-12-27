#!/usr/bin/env python3
"""Prepare the q800 native toolchain; print the environment for Cargo as JSON."""
import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys

from llvm import CACHE, DROSS, patch_version

NIGHTLY = 'nightly-2026-12-12'
RUST_COMMIT = 'cb1dc3302d6e598161c726988f4a6257fe5f2a74'
LINK = ['-m68040', '-msoft-float', '-nostdlib', '-Wl,--build-id=none']


def flags(objects):
    return '\x1f'.join(word for arg in [*LINK, *objects] for word in ('-C', f'link-arg={arg}'))


def environment():
    compiler = subprocess.check_output(['rustc', '+' + NIGHTLY, '--version', '--verbose'], text=True)
    print(compiler, file=sys.stderr, end='')
    expected = [f'commit-hash: {RUST_COMMIT}', 'host: aarch64-apple-darwin']
    if not all(line in compiler.splitlines() for line in expected):
        raise RuntimeError('q800 needs the pinned macOS/arm64 Rust compiler')
    version = patch_version()
    tree = CACHE/f'build-{version}'
    stamp = tree/'patch.version'
    if not (tree/'lib/libLLVM.dylib').is_file() or not stamp.is_file() or stamp.read_text().strip() != version:
        subprocess.run([sys.executable, Path(__file__).with_name('llvm.py')], check=True, stdout=sys.stderr)
    target = DROSS/'target/q800-shared'/version
    work = target/'objects'
    work.mkdir(parents=True, exist_ok=True)
    for name in ('rt.S', 'atomic64.c'):
        source = Path(__file__).with_name(name)
        obj = work/source.with_suffix('.o').name
        temp = obj.with_suffix(f'.{os.getpid()}.partial')
        try:
            subprocess.run(['m68k-elf-gcc', '-m68040', '-msoft-float', '-Os', '-ffreestanding',
                            '-fno-pie', '-fno-stack-protector', '-Wall', '-Wextra', '-Werror',
                            '-c', source, '-o', temp], check=True)
            temp.replace(obj)
        finally:
            temp.unlink(missing_ok=True)
    return {'RUSTUP_TOOLCHAIN': NIGHTLY,
            'DROSS_M68K_LLVM': str(tree/'lib'),
            'RUSTC_WRAPPER': str(Path(__file__).with_name('rustc-wrapper.sh')),
            'CARGO_TARGET_DIR': str(target),
            'CARGO_ENCODED_RUSTFLAGS': flags([work/'atomic64.o', work/'rt.o'])}


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--shell', action='store_true', help='print shell exports instead of JSON')
    args = p.parse_args()
    env = environment()
    if args.shell:
        for name, value in env.items():
            print(f'export {name}={shlex.quote(value)}')
    else:
        print(json.dumps(env))
