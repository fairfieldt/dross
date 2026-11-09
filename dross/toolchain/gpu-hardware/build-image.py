#!/usr/bin/env python3
"""Build an isolated finite Mac native-gpud image. Never installs or boots it."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile

HERE=Path(__file__).resolve().parent
ROOT=HERE.parents[1]
sys.path.insert(0,str(ROOT/'deck'))
from build import package

def digest(data):return hashlib.sha256(data).hexdigest()
def bundle(data):
    at=0
    while True:
        at=data.find(b'DROSSBND',at)
        if at<0:raise ValueError('no complete retained runtime bundle')
        pos=at+8;files={}
        try:
            while True:
                n=struct.unpack_from('<H',data,pos)[0];pos+=2
                if not n:break
                if n>31:raise ValueError('name')
                name=data[pos:pos+n].decode();pos+=n
                size=struct.unpack_from('<Q',data,pos)[0];pos+=8
                if size>len(data)-pos or name in files:raise ValueError('length or duplicate')
                files[name]=data[pos:pos+size];pos+=size
            if {'dross.elf','init','pcid','unixd','rootfs.tar','ethd','unix-netd'} <= files.keys():return files
        except (ValueError,UnicodeError,struct.error):pass
        at+=8

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out',type=Path,required=True)
    p.add_argument('--source-sha',required=True)
    p.add_argument('--runtime-image',type=Path,required=True)
    p.add_argument('--runtime-sha256',required=True)
    p.add_argument('--firmware',type=Path,required=True)
    p.add_argument('--cpu-control',action='store_true')
    p.add_argument('--mesa-frame',action='store_true')
    a=p.parse_args();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True,mode=0o700);out.chmod(0o700)
    data=a.runtime_image.read_bytes()
    if digest(data)!=a.runtime_sha256:raise ValueError('retained runtime hash mismatch')
    retained=bundle(data)
    env=dict(os.environ,DROSS_BUILD_SHA=a.source_sha,CARGO_BUILD_JOBS='4')
    def run(cmd,cwd=ROOT):subprocess.run([str(x) for x in cmd],cwd=cwd,env=env,check=True)
    for manifest,extra in [(ROOT.parent/'driver/gpud/Cargo.toml',['--bin','gpud']),(HERE/'Cargo.toml',[])]:
        run([sys.executable,ROOT/'toolchain/build.py',manifest,*extra])
    if a.mesa_frame:
        run([sys.executable,ROOT/'toolchain/build.py',ROOT/'toolchain/c-runtime/Cargo.toml'])
        run([sys.executable,ROOT/'toolchain/build.py',ROOT/'toolchain/mesa-frame/Cargo.toml','--bin','dross-mesa-frame'])
    target=ROOT/'target/native-gpud-hardware/cargo'
    run(['cargo','build','--release','--target','x86_64-unknown-none','--target-dir',target,'--features','unix','-p','dross','-p','init','-p','pcid','-p','dross-unixd'])
    bins=target/'x86_64-unknown-none/release'
    files={name:(bins/name).read_bytes() for name in ['init','pcid','unixd']}
    files['dross.elf']=(bins/'dross').read_bytes()
    files.update({name:retained[name] for name in ['ethd','unix-netd','busybox']})
    sysroot=Path(subprocess.check_output(['rustc','--print','sysroot'],text=True).strip())
    objcopy=next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    for name,source in [('gpud',ROOT/'toolchain/target/build/x86_64-unknown-dross/release/gpud'),('dross-gpu-hardware',ROOT/'toolchain/target/build/x86_64-unknown-dross/release/dross-gpu-hardware')]:
        dest=out/name;run([objcopy,'--strip-all',source,dest]);files[name]=dest.read_bytes()
    if a.mesa_frame:
        dest=out/'dross-mesa-frame';run([objcopy,'--strip-all',ROOT/'toolchain/target/build/x86_64-unknown-dross/release/dross-mesa-frame',dest]);files['dross-mesa-frame']=dest.read_bytes()
    grants=[]
    if a.mesa_frame:grants += ['@module/dross-mesa-frame=mesa-frame',f'%mesa-frame-size={len(files["dross-mesa-frame"])}']
    for i,path in enumerate(sorted(p for p in a.firmware.rglob('*.bin') if not p.name.startswith('._'))):
        name=str(path.relative_to(a.firmware));module=f'firmware-{i}'
        files[module]=path.read_bytes();grants += [f'@module/{module}=firmware/{name}',f'%firmware-size/{name}={path.stat().st_size}']
    files['VFCT']=(a.firmware/'VFCT').read_bytes();grants.append('@module/VFCT=vfct')
    metadata={'source_sha':a.source_sha,'profile':'native-gpud-hardware','cpu_control':a.cpu_control,'mesa_frame':a.mesa_frame,'runtime_input_sha256':a.runtime_sha256,'native_gpud_sha256':digest(files['gpud']),'native_supervisor_sha256':digest(files['dross-gpu-hardware'])}
    if a.mesa_frame:metadata['native_mesa_sha256']=digest(files['dross-mesa-frame'])
    # Preserve the existing SSH identity; keep only the immutable runtime needed by
    # the controller. It does not host gpud or provide gpud's firmware/runtime.
    root=io.BytesIO()
    with tarfile.open(fileobj=io.BytesIO(retained['rootfs.tar'])) as src,tarfile.open(fileobj=root,mode='w') as dst:
        for item in src:
            name=item.name.lstrip('./')
            if name=='etc/dross-build.json':continue
            if not (name.startswith(('bin/','lib/','etc/','root/.ssh/')) or name in ['bin/busybox','usr/sbin/dropbear','usr/bin/logdump','bin/sh']):continue
            dst.addfile(item,src.extractfile(item) if item.isfile() else None)
        data=(json.dumps(metadata)+'\n').encode();entry=tarfile.TarInfo('etc/dross-build.json');entry.size=len(data);entry.mode=0o644;dst.addfile(entry,io.BytesIO(data))
    files['rootfs.tar']=root.getvalue()
    conf=['channel ethernet','channel netready','netservice network','start ethd serve 0000:0c:00.0 @ethernet=ethernet',
          'native unix-netd @ethernet=ethernet @network=service @netready=ready %ip=192.168.0.252 %prefix=24 %gateway=192.168.0.1',
          'wait netready 15000','start busybox env /usr/sbin/dropbear -F -s -r /etc/dropbear/hostkey -p 192.168.0.252:2222',
          'native dross-gpu-hardware @resource/system=resource/system @module/gpud=gpud '+f'%gpud-size={len(files["gpud"])} '+(' %cpu-control=1 ' if a.cpu_control else '')+' '.join(grants),
          'sleep 86400000']
    files['init.conf']=('\n'.join(conf)+'\n').encode();files['entropy.seed']=os.urandom(32);files['boot.trace']=b'1\n'
    (out/'init.conf').write_bytes(files['init.conf']);(out/'source.json').write_text(json.dumps(metadata,indent=2)+'\n')
    package(files,target,out)
    (out/'DROSS.EFI').chmod(0o600)

if __name__=='__main__':main()
