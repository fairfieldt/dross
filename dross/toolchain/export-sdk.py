#!/usr/bin/env python3
"""Export native target libraries for the matching unixd Rust host toolchain."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import prepare

out = prepare.OUT / 'sdk'
manifest = prepare.OUT / 'artifacts-x86_64.json'
if not manifest.exists():
    raise SystemExit('Build the native std smoke first: python3 dross/toolchain/build.py')
files = [Path(name) for name in json.loads(manifest.read_text())
         if name.endswith('.rlib') and 'x86_64-unknown-dross' in Path(name).parts]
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
