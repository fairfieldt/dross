#!/usr/bin/env python3
"""Run a native Ladybird component in an isolated Dross VM without unixd."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64'], default='x86_64')
    parser.add_argument('--program', type=Path)
    parser.add_argument('--marker', default='ladybird-parser: native syntax, Unicode, errors and worker stack passed')
    parser.add_argument('--out', type=Path, required=True, help='New evidence directory')
    parser.add_argument('--build-record', type=Path, required=True, help='Matching build.json from build-parser.py')
    parser.add_argument('--seconds', type=int, default=120)
    parser.add_argument('--smp', type=int, default=4)
    args = parser.parse_args()
    image = (args.program or DROSS/f'toolchain/target/build/{args.arch}-unknown-dross/release/ladybird-parser-probe').resolve()
    record = json.loads(args.build_record.read_text())
    digest = hashlib.sha256(image.read_bytes()).hexdigest()
    if record.get('returncode') != 0 or record.get('image_sha256') != digest:
        parser.error('build record does not identify this successfully built executable')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    (out/'build.json').write_text(json.dumps(record, indent=2)+'\n')
    harness = 'test-vm.py' if args.arch == 'x86_64' else 'test-cross-vm.py'
    command = [sys.executable, str(DROSS/'toolchain'/harness), '--program', str(image),
               '--marker', args.marker, '--out', str(out), '--source-manifest-only',
               '--smp', str(args.smp), '--seconds', str(args.seconds)]
    if args.arch != 'x86_64':
        command += ['--arch', args.arch]
    return subprocess.run(command, cwd=DROSS).returncode

if __name__ == '__main__':
    raise SystemExit(main())
