#!/usr/bin/env python3
"""Build the ordinary native WebGL test app for ship.py --test ladybird-webgl-check."""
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
ROOT = HERE.parent
REPO = ROOT.parents[2]
SDK = ROOT.parents[1] / 'toolchain'


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--out', type=Path)
    parser.add_argument('-j', '--jobs', type=int, default=8)
    args = parser.parse_args()
    build = module('ladybird_full_build', ROOT / 'build.py')
    out = args.out or build.primary_checkout() / 'results/ladybird/gpu' / (
        f'webgl-check-{args.arch}-' + datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ'))
    out = out.resolve()
    if 'target' in out.parts:
        raise ValueError('retain probe evidence outside target/')
    out.mkdir(parents=True, exist_ok=False)
    record = {'arch': args.arch, 'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
              'inputs': build.inputs(), 'steps': [], 'complete': False}

    def save():
        (out / 'build.json').write_text(json.dumps(record, indent=2) + '\n')

    def run(name, command, env):
        step = {'name': name, 'command': list(map(str, command)), 'log': str(out / (name + '.log'))}
        record['steps'].append(step)
        save()
        with Path(step['log']).open('w') as log:
            result = subprocess.run(step['command'], cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT)
        step['returncode'] = result.returncode
        save()
        if result.returncode:
            raise SystemExit(f'{name} failed; see {step["log"]}')

    save()
    prepare = module('ladybird_renderer_probe_build', ROOT / 'renderer/probe_build.py')
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    env.update(prepare.prepare_renderer(args.arch, out, args.jobs))
    record['provider_environment'] = {name: value for name, value in env.items()
                                      if name in ('DROSS_HONEYKRISP_ROOT', 'DROSS_HONEYKRISP_RECORD', 'LADYBIRD_SKIA_ARCHIVES')}
    run('angle', [sys.executable, HERE / 'build.py', '--arch', args.arch, '-j', args.jobs], env)
    run('probe', [sys.executable, SDK / 'build.py', '--arch', args.arch, '--locked', HERE / 'Cargo.toml'], env)
    elf = SDK / f'target/build/{args.arch}-unknown-dross/release/ladybird-angle-native'
    record['output'] = {'path': str(elf), 'sha256': hashlib.sha256(elf.read_bytes()).hexdigest()}
    record['complete'] = record['inputs'] == build.inputs()
    save()
    if not record['complete']:
        raise SystemExit(f'WebGL probe source changed during build; see {out / "build.json"}')
    print(elf)


if __name__ == '__main__':
    main()
