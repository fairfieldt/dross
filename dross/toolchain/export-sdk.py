#!/usr/bin/env python3
"""Export native target libraries for the matching unixd Rust host toolchain."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tomllib
import prepare

out = prepare.OUT / 'sdk'
manifest = prepare.OUT / 'artifacts-x86_64.json'
if not manifest.exists():
    raise SystemExit('Build the native std smoke first: python3 dross/toolchain/build.py')
# Export only std's pinned dependency closure, never application libraries.
lock = tomllib.loads((prepare.OUT / 'rust/library/Cargo.lock').read_text())
packages = {package['name']: package for package in lock['package']}
queue, closure = ['std', 'panic_abort', 'proc_macro'], set()
while queue:
    name = queue.pop()
    if name in closure:
        continue
    closure.add(name)
    queue.extend(dep.split()[0] for dep in packages[name].get('dependencies', []))
allowed = {(name, packages[name]['version']) for name in closure}
records = json.loads((prepare.OUT / 'packages-x86_64.json').read_text())
files = []
for record in records:
    name = record['target']['name'].replace('_', '-')
    # Cargo IDs preserve the package spelling while target names use underscores.
    candidates = [package for package in closure if package.replace('_', '-') == name]
    package_id = record['package_id'].rsplit('#', 1)[-1]
    if not any(package_id in [f"{package}@{version}", version] for package, version in allowed if package in candidates):
        continue
    files.extend(Path(name) for name in record['filenames']
                 if name.endswith('.rlib') and 'x86_64-unknown-dross' in Path(name).parts)
if not any(file.name.startswith('libstd-') for file in files):
    raise SystemExit('Build the native std smoke first: python3 dross/toolchain/build.py')
lib = out / 'lib/rustlib/x86_64-unknown-dross/lib'
lib.mkdir(parents=True, exist_ok=True)
for old in lib.glob('*.rlib'):
    old.unlink()
for file in files:
    shutil.copy2(file, lib / file.name)
shutil.copy2(prepare.OUT / 'x86_64-unknown-dross.json', out / 'x86_64-unknown-dross.json')
(out / 'rust-version.txt').write_text(subprocess.check_output(['rustc', '-Vv'], text=True))
print(out)
