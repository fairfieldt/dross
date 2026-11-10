#!/usr/bin/env python3
"""Build the pinned m1n1 and its proxy environment on the macOS development host."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys

M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
ROOT = Path(__file__).resolve().parents[2]


def run(*args, **kwargs):
    return subprocess.run(list(map(str, args)), check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2')
    args = parser.parse_args()
    if platform.system() != 'Darwin' or platform.machine() != 'arm64':
        parser.error('This host setup currently supports Apple Silicon macOS.')
    for tool in ('git', 'make', 'magick', 'rustc'):
        if not shutil.which(tool):
            parser.error(f'Missing {tool}; see aarch64/apple/README.md.')
    out = args.out.resolve()
    source = out / 'vendor/m1n1'
    source.parent.mkdir(parents=True, exist_ok=True)
    if not source.exists():
        run('git', 'init', source)
        run('git', '-C', source, 'remote', 'add', 'origin', 'https://github.com/AsahiLinux/m1n1.git')
        run('git', '-C', source, 'fetch', '--depth', '1', 'origin', M1N1)
        run('git', '-C', source, 'checkout', '--detach', M1N1)
        run('git', '-C', source, 'submodule', 'update', '--init', '--recursive', '--depth', '1')
    revision = subprocess.check_output(['git', '-C', str(source), 'rev-parse', 'HEAD'], text=True).strip()
    if revision != M1N1:
        parser.error(f'{source} is at {revision}; expected {M1N1}. Use a fresh output directory.')
    run('git', '-C', source, 'diff', '--quiet', 'HEAD')
    venv = out / 'venv'
    if not (venv / 'bin/python').exists():
        run(sys.executable, '-m', 'venv', venv)
    python = venv / 'bin/python'
    run(python, '-m', 'pip', 'install', '--disable-pip-version-check', '-r', source / 'requirements.txt')
    # Homebrew LLVM can be installed without its separate lld package. Rust supplies the ELF linker we need.
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    linker = sysroot / 'lib/rustlib/aarch64-apple-darwin/bin/rust-lld'
    if not linker.is_file():
        parser.error(f'Missing Rust ELF linker: {linker}')
    run('make', '-j4', f'LD={linker} -flavor gnu', cwd=source)
    image = source / 'build/m1n1.bin'
    manifest = {
        'm1n1_revision': revision,
        'm1n1_sha256': hashlib.sha256(image.read_bytes()).hexdigest(),
        'requirements_sha256': hashlib.sha256((source / 'requirements.txt').read_bytes()).hexdigest(),
        'python': str(python),
        'linker': str(linker),
    }
    (out / 'host-tools.json').write_text(json.dumps(manifest, indent=2) + '\n')
    run(python, source / 'proxyclient/tools/linux.py', '--help')
    print(f'Host tools ready: {out}')


if __name__ == '__main__':
    main()
