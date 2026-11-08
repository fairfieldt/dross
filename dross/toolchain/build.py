#!/usr/bin/env python3
"""Cross-build using the private native std. The compiler still runs on the host."""
import argparse
import os
import json
from pathlib import Path
import subprocess
import prepare
from elf import check

parser = argparse.ArgumentParser()
parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
parser.add_argument('manifest', type=Path, nargs='?', default=prepare.HERE / 'smoke/Cargo.toml')
args = parser.parse_args()
library = prepare.prepare()
env = dict(os.environ, RUSTC_BOOTSTRAP='1', __CARGO_TESTS_ONLY_SRC_ROOT=str(library))
env['CARGO_TARGET_DIR'] = str(prepare.OUT / 'build')
env['RUSTFLAGS'] = f'-C link-arg=-T{prepare.HERE.parent / "user/user.ld"}'
subprocess.run(['cargo', 'build', '--release', '--manifest-path', str(args.manifest.resolve()),
                '--target', str(prepare.OUT / f'{args.arch}-unknown-dross.json'),
                '-Zjson-target-spec', '-Zbuild-std=std,panic_abort', '-Zbuild-std-features=compiler-builtins-mem'], env=env, check=True)

metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1',
    '--manifest-path', str(args.manifest.resolve())], env=env))
for package in metadata['packages']:
    if Path(package['manifest_path']) != args.manifest.resolve():
        continue
    for target in package['targets']:
        if 'bin' in target['kind']:
            image = prepare.OUT / f"build/{args.arch}-unknown-dross/release/{target['name']}"
            if image.exists():
                check(image, args.arch)
                print(f"native ELF verified: {image}")
