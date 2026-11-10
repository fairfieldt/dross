#!/usr/bin/env python3
"""Build the scripted typing boot's GL modules using a verified Mesa SDK.

Requires measure-typing.py's image and supervisor in --out. No disk modules,
launcher, credentials or other applications are packaged. Mesa/loader are inputs.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from pack import pack

ROOT=Path(__file__).resolve().parents[1]
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--out',type=Path,required=True)
p.add_argument('--evidence',type=Path,required=True)
p.add_argument('--mesa',type=Path,required=True)
p.add_argument('--loader',type=Path,required=True)
a=p.parse_args()
a.out=a.out.resolve();a.mesa=a.mesa.resolve();a.loader=a.loader.resolve();a.evidence=a.evidence.resolve()
a.evidence.mkdir(parents=True,exist_ok=True)
if any(a.evidence.iterdir()): p.error('choose an empty evidence directory; existing logs are preserved')
work=a.out/'gl';tools=work/'tools';tools.mkdir(parents=True,exist_ok=True)
cc=tools/'cc'
cc.write_text('''#!/bin/sh
for a in "$@"; do
    shift
    case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec zig cc -target riscv64-linux-musl "$@"
''');cc.chmod(0o755)
ar=tools/'ar';ar.write_text('#!/bin/sh\nexec zig ar "$@"\n');ar.chmod(0o755)
env=os.environ.copy();env['CARGO_TARGET_DIR']=str(a.out)
env.update(CC_riscv64gc_unknown_linux_musl=str(cc),AR_riscv64gc_unknown_linux_musl=str(ar))
llvm=subprocess.check_output(['brew','--prefix','llvm'],text=True).strip() if sys.platform=='darwin' else '/usr'
env.update(CC_riscv64gc_unknown_none_elf=llvm+'/bin/clang',AR_riscv64gc_unknown_none_elf=llvm+'/bin/llvm-ar')
commands=[]
def run(cmd,cwd=ROOT,extra=None):
    commands.append(dict(command=cmd,cwd=str(cwd)))
    with (a.evidence/f'build-{len(commands)}.log').open('w') as log:
        subprocess.run(cmd,cwd=cwd,env=dict(env,**(extra or {})),stdout=log,stderr=subprocess.STDOUT,check=True)
run(['cargo','build','--locked','--release','--target','riscv64gc-unknown-none-elf','--config','profile.release.debug=0','-p','dross-unixd'])
run(['cargo','build','--locked','--release','--target','riscv64gc-unknown-linux-musl','--config','profile.release.debug=0','-p','gpud','--bin','gpud'],ROOT.parent/'driver',dict(CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=+crt-static -C link-self-contained=yes'))
run(['bash','client/build.sh',str(work/'client')],ROOT.parent/'driver',dict(CC='zig cc -target riscv64-linux-musl'))
run(['cargo','build','--locked','--release','--manifest-path','desktop/Cargo.toml','--target','riscv64gc-unknown-linux-musl','--config','profile.release.debug=0','-p','oscar-windowd-gl'])
lib=a.out/'riscv64gc-unknown-linux-musl/release'
sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip())
windowd=work/'oscar-windowd-gl'
run(['zig','cc','-target','riscv64-linux-musl','-O2','-s','desktop/windowd-gl/main.c',str(lib/'liboscar_windowd_gl.a'),str(sysroot/'lib/rustlib/riscv64gc-unknown-linux-musl/lib/self-contained/libunwind.a'),'-L'+str(a.mesa/'usr/lib'),'-lEGL','-lGLESv2','-ldl','-o',str(windowd)])
root=work/'root';(root/'usr/lib').mkdir(parents=True,exist_ok=True);(root/'lib').mkdir(exist_ok=True)
inputs=[]
for name in ['libgallium-25.1.9.so','libEGL.so.1','libGLESv2.so.2','libdrm.so.2','libz.so.1','libgbm.so.1']:
    src=a.mesa/'usr/lib'/name;shutil.copyfile(src,root/'usr/lib'/name);inputs.append(src)
shutil.copyfile(work/'client/libgpud_drm.so',root/'usr/lib/libgpud_drm.so')
shutil.copyfile(a.loader,root/'lib/ld-musl-riscv64.so.1');inputs.append(a.loader)
rootfs=work/'rootfs.tar'
with tarfile.open(rootfs,'w',format=tarfile.USTAR_FORMAT) as tar:
    for f in sorted(root.rglob('*')):tar.add(f,arcname=f.relative_to(root),recursive=False)
unixd=work/'unixd.elf'
run([sys.executable,'rv64/module.py',str(a.out/'riscv64gc-unknown-none-elf/release/unixd'),str(unixd)])
modules=[('init',a.out/'rv-desktop.elf'),('unixd',unixd),('gpud',lib/'gpud'),('rootfs.tar',rootfs),('oscar-windowd-gl',windowd)]
bundle=work/'bundle';pack(bundle,modules,include_entropy=False)
def artifact(path):return dict(bytes=path.stat().st_size,sha256=hashlib.sha256(path.read_bytes()).hexdigest())
(a.evidence/'build.json').write_text(json.dumps(dict(source=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip(),commands=commands,inputs={str(f):artifact(f) for f in inputs},modules={n:artifact(f) for n,f in modules},bundle=artifact(bundle)),indent=2)+'\n')
print(bundle)
