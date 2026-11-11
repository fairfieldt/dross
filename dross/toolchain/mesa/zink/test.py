#!/usr/bin/env python3
"""Run pinned production-branch Zink drain/heap CPU fixtures on this build.

Fixtures exercise actual extracted source with controlled Vulkan results; they
do not load a driver or establish GPU completion. All executables are private.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    root, out = args.build_root.resolve(), args.out.resolve()
    if not root.is_relative_to(REPO/'target/apple-m2/native-zink') or 'target' in out.parts:
        parser.error('use dedicated task generated output and new persistent evidence')
    imports = json.loads((HERE/'imports.json').read_text())
    generated = root/'tests'
    (generated/'gl').mkdir(parents=True,exist_ok=True)
    (generated/'native-gl/include').mkdir(parents=True,exist_ok=True)
    record = {'servo_commit':imports['servo_commit'],'hardware_operations':0,'inputs':{},'results':{}}
    for name in ['test_drain.py','test_heaps.py']:
        path = 'dross/toolchain/gl/'+name
        data = subprocess.check_output(['git','show',imports['servo_commit']+':'+path],cwd=REPO)
        destination = generated/'gl'/name
        destination.write_bytes(data)
        record['inputs'][path] = hashlib.sha256(data).hexdigest()
    # The pinned test filename is historical; its contents are this build's
    # actual Honeykrisp backend. Only its hardware-neutral drain code is read.
    for name,target in [('zink-honeykrisp.c','zink-radv.c'),('include/dross_gl.h','include/dross_gl.h')]:
        source = root/'frontend-source'/name
        (generated/'native-gl'/target).write_bytes(source.read_bytes())
        record['inputs']['actual-frontend/'+name] = sha(source)
    out.mkdir(parents=True,exist_ok=False)
    env = dict(os.environ,PYTHONDONTWRITEBYTECODE='1')
    for name in ['test_drain','test_heaps']:
        command = ['python3',str(generated/'gl'/(name+'.py')),
                   '--mesa-source',str(root/'source/mesa-26.1.6')]
        (out/(name+'-command.json')).write_text(json.dumps(command,indent=2)+'\n')
        with (out/(name+'.log')).open('w') as stream:
            result = subprocess.run(command,env=env,stdout=stream,stderr=subprocess.STDOUT)
        record['results'][name] = result.returncode
        print((out/(name+'.log')).read_text(),end='')
    record['passed'] = all(code==0 for code in record['results'].values())
    (out/'result.json').write_text(json.dumps(record,indent=2)+'\n')
    raise SystemExit(0 if record['passed'] else 1)


if __name__ == '__main__':
    main()
