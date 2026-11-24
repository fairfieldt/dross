#!/usr/bin/env python3
"""Exercise the real Ladybird application through production Oscar services."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
REPO = LADYBIRD.parents[2]
DROSS = REPO / 'dross'
SDK = DROSS / 'toolchain'
ARCHES = {'x86_64': 'x86_64-unknown-none', 'aarch64': 'aarch64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf'}
HELPERS = ['compositor', 'request-server', 'image-decoder', 'web-content', 'media-server', 'audio-server', 'video-decoder', 'web-rtc']
MARKER = 'ladybird-browser-vm: rendering, input, navigation, resize, shutdown and restart PASS'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=ARCHES, required=True)
    parser.add_argument('--out', type=Path, required=True, help='New evidence directory in the primary checkout results/')
    args = parser.parse_args()
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('evidence belongs outside target/')
    programs = LADYBIRD / f'target/runtime-js/cargo/{args.arch}-unknown-dross/release'
    netd = DROSS / 'unix/target' / ('' if args.arch == 'x86_64' else args.arch) / 'native' / ARCHES[args.arch] / 'release/unix-netd'
    grants = [('netd-image', netd), ('app-image', SDK / f'target/build/{args.arch}-unknown-dross/release/ladybird-browser-vm'), ('ladybird-browser-image', programs / 'oscar-ladybird')]
    grants += [(f'ladybird-{helper}-image', programs / f'oscar-ladybird-{helper}') for helper in HELPERS]
    grants += [('ladybird-resources', LADYBIRD / 'target/resources/ladybird-resources')]
    for name, path in grants:
        if name in ("app-image", "netd-image"): continue
        if not path.is_file():
            parser.error(f'build the native browser and helpers first: missing {path}')
    out.mkdir(parents=True, exist_ok=False)
    target = LADYBIRD / 'target/vm-services'
    env = dict(os.environ, OSCAR_LADYBIRD_SESSION=str(target / ARCHES[args.arch] / 'release/oscar-session'),
               OSCAR_LADYBIRD_WINDOWD=str(target / ARCHES[args.arch] / 'release/oscar-windowd'))
    supervisor = LADYBIRD / 'target/network/supervisor'
    commands = [
        [sys.executable, str(DROSS / 'netstack3/build-netd.py'), '--arch', args.arch],
        ['cargo', 'build', '--release', '--locked', '--manifest-path', str(LADYBIRD / 'network/probe-supervisor/Cargo.toml'), '--target', ARCHES[args.arch], '--target-dir', str(supervisor)],
        ['cargo', 'build', '--release', '--locked', '--manifest-path', str(DROSS / 'desktop/Cargo.toml'),
         '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session', '--bin', 'oscar-windowd',
         '--target', ARCHES[args.arch], '--target-dir', str(target)],
        [sys.executable, str(SDK / 'build.py'), '--arch', args.arch, '--locked', str(HERE / 'Cargo.toml')],
        [sys.executable, str(SDK / ('test-vm.py' if args.arch == 'x86_64' else 'test-cross-vm.py')),
         *([] if args.arch == 'x86_64' else ['--arch', args.arch]), '--out', str(out / 'vm'), '--filesystem',
         '--source-manifest-only', '--seconds', '240', '--memory-mib', '4096',
         '--program', str(supervisor / ARCHES[args.arch] / 'release/ladybird-network-supervisor'),
         '--marker', MARKER,
         *[word for name, path in grants for word in ['--grant', f'{name}={path}:{name}']]],
    ]
    sources = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--',
        'dross/desktop/ladybird', 'dross/desktop/native', 'dross/desktop/browser/shell', 'dross/desktop/core', 'dross/netstack3', 'dross/user/rt', 'dross/protocol', 'dross/toolchain/host', 'dross/toolchain/std', 'dross/toolchain/c-runtime'], cwd=REPO, text=True).splitlines()
    hashes = {name: hashlib.sha256((REPO / name).read_bytes()).hexdigest() for name in sorted(set(sources)) if (REPO / name).is_file()}
    record = {'arch': args.arch, 'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
              'commands': commands, 'sources': hashes, 'grants': {name: {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else 'built by commands above'} for name, path in grants},
              'environment': {name: env[name] for name in ['OSCAR_LADYBIRD_SESSION', 'OSCAR_LADYBIRD_WINDOWD']}}
    (out / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
    for index, command in enumerate(commands):
        if index == len(commands)-1:
            record['grants'] = {name: {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()} for name, path in grants}
            record['supervisor_rustflags'] = f'-C relocation-model=static -C link-arg=-T{DROSS / "user/user.ld"}'
            (out / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
        with (out / f'step-{index}.log').open('w') as log:
            command_env = env
            if index == 1:
                command_env = dict(env, RUSTFLAGS=f'-C relocation-model=static -C link-arg=-T{DROSS / "user/user.ld"}')
            subprocess.run(command, cwd=DROSS, env=command_env, stdout=log, stderr=subprocess.STDOUT, check=True)
    changed = [name for name, digest in hashes.items() if hashlib.sha256((REPO / name).read_bytes()).hexdigest() != digest]
    (out / 'result.json').write_text(json.dumps({'passed': not changed, 'changed_during_run': changed}, indent=2) + '\n')
    if changed:
        raise SystemExit('source changed during acceptance; inspect inputs.json and rerun')
    print('Ladybird native browser VM passed:', args.arch, out)


if __name__ == '__main__':
    main()
