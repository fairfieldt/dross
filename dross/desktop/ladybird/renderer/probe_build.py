#!/usr/bin/env python3
"""Build the native Skia/GL acceptance program for the ordinary app catalog."""
import argparse
import datetime
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
SDK = LADYBIRD.parents[1] / 'toolchain'
REPO = SDK.parents[1]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def prepare_renderer(arch, out, jobs):
    """Shared by GL probes; out is their already-created retained evidence root."""
    out = Path(out).resolve()
    provider = load('ladybird_probe_provider', SDK / 'gl/provider.py')
    environment = provider.prepare(arch, out / 'provider', jobs)
    command = [sys.executable, '-B', str(HERE / 'build.py'), '--arch', arch, '-j', str(jobs)]
    (out / 'skia-command.json').write_text(json.dumps(command, indent=2) + '\n')
    with (out / 'skia.log').open('w') as log:
        subprocess.run(command, cwd=REPO, check=True, stdout=log, stderr=subprocess.STDOUT)
    environment['LADYBIRD_SKIA_ARCHIVES'] = str(LADYBIRD / 'target/skia' / ('build-' + arch))
    return environment


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--out', type=Path)
    parser.add_argument('-j', '--jobs', type=int, default=int(os.environ.get('CARGO_BUILD_JOBS', '4')))
    args = parser.parse_args()
    browser = load('ladybird_probe_build', LADYBIRD / 'build.py')
    out = args.out or browser.primary_checkout() / 'results/ladybird/gpu/skia-builds' / (
        datetime.datetime.now(datetime.UTC).strftime('%Y%m%dT%H%M%S%fZ') + '-' + args.arch)
    out = out.resolve()
    if 'target' in out.parts or args.jobs < 1:
        parser.error('retain evidence outside target/ and use positive jobs')
    out.mkdir(parents=True, exist_ok=False)
    before = browser.inputs()
    record = {'arch': args.arch, 'inputs': before, 'complete': False}
    path = out / 'build.json'
    path.write_text(json.dumps(record, indent=2) + '\n')
    environment = prepare_renderer(args.arch, out, args.jobs)
    environment['CARGO_BUILD_JOBS'] = str(args.jobs)
    command = [sys.executable, '-B', str(SDK / 'build.py'), '--arch', args.arch,
               '--locked', str(HERE / 'Cargo.toml')]
    record.update(command=command, environment=environment)
    path.write_text(json.dumps(record, indent=2) + '\n')
    with (out / 'build.log').open('w') as log:
        result = subprocess.run(command, cwd=REPO, env=dict(os.environ, **environment),
                                stdout=log, stderr=subprocess.STDOUT)
    record['returncode'] = result.returncode
    record['source_stable'] = before == browser.inputs()
    executable = SDK / f'target/build/{args.arch}-unknown-dross/release/ladybird-skia-native'
    if result.returncode == 0:
        record['executable'] = str(executable)
        record['sha256'] = hashlib.sha256(executable.read_bytes()).hexdigest()
    record['complete'] = result.returncode == 0 and record['source_stable']
    path.write_text(json.dumps(record, indent=2) + '\n')
    if not record['complete']:
        raise SystemExit(f'Native Skia probe build failed or inputs changed: {out}')
    print(executable)


if __name__ == '__main__':
    main()
