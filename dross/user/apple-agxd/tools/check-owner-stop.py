#!/usr/bin/env python3
"""CPU production-path tests and bare-metal checks; no GPU or VM operations."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

parser = argparse.ArgumentParser()
parser.add_argument('--work', type=Path, required=True)
parser.add_argument('--evidence', type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
work = args.work.resolve()
evidence = args.evidence.resolve()
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
harness = work / 'harness'
(harness / 'src').mkdir(parents=True, exist_ok=True)
crate = root / 'dross/user/apple-agxd'
(harness / 'Cargo.toml').write_text(f'''[package]
name="agx-owner-stop-check"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-abi={{path="{root / 'dross/abi'}"}}
dross-rt={{path="{root / 'dross/user/rt'}",default-features=false}}
apple-agx-service={{path="{root / 'dross/user/apple-agx-service'}"}}
''')
(harness / 'src/lib.rs').write_text('''#![cfg_attr(not(test), no_std)]
#![allow(dead_code)]
extern crate alloc;
''' + '\n'.join(f'#[path="{crate / "src" / (name + ".rs")}"]\nmod {name};'
                for name in ['rpc', 'service', 'broker', 'owner_stop'])
    + f'\n#[path="{root / "dross/user/init/src/graphics.rs"}"]\nmod graphics;\n')
manifest = {'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
            'hardware_operations': 0, 'commands': [], 'sources': {}}
for directory in ['dross/user/apple-agxd', 'dross/user/init', 'dross/user/apple-agx-service', 'dross/user/rt']:
    for path in (root / directory).rglob('*.rs'):
        manifest['sources'][str(path.relative_to(root))] = hashlib.sha256(path.read_bytes()).hexdigest()

def run(name, command):
    with (evidence / (name + '.log')).open('w') as log:
        result = subprocess.run(command, cwd=root / 'dross', stdout=log, stderr=subprocess.STDOUT,
                                env={**os.environ, 'CARGO_TARGET_DIR': str(work / 'cargo')})
    manifest['commands'].append({'name': name, 'command': command, 'returncode': result.returncode})
    (evidence / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + '.log')).read_text()[-16000:])
        raise SystemExit(result.returncode)

run('lock', ['cargo', 'generate-lockfile', '--offline', '--manifest-path', str(harness / 'Cargo.toml')])
common = ['--offline', '--locked', '--manifest-path', str(harness / 'Cargo.toml')]
run('host-tests', ['cargo', 'test', *common])
for target in ['aarch64-unknown-none', 'x86_64-unknown-none']:
    run(target, ['cargo', 'check', '--offline', '--locked', '--target', target,
                 '-p', 'apple-agxd', '--bin', 'apple-agxd', '-p', 'init', '--bin', 'init'])
run('aarch64-harness', ['cargo', 'check', *common, '--target', 'aarch64-unknown-none', '--lib'])
run('aarch64-owner-build', ['cargo', 'rustc', '--offline', '--locked', '--release',
    '--target', 'aarch64-unknown-none', '-p', 'apple-agxd', '--bin', 'apple-agxd',
    '--', '-C', f'link-arg=-T{root / "dross/user/user.ld"}'])
run('aarch64-init-build', ['cargo', 'build', '--offline', '--locked', '--release',
    '--target', 'aarch64-unknown-none', '-p', 'init', '--bin', 'init'])
run('diff-check', ['git', 'diff', '--check'])
