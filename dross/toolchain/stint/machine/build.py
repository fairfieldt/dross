#!/usr/bin/env python3
"""Build the native Webb3 machine with the Oscar SDK."""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
SDK = HERE.parent.parent
sys.path.insert(0, str(HERE.parent))
from dependencies import native_env, stage_crypto

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
args = parser.parse_args()
metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1'], cwd=HERE))
out = HERE / 'target'
patches = stage_crypto(metadata, out / 'dependencies')
# Keep build-std's and the patched crates' Cargo.lock separate from the registry lock.
stage = out / 'machine'
stage.mkdir(exist_ok=True)
manifest = re.sub(r'path = "([^"]+)"', lambda m: 'path = ' + json.dumps(str((HERE / m[1]).resolve())),
                  (HERE / 'Cargo.toml').read_text())
(stage / 'Cargo.toml').write_text(manifest)
shutil.copyfile(HERE / 'Cargo.lock', stage / 'Cargo.lock')
if not (stage / 'src').exists():
    (stage / 'src').symlink_to(HERE / 'src', target_is_directory=True)
subprocess.run([sys.executable, SDK / 'build.py', '--arch', args.arch, stage / 'Cargo.toml',
                *[arg for value in patches for arg in ['--config', value]]], check=True, env=native_env(args.arch))
