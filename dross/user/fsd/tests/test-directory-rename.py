#!/usr/bin/env python3
"""Move a populated directory between parents, then independently check ext4."""
import argparse
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
FSD = HERE.parent
DROSS = HERE.parents[2]
sys.path.insert(0,str(DROSS/'toolchain'))
from evidence import snapshot

p = argparse.ArgumentParser()
p.add_argument('--out',required=True,type=Path)
a = p.parse_args()
a.out = a.out.resolve()
if a.out.exists() and any(a.out.iterdir()): raise SystemExit('Use a new evidence directory')
a.out.mkdir(parents=True,exist_ok=True)
build = DROSS/'target/fsd-directory-rename'
build.mkdir(parents=True,exist_ok=True)
binary = build/'adapter-test'
sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin')
if not sbin.is_dir(): sbin = Path('/usr/sbin')
sources = [f for f in sorted((FSD/'vendor/lwext4/src').glob('*.c')) if f.name not in ('ext4_mkfs.c','ext4_mbr.c','ext4.c')]
command = ['cc','-O2','-std=gnu11','-DCONFIG_USE_DEFAULT_CFG=1','-DCONFIG_HAVE_OWN_ERRNO=1','-DCONFIG_DEBUG_PRINTF=0','-DCONFIG_DEBUG_ASSERT=0','-DCONFIG_BLOCK_DEV_CACHE_SIZE=8192','-DCONFIG_MAX_TRUNCATE_SIZE=1048576','-I'+str(FSD/'vendor/lwext4/include'),*sources,FSD/'c/adapter.c',HERE/'adapter-test.c','-o',binary]
command = list(map(str,command))
with (a.out/'build.log').open('w') as f: subprocess.run(command,stdout=f,stderr=subprocess.STDOUT,check=True)
record = snapshot(DROSS,a.out,binary,command,paths=['user/fsd'])
record['compiler'] = subprocess.check_output(['cc','--version'],text=True)
record['cases'] = {}
for name in ['linear','indexed']:
    image = a.out/f'{name}.img'
    flags = '^orphan_file,^metadata_csum_seed'+(',^dir_index' if name == 'linear' else '')
    commands = [[sbin/'mkfs.ext4','-q','-F','-b','4096','-O',flags,image,'64M'],[binary,image,'directory-rename'],[sbin/'e2fsck','-fn',image]]
    codes = []
    for phase,command in zip(['mkfs','move','fsck'],commands):
        with (a.out/f'{name}-{phase}.log').open('w') as f:
            codes.append(subprocess.run(list(map(str,command)),stdout=f,stderr=subprocess.STDOUT).returncode)
    record['cases'][name] = dict(commands=[list(map(str,c)) for c in commands],returncodes=codes)
record['passed'] = all(c['returncodes'] == [0,0,0] for c in record['cases'].values())
(a.out/'run.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(dict(passed=record['passed'],cases=record['cases']),indent=2))
raise SystemExit(0 if record['passed'] else 1)
