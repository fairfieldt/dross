#!/usr/bin/env python3
"""Build and verify the shared native Mesa GL provider from this checkout."""
import argparse
import fcntl
import hashlib
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
SDK = Path(__file__).resolve().parents[1]
DROSS = SDK.parent
REPO = DROSS.parent


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def identity():
    paths = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--',
        'dross/toolchain', 'dross/user/rt', 'dross/abi', 'dross/tools/pinned.py', 'dross/.cargo'], cwd=REPO, text=True).splitlines()
    return {
        'sources': {path: digest(REPO / path) for path in sorted(set(paths)) if (REPO / path).is_file()},
        'tools': {tool: subprocess.check_output(tool.split(), cwd=DROSS, text=True).strip()
                  for tool in ['rustc -Vv', 'zig version', 'cmake --version', 'ninja --version']},
    }


def environment(arch):
    root = REPO / 'target/native-zink' / arch
    record = REPO / 'target/graphics-provider' / arch / 'zink-build.json'
    return {'DROSS_HONEYKRISP_ROOT': str(root), 'DROSS_HONEYKRISP_RECORD': str(record)}


def prepare(arch, out, jobs):
    """The record and archives are owned by this tree, even on cache hits."""
    out = Path(out).resolve()
    if 'target' in out.parts or jobs < 1:
        raise ValueError('retain evidence outside target/ and use positive jobs')
    out.mkdir(parents=True, exist_ok=False)
    env = environment(arch)
    record = Path(env['DROSS_HONEYKRISP_RECORD'])
    state = record.parent
    state.mkdir(parents=True, exist_ok=True)
    with (state / 'build.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        inputs = identity()
        stamp = state / 'inputs.json'

        def run(name, command):
            (out / (name + '-command.json')).write_text(json.dumps(list(map(str, command)), indent=2) + '\n')
            with (out / (name + '.log')).open('w') as log:
                subprocess.run(list(map(str, command)), cwd=DROSS, stdout=log, stderr=subprocess.STDOUT, check=True)

        def verify():
            if json.loads(record.read_text()).get('arch') != arch:
                raise ValueError('GL provider architecture mismatch')
            run('verify', [sys.executable, SDK / 'native-honeykrisp/plan.py', '--gl-only',
                '--root', env['DROSS_HONEYKRISP_ROOT'], '--record', record, '--out-dir', out])

        reused = False
        if stamp.is_file() and json.loads(stamp.read_text()) == inputs and record.is_file():
            try:
                verify()
                reused = True
            except (ValueError, OSError, subprocess.CalledProcessError):
                # Missing or altered generated output is rebuilt from pinned inputs.
                pass
        if not reused:
            runtime = SDK / f'target/build/{arch}-unknown-dross/release/libdross_c_runtime.a'
            run('runtime', [sys.executable, SDK / 'build.py', '--arch', arch, SDK / 'c-runtime/Cargo.toml'])
            mesa = REPO / 'target' / arch / 'mesa-integration'
            run('mesa', [sys.executable, SDK / 'mesa/build-asahi.py', '--arch', arch, '--build-root', mesa,
                '--runtime-archive', runtime, '--out', out / 'mesa', '--jobs', jobs])
            run('zink', [sys.executable, SDK / 'mesa/zink/build.py', '--arch', arch, '--mesa-root', mesa,
                '--mesa-record', out / 'mesa/build.json', '--build-root', env['DROSS_HONEYKRISP_ROOT'],
                '--out', out / 'zink', '--jobs', jobs])
            record.write_bytes((out / 'zink/build.json').read_bytes())
            verify()
            if inputs != identity():
                raise ValueError('native GL provider sources changed during build')
            stamp.write_text(json.dumps(inputs, indent=2) + '\n')
        result = {'arch': arch, 'environment': env, 'inputs': inputs, 'reused': reused,
                  'record_sha256': digest(record), 'link_plan_sha256': digest(out / 'gl-link-plan.json')}
        (out / 'build.json').write_text(json.dumps(result, indent=2) + '\n')
        return env


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('-j', '--jobs', type=int, default=4)
    args = parser.parse_args()
    print(json.dumps(prepare(args.arch, args.out, args.jobs)))


if __name__ == '__main__':
    main()
