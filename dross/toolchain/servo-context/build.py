#!/usr/bin/env python3
"""Build the real native adapter using an already copied, qualified provider."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--cache', type=Path, required=True)
parser.add_argument('--out', type=Path, required=True)
args = parser.parse_args()
cache, out = args.cache.resolve(), args.out.resolve()
out.mkdir(parents=True, exist_ok=False)
subprocess.run([sys.executable, str(HERE.parent/'native-gl/prepare-surfman.py'),
                '--root', str(cache/'surfman'), '--out', str(out/'surfman')], check=True)
env = dict(os.environ, RUSTC_BOOTSTRAP='1',
           __CARGO_TESTS_ONLY_SRC_ROOT=str(cache/'sdk/rust/library'),
           CARGO_TARGET_DIR=str(cache/'native'),
           DROSS_AGX_MESA_ROOT=str(cache/'qualified'),
           DROSS_HONEYKRISP_ROOT=str(cache/'mesa'),
           DROSS_HONEYKRISP_RECORD=str(cache/'mesa-record.json'),
           RUSTFLAGS='-C link-arg=-T'+str(REPO/'dross/user/user.ld'))
command = ['cargo', 'build', '--locked', '--release', '--manifest-path', str(HERE/'Cargo.toml'),
           '--config', 'patch.crates-io.surfman.path='+json.dumps(str(cache/'surfman/source/surfman-0.14.0')),
           '--target', str(cache/'sdk/aarch64-unknown-dross.json'),
           '-Zjson-target-spec', '-Zbuild-std=std,panic_abort',
           '-Zbuild-std-features=compiler-builtins-mem', '-j', '4']
def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()
paths = [*HERE.rglob('*.rs'), HERE/'Cargo.toml', HERE/'Cargo.lock',
         REPO/'dross/desktop/browser/engine/native/context.rs',
         REPO/'dross/desktop/browser/engine/surfman/dross.rs']
record = {'command':command, 'cwd':str(REPO),
          'rustc':subprocess.check_output(['rustc', '-Vv'], text=True),
          'environment':{key:env[key] for key in ['RUSTC_BOOTSTRAP', '__CARGO_TESTS_ONLY_SRC_ROOT',
              'CARGO_TARGET_DIR', 'DROSS_AGX_MESA_ROOT', 'DROSS_HONEYKRISP_ROOT',
              'DROSS_HONEYKRISP_RECORD', 'RUSTFLAGS']},
          'source':{str(p.relative_to(REPO)):sha(p) for p in paths},
          'provider_record_sha256':sha(cache/'mesa-record.json'),
          'hardware_operations':0, 'engine_built':False}
with (out/'build.log').open('w') as log:
    record['returncode'] = subprocess.run(command, cwd=REPO, env=env, stdout=log,
                                          stderr=subprocess.STDOUT).returncode
if record['returncode'] == 0:
    image = cache/'native/aarch64-unknown-dross/release/dross-servo-context-check'
    spec = importlib.util.spec_from_file_location('native_elf', HERE.parent/'elf.py')
    elf = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(elf)
    record['elf'] = elf.check(image, 'aarch64')
    record['executable_sha256'] = sha(image)
(out/'result.json').write_text(json.dumps(record, indent=2)+'\n')
print(json.dumps(record, indent=2))
sys.exit(record['returncode'])
