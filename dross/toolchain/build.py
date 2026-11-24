#!/usr/bin/env python3
"""Cross-build using the private native std. The compiler still runs on the host."""
import argparse
import os
import json
from pathlib import Path
import subprocess
import sys
import prepare
from elf import check

parser = argparse.ArgumentParser()
parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], default='x86_64')
parser.add_argument('manifest', type=Path, nargs='?', default=prepare.HERE / 'smoke/Cargo.toml')
parser.add_argument('--bin', action='append', default=[], help='Build only these Cargo binary targets')
parser.add_argument('--features', help="Cargo features of the manifest's package")
parser.add_argument('--config', action='append', default=[], help="Cargo configuration, as cargo's --config")
parser.add_argument('--locked', action='store_true', help='Require the manifest lockfile to remain unchanged')
args = parser.parse_args()
library = prepare.prepare()
env = dict(os.environ, RUSTC_BOOTSTRAP='1', __CARGO_TESTS_ONLY_SRC_ROOT=str(library))
env['CARGO_TARGET_DIR'] = str(prepare.OUT / 'build')
env['RUSTFLAGS'] = f'-C link-arg=-T{prepare.HERE.parent / "user/user.ld"} ' + prepare.overlay_rustflags()
artifacts = []
images = []
package_artifacts = []
command = ['cargo', 'build', '--release', '--message-format=json', '--manifest-path', str(args.manifest.resolve()),
                '--target', str(prepare.OUT / f'{args.arch}-unknown-dross.json'),
                '-Zjson-target-spec', '-Zbuild-std=std,panic_abort', '-Zbuild-std-features=compiler-builtins-mem']
command.extend(arg for name in args.bin for arg in ['--bin', name])
if args.locked:
    command.append('--locked')
if args.features:
    command += ['--features', args.features]
command.extend(arg for value in args.config for arg in ['--config', value])
with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True) as process:
    for line in process.stdout:
        message = json.loads(line)
        if message.get('reason') == 'compiler-artifact':
            artifacts.extend(message['filenames'])
            package_artifacts.append({key: message[key] for key in ['package_id', 'target', 'filenames']})
            if message.get('executable') and 'bin' in message['target']['kind']:
                images.append(Path(message['executable']))
        elif message.get('reason') == 'compiler-message':
            print(message['message'].get('rendered', ''), file=sys.stderr, end='')
    if process.wait():
        raise SystemExit(process.returncode)
(prepare.OUT / f'packages-{args.arch}.json').write_text(json.dumps(package_artifacts, indent=2) + '\n')
(prepare.OUT / f'artifacts-{args.arch}.json').write_text(json.dumps(artifacts, indent=2) + '\n')

for image in images:
    check(image, args.arch)
    print(f"native ELF verified: {image}")
