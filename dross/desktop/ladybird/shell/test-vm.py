#!/usr/bin/env python3
"""Build and run the native Ladybird C window adapter in an ARM64 CPU VM."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='Fresh retained evidence directory outside target/')
    args = parser.parse_args()
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('retain evidence outside target/')
    out.mkdir(parents=True, exist_ok=False)
    service_target = HERE.parent / 'target/shell-services'
    sdk = REPO / 'dross/toolchain'
    env = dict(os.environ)
    for role in ['SESSION', 'WINDOWD']:
        env['OSCAR_LADYBIRD_' + role] = str(service_target / 'aarch64-unknown-none/release' / ('oscar-' + role.lower()))
    commands = [
        ['cargo', 'test', '--manifest-path', str(HERE / 'Cargo.toml'), '--locked',
         '--target-dir', str(HERE.parent / 'target/shell-host')],
        ['cargo', 'build', '--release', '--locked', '--manifest-path', str(REPO / 'dross/desktop/Cargo.toml'),
         '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session', '--bin', 'oscar-windowd',
         '--target', 'aarch64-unknown-none', '--target-dir', str(service_target)],
        [sys.executable, str(sdk / 'build.py'), '--locked', '--arch', 'aarch64', str(HERE / 'smoke/Cargo.toml')],
        [sys.executable, str(sdk / 'test-cross-vm.py'), '--arch', 'aarch64', '--out', str(out / 'vm'),
         '--program', str(sdk / 'target/build/aarch64-unknown-dross/release/oscar-ladybird-shell-smoke'),
         '--marker', 'ladybird-shell: native C bridge window/input/resize/close PASS', '--source-manifest-only'],
    ]
    scopes = ['dross/desktop/ladybird/shell', 'dross/desktop/browser/shell', 'dross/desktop/native', 'dross/desktop/core']
    files = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--', *scopes], cwd=REPO, text=True).splitlines()
    sources = {name: hashlib.sha256((REPO/name).read_bytes()).hexdigest() for name in sorted(set(files)) if (REPO/name).is_file()}
    record = {'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
              'commands': commands, 'sources': sources, 'environment': {name: value for name, value in env.items() if name.startswith('OSCAR_LADYBIRD_')},
              'scope': 'Native C ABI shell, real CPU windowd/session; no Ladybird rendering engine or hardware GPU.'}
    (out/'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
    for index, command in enumerate(commands):
        with (out / f'step-{index}.log').open('w') as log:
            subprocess.run(command, cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    unchanged = all(hashlib.sha256((REPO/name).read_bytes()).hexdigest() == sha for name, sha in sources.items())
    (out/'result.json').write_text(json.dumps({'passed': unchanged, 'source_unchanged': unchanged})+'\n')
    if not unchanged:
        raise SystemExit('sources changed during acceptance')
    print('native Ladybird shell VM passed:', out)

if __name__ == '__main__':
    main()
