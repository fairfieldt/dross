#!/usr/bin/env python3
"""Build a RAM-only CPU desktop with the scripted typing diagnostic as its client.

Run the printed board command only inside a granted Five gpuq lease and
unmatched-board lock. No disk modules or Linux root are included.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--out',type=Path,required=True,help='task-owned disposable build directory')
p.add_argument('--evidence',type=Path,required=True)
a=p.parse_args()
a.out=a.out.resolve();a.evidence=a.evidence.resolve()
a.out.mkdir(parents=True,exist_ok=True);a.evidence.mkdir(parents=True,exist_ok=True)
if any(a.evidence.iterdir()): p.error('choose an empty evidence directory; existing logs are preserved')
env=os.environ.copy()
env['CARGO_TARGET_DIR']=str(a.out)
if sys.platform=='darwin':
    llvm=subprocess.check_output(['brew','--prefix','llvm'],text=True).strip()
    env['CC_riscv64gc_unknown_none_elf']=llvm+'/bin/clang'
    env['AR_riscv64gc_unknown_none_elf']=llvm+'/bin/llvm-ar'
native=a.out/'riscv64gc-unknown-none-elf/release'
commands=[]
def run(cmd):
    if cmd[:2] == ['cargo', 'build']: cmd += ['--config', 'profile.release.debug=0']
    commands.append(cmd)
    with (a.evidence/f'build-{len(commands)}.log').open('w') as log:
        subprocess.run(cmd,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
run(['cargo','build','--release','--manifest-path','desktop/Cargo.toml','--target','riscv64gc-unknown-none-elf','-p','oscar-typing-cost','--features','native','--bin','oscar-typing-cost','-p','oscar-desktop-native','--features','oscar-desktop-native/native','--bin','oscar-typing-windowd'])
for binary in ['oscar-typing-windowd','oscar-typing-cost']:
    run([sys.executable,'rv64/module.py',str(native/binary),str(a.out/(binary+'.elf'))])
env.update(DROSS_RV_WINDOWD=str(a.out/'oscar-typing-windowd.elf'),DROSS_RV_TRASH=str(a.out/'oscar-typing-cost.elf'),DROSS_RV_FONT_SANS=str(ROOT/'desktop/fonts/NotoSans-Regular.ttf'),DROSS_RV_FONT_MONO=str(ROOT/'desktop/fonts/NotoSansMono-Regular.ttf'))
run(['cargo','build','--release','--target','riscv64gc-unknown-none-elf','-p','rv-desktop','--bin','rv-desktop'])
module=a.out/'rv-desktop.elf'
run([sys.executable,'rv64/module.py',str(native/'rv-desktop'),str(module)])
env['DROSS_RV_INIT']=str(module)
run(['cargo','build','--release','--target','riscv64gc-unknown-none-elf','-p','dross'])
image=a.out/'typing.Image'
run([sys.executable,'rv64/image.py',str(native/'dross'),str(image)])
manifest={'source':subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),'commands':commands,'environment':{k:v for k,v in env.items() if k.startswith('DROSS_RV_')},'artifacts':{str(f):{'bytes':f.stat().st_size,'sha256':hashlib.sha256(f.read_bytes()).hexdigest()} for f in [image,module,native/'oscar-typing-cost',native/'oscar-typing-windowd']}}
(a.evidence/'build.json').write_text(json.dumps(manifest,indent=2)+'\n')
print(image)
