#!/usr/bin/env python3
"""Build native gpud/C fixtures and run graphics prototypes without unixd."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
REPO = ROOT.parents[1]

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('evidence must be outside target/')
    out.mkdir(parents=True, exist_ok=True)
    records = []
    env = dict(os.environ, CARGO_BUILD_JOBS='4')
    def run(name, command):
        records.append({'name':name, 'command':[str(s) for s in command]})
        (out/'commands.json').write_text(json.dumps(records, indent=2)+'\n')
        print(name, flush=True)
        with (out/f'{name}.log').open('w') as log:
            subprocess.run(command, cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    for name, manifest, extra in [
        ('c-runtime', ROOT/'c-runtime/Cargo.toml', []),
        ('c-smoke', ROOT/'c-smoke/Cargo.toml', []),
        ('mesa-smoke', ROOT/'mesa-smoke/Cargo.toml', []),
        ('mesa-frame', ROOT/'mesa-frame/Cargo.toml', []),
        ('mesa-channel', ROOT/'mesa-channel-test/Cargo.toml', []),
        ('native-mesa-init', ROOT/'native-mesa-check/Cargo.toml', []),
        ('gpud', REPO/'driver/gpud/Cargo.toml', ['--bin','gpud']),
    ]:
        run(name+'-build', [sys.executable, ROOT/'build.py', manifest, *extra])
    fixture = out/'firmware'
    fixture.mkdir(exist_ok=True)
    (fixture/'firmware.bin').write_bytes(bytes(i&255 for i in range(8193)))
    binaries = out/'bin'
    binaries.mkdir(exist_ok=True)
    for name in ['dross-c-smoke', 'dross-mesa-smoke', 'dross-mesa-frame', 'dross-mesa-fd-test', 'dross-mesa-channel-test', 'dross-native-mesa-check', 'gpud']:
        shutil.copy2(ROOT/'target/build/x86_64-unknown-dross/release'/name, binaries/name)
    for name, executable, marker, extra in [
        ('c-runtime-vm', 'dross-c-smoke', 'native-c:', ['--filesystem','--fixture',fixture]),
        ('mesa-vm', 'dross-mesa-smoke', 'native-mesa: ACO AMD', []),
        ('mesa-runtime', 'dross-mesa-frame', 'Vulkan instance/runtime check passed', ['--arg','runtime-check']),
        ('mesa-channel', 'dross-mesa-channel-test', 'gpud-channel-test:', []),
        ('mesa-memory', 'dross-mesa-fd-test', 'native-mesa-fd:', []),
        ('native-mesa-init', 'dross-native-mesa-check', 'native-mesa-init:', []),
        ('gpud-vm', 'gpud', 'gpud-native: imported GMC', ['--arg','runtime-check']),
        ('mesa-one-cpu', 'dross-mesa-smoke', 'native-mesa: ACO AMD', ['--smp','1']),
    ]:
        run(name, [sys.executable, ROOT/'test-vm.py','--audit','--program',binaries/executable,'--marker',marker,'--out',out/name,*extra])
    shutil.copy2(REPO/'results/native-graphics/inputs.json', out/'inputs.json')
    shutil.copy2(ROOT/'target/native-graphics/cxx/sources.json', out/'cxx-sources.json')
    print(out)

if __name__ == '__main__':
    main()
