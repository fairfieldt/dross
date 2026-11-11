#!/usr/bin/env python3
"""Build the finite native gate and test private proof/custody rules, CPU only.

Actual launcher, game, CPU server, windowd and AGX run only in the parent's
qualified M2 pack. No shader/backend/SDK or hardware execution occurs here.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


parser = argparse.ArgumentParser()
parser.add_argument('--work', type=Path, required=True)
parser.add_argument('--evidence', type=Path, required=True)
args = parser.parse_args()
crate = Path(__file__).resolve().parent
root = crate.parents[2]
work, evidence = args.work.resolve(), args.evidence.resolve()
if not work.is_relative_to(root / 'target'):
    raise SystemExit('work must be under this checkout target/')
work.mkdir(parents=True, exist_ok=True)
evidence.mkdir(parents=True, exist_ok=False)
original = crate / 'src/main.rs'
if sha(original) != '2d5337abf5c36bc4400c345ec919979f0bd252add4366caac5a35d50cd2fa8a1':
    raise SystemExit('original launcher fixture changed')
owned = [crate / 'Cargo.toml', crate / 'src/lib.rs', crate / 'src/lifecycle.rs',
         crate / 'src/bin/native-close.rs', Path(__file__).resolve()]
references = [original, crate / 'Cargo.lock', root / 'dross/user/user.ld',
              root / 'dross/desktop/launcher/src/bin/oscar-launcher.rs',
              root / 'dross/desktop/launcher/src/routing.rs',
              root / 'dross/desktop/native/src/windowd.rs',
              root / 'dross/desktop/native/src/bin/oscar-session.rs',
              root / 'dross/desktop/quake-session/src/main.rs',
              root / 'dross/desktop/quake-wgpu/src/main.rs',
              root / 'dross/user/rv-storage/src/bin/ram-assets.rs',
              *sorted((root / 'dross/user/rt/src').rglob('*.rs')),
              *sorted((root / 'dross/abi/src').rglob('*.rs'))]
manifest = {'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
            'sources': {str(p.relative_to(root)): sha(p) for p in owned},
            'references': {str(p.relative_to(root)): sha(p) for p in references},
            'commands': [], 'gpu_operations': 0, 'native_launches': 0, 'shared_sdk_builds': 0}


def save():
    (evidence / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')


def run(name, command, env=None):
    env = env or {}
    with (evidence / (name + '.log')).open('w') as log:
        result = subprocess.run(command, cwd=root / 'dross', env={**os.environ, **env}, stdout=log, stderr=subprocess.STDOUT)
    manifest['commands'].append({'name': name, 'command': command, 'environment': env, 'returncode': result.returncode})
    save(); print(name, result.returncode, flush=True)
    if result.returncode:
        print((evidence / (name + '.log')).read_text()[-16000:], flush=True)
        raise SystemExit(result.returncode)


common = ['--locked', '--offline', '--manifest-path', str(crate / 'Cargo.toml'), '--target-dir', str(work / 'cargo')]
run('host-proof-custody-tests', ['cargo', 'test', *common, '--lib'], {'RUSTFLAGS': ''})
native = {'RUSTFLAGS': '-C link-arg=-T' + str(root / 'dross/user/user.ld') + ' -C link-arg=-zmax-page-size=4096'}
for binary in ['dross-quake-native-close', 'dross-quake-launcher-fixture']:
    run(binary + '-a64', ['cargo', 'build', *common, '--release', '--target', 'aarch64-unknown-none', '--bin', binary], native)
binary = work / 'cargo/aarch64-unknown-none/release/dross-quake-native-close'
module = work / 'dross-quake-native-close'
run('compact-module', ['python3', str(root / 'dross/rv64/module.py'), str(binary), str(module)])
manifest['module'] = {'path': str(module), 'bytes': module.stat().st_size, 'sha256': sha(module)}
run('format', ['rustfmt', '--edition', '2024', '--config', 'skip_children=true', '--check', *map(str, owned[1:4])])
run('diff-check', ['git', 'diff', '--check', '--', *map(str, owned)])
for field in ['sources', 'references']:
    manifest[field + '_after'] = {p: sha(root / p) for p in manifest[field]}
    manifest['changed_' + field] = [p for p, before in manifest[field].items() if manifest[field + '_after'][p] != before]
manifest['passed'] = not manifest['changed_sources'] and not manifest['changed_references']
save(); print(json.dumps({'passed': manifest['passed'], 'gpu_operations': 0, 'native_launches': 0}), flush=True)
raise SystemExit(0 if manifest['passed'] else 1)
