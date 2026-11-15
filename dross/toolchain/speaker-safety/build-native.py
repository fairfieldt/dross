#!/usr/bin/env python3
"""Build the native dross-speaker-model from this checkout alone, and print its path.

Fetches speakersafetyd at the commit upstream.json pins into this tree's target/ (once per tree; git checks the
commit, and prepare.py checks every input file against upstream.json's SHA-256 during the build), then
cross-builds the model with toolchain/build.py. `cargo xtask image hallow` runs it for every image.
"""
import json
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
SOURCE = DROSS / 'target/apple-m2/speakersafetyd'


def git(*args, capture=False):
    command = ['git', '-C', str(SOURCE), *args]
    if capture:
        return subprocess.run(command, check=False, capture_output=True, text=True).stdout.strip()
    subprocess.run(command, check=True)


def fetch(pin):
    if SOURCE.joinpath('.git').exists() and git('rev-parse', 'HEAD', capture=True) == pin['revision']:
        return
    SOURCE.mkdir(parents=True, exist_ok=True)
    if not SOURCE.joinpath('.git').exists():
        git('init', '-q')
    git('fetch', '-q', '--depth', '1', pin['repository'] + '.git', pin['revision'])
    git('checkout', '-q', '--force', '--detach', pin['revision'])


def main():
    pin = json.loads((HERE / 'upstream.json').read_text())
    fetch(pin)
    env = dict(os.environ, DROSS_SPEAKERSAFETYD_SOURCE=str(SOURCE))
    subprocess.run(['python3', str(DROSS / 'toolchain/build.py'), '--arch', 'aarch64', str(HERE / 'Cargo.toml')],
                   cwd=DROSS, env=env, check=True)
    print(DROSS / 'toolchain/target/build/aarch64-unknown-dross/release/dross-speaker-model')


if __name__ == '__main__':
    main()
