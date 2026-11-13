#!/usr/bin/env python3
"""Builds the native oscar-quake for one CPU architecture and prints its path.

It links no GPU driver: it loads the Vulkan driver module the platform grants (toolchain/driver-module), so the same
binary runs on Honeykrisp, RADV or any other module. Needs the native toolchain (toolchain/build.py), glslc and Zig;
fetches the pinned Vulkan headers into this checkout's target/.
"""
import argparse
import importlib.util
from pathlib import Path
import os
import subprocess

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
ROOT = DROSS.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['aarch64', 'x86_64'], required=True)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location('fetch_vulkan_headers', HERE / 'fetch-vulkan-headers.py')
    headers = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(headers)
    include = headers.fetch(ROOT / 'target/quake-native/vulkan-headers')
    subprocess.run(['python3', DROSS / 'toolchain/build.py', '--arch', args.arch, HERE / 'Cargo.toml',
                    '--bin', 'oscar-quake', '--features', 'engine'],
                   cwd=DROSS, env=dict(os.environ, OSCAR_VULKAN_HEADERS=str(include)), check=True)
    print(DROSS / f'toolchain/target/build/{args.arch}-unknown-dross/release/oscar-quake')


if __name__ == '__main__':
    main()
