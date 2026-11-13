#!/usr/bin/env python3
"""Build the M2's Vulkan driver module, vulkan-honeykrisp, and the GPU compositor, oscar-windowd-gpu, and its check,
oscar-vkcheck, which load whichever driver module the platform grants.

Builds the native C runtime, Honeykrisp (toolchain/mesa/build-asahi.py) and its native Zink tree
(toolchain/mesa/zink/build.py) under this checkout's target/apple-m2/, the module with
toolchain/vulkan-module/build.py, then the programs with toolchain/build.py. The Mesa builds reuse their trees;
their records go to --evidence, a new directory outside target/ (default results/hallow-gpu/<UTC time>). Prints
the module's, the check's and the compositor's paths last. With --quake it also builds oscar-quake (../quake),
which loads the same module, and prints its path after them.
"""
import argparse
import importlib
from datetime import datetime, timezone
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
ROOT = DROSS.parent


def run(command, env=None):
    print('+', ' '.join(map(str, command)), flush=True)
    subprocess.run([str(c) for c in command], cwd=DROSS, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--evidence', type=Path, help='new directory outside target/ for the Mesa build records')
    parser.add_argument('--jobs', type=int, default=os.cpu_count() or 4)
    parser.add_argument('--quake', action='store_true', help='also build the native oscar-quake (vkQuake)')
    args = parser.parse_args()
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    evidence = (args.evidence or ROOT / 'results/hallow-gpu' / stamp).resolve()
    if evidence.is_relative_to(ROOT / 'target') or evidence.exists():
        parser.error('--evidence must be a new directory outside target/')
    evidence.mkdir(parents=True)
    build = DROSS / 'toolchain/build.py'
    sdk = DROSS / 'toolchain/target'
    run(['python3', build, '--arch', 'aarch64', DROSS / 'toolchain/c-runtime/Cargo.toml'])
    runtime = sdk / 'build/aarch64-unknown-dross/release/libdross_c_runtime.a'
    mesa = ROOT / 'target/apple-m2/mesa-integration'
    zink = ROOT / 'target/apple-m2/native-zink'
    run(['python3', DROSS / 'toolchain/mesa/build-asahi.py', '--build-root', mesa, '--runtime-archive', runtime,
         '--out', evidence / 'asahi', '--jobs', str(args.jobs)])
    run(['python3', DROSS / 'toolchain/mesa/zink/build.py', '--mesa-root', mesa,
         '--mesa-record', evidence / 'asahi/build.json', '--build-root', zink, '--out', evidence / 'zink',
         '--jobs', str(args.jobs)])
    env = dict(os.environ, DROSS_AGX_MESA_ROOT=str(mesa), DROSS_HONEYKRISP_ROOT=str(zink),
               DROSS_HONEYKRISP_RECORD=str(evidence / 'zink/build.json'))
    module = sdk / 'modules/aarch64/vulkan-honeykrisp'
    run(['python3', DROSS / 'toolchain/vulkan-module/build.py', '--arch', 'aarch64', '--family', 'honeykrisp',
         '--out', module], env)
    run(['python3', build, '--arch', 'aarch64', HERE / 'Cargo.toml', '--bin', 'oscar-windowd-gpu', '--bin', 'oscar-vkcheck'])
    print(module)
    names = ['oscar-vkcheck', 'oscar-windowd-gpu']
    if args.quake:
        sys.path.insert(0, str(HERE.parent / 'quake'))
        headers = importlib.import_module('fetch-vulkan-headers').fetch(ROOT / 'target/quake-native/vulkan-headers')
        run(['python3', build, '--arch', 'aarch64', HERE.parent / 'quake/Cargo.toml', '--bin', 'oscar-quake',
             '--features', 'engine'], dict(os.environ, OSCAR_VULKAN_HEADERS=str(headers)))
        names.append('oscar-quake')
    for name in names:
        print(sdk / 'build/aarch64-unknown-dross/release' / name)


if __name__ == '__main__':
    main()
