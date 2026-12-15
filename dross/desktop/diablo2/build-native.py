#!/usr/bin/env python3
"""Builds the native oscar-diablo2 for one CPU architecture and prints its path. Needs the native toolchain
(toolchain/build.py) and Zig; fetches the pinned game source and SDL into this checkout's target/."""
import argparse
import importlib.util
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]


def source(directory):
    spec = importlib.util.spec_from_file_location(f'fetch_{directory.name}', directory / 'fetch.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return str(module.fetch())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['aarch64', 'x86_64'], required=True)
    args = parser.parse_args()
    cxx = DROSS / f'toolchain/target/native-graphics/cxx-{args.arch}'
    subprocess.run([sys.executable, DROSS / 'toolchain/mesa/build-cxx.py', '--arch', args.arch, '--out-dir', cxx], check=True)
    env = dict(os.environ, OSCAR_REDIVIVUS_SOURCE=source(HERE), OSCAR_SDL3_SOURCE=source(HERE.parent / 'sdl3'),
               OSCAR_NATIVE_CXX=str(cxx / 'libnativecxx.a'))
    subprocess.run([sys.executable, DROSS / 'toolchain/build.py', '--arch', args.arch, HERE / 'Cargo.toml',
                    '--bin', 'oscar-diablo2', '--features', 'engine'], cwd=DROSS, env=env, check=True)
    print(DROSS / f'toolchain/target/build/{args.arch}-unknown-dross/release/oscar-diablo2')


if __name__ == '__main__':
    main()
