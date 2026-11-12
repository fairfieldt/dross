#!/usr/bin/env python3
"""Production init/fsd/Files boot-state CPU checks on fresh private RAM ext4.

No disk device, Apple firmware, hardware owner, host network or physical persistence.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import selectors
import subprocess
import sys
import time

ROOT=Path(__file__).resolve().parents[2]
sys.path[:0]=[str(ROOT/'dross/rv64')]
from pack import encode
from module import compact
UUID='5427c868-97ce-40d8-8ada-0cab94b35735'


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True)
    p.add_argument('--expected-branch',required=True);args=p.parse_args()
    def guard():
        assert Path.cwd()==ROOT
        assert subprocess.check_output(['git','-C',ROOT,'branch','--show-current'],text=True).strip()==args.expected_branch
    guard();work=args.work.resolve();evidence=args.evidence.resolve()
    if not work.is_relative_to(ROOT/'target') or work.exists() or evidence.exists():raise ValueError('new owned work/evidence required')
    work.mkdir(parents=True);evidence.mkdir(parents=True)
    cargo=ROOT/'target/independent-cargo';env=dict(os.environ,CARGO_TARGET_DIR=str(cargo),PYTHONDONTWRITEBYTECODE='1')
    commands=[]
    def run(label,command,cwd=ROOT/'dross',extra=None):
        guard();command=list(map(str,command));commands.append(dict(label=label,argv=command,cwd=str(cwd),extra=extra))
        (evidence/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
        with (evidence/(label+'.log')).open('wb') as log:subprocess.run(command,cwd=cwd,env=dict(env,**(extra or {})),stdout=log,stderr=subprocess.STDOUT,check=True)
    fixture=work/'fixture';(fixture/'src').mkdir(parents=True)
    (fixture/'src/main.rs').write_bytes((ROOT/'dross/stability/fixtures/foundations_cpu.rs').read_bytes())
    (fixture/'Cargo.toml').write_text(f'''[workspace]
[package]
name="independent-cpu"
version="0.1.0"
edition="2024"
[dependencies]
dross-rt={{path="{ROOT}/dross/user/rt"}}
dross-abi={{path="{ROOT}/dross/abi"}}
sha2={{version="0.10",default-features=false}}
[profile.release]
panic="abort"
''')
    (fixture/'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg=-T'+str(ROOT/'dross/user/user.ld')+'");}\n')
    run('fixture',['cargo','build','--manifest-path',fixture/'Cargo.toml','--release','--target','aarch64-unknown-none'])
    native=cargo/'aarch64-unknown-none/release'
    modules={name:compact((native/name).read_bytes()) for name in ('init','unixd','fsd','serviced','apple-boot-state','independent-cpu')}
    (work/'init.elf').write_bytes(modules['init'])
    run('kernel',['cargo','build','--locked','--release','--target','aarch64-unknown-none-softfloat','-p','dross'],extra={'DROSS_A64_INIT':str(work/'init.elf'),'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'})
    run('image',[sys.executable,'-B','aarch64/image.py',cargo/'aarch64-unknown-none-softfloat/release/dross',work/'kernel.Image'])
    seed=work/'seed';(seed/'home').mkdir(parents=True)
    with (work/'data.ext4').open('wb') as f:f.truncate(32<<20)
    run('ext4',['mke2fs','-q','-F','-t','ext4','-b','4096','-U',UUID,'-O','^metadata_csum,^64bit','-d',seed,work/'data.ext4'])
    records=[]
    for cpus in (1,4):
        for mismatch in (False,True,None,'bootstrap'):
            label=f'files-{cpus}-'+('bootstrap' if mismatch=='bootstrap' else 'root-assets' if mismatch is None else 'wrong-uuid' if mismatch else 'state')
            config='''check-timeout 30000
channel block
channel ramready
channel fsready
channel files
native independent-cpu @module/data.ext4=image @block=block @ramready=ready %mode=ram-block %fixture=foundations-cpu
require ramready 5000 7265616479
'''
            expected='00000000-0000-0000-0000-000000000001' if mismatch else UUID
            config+=f'{"native-check" if mismatch else "native"} fsd {"1 " if mismatch else ""}@block=block @files=files @fsready=ready %writable=1 %files-root=/home %uuid={expected} %epoch=$boot-epoch\n'
            if not mismatch:config+='require fsready 5000 7265616479\nnative-check independent-cpu 0 @files=files %mode=boot-state %fixture=foundations-cpu\n'
            config+='reboot\n'
            # Deliberately stale packaging epoch; the synthetic per-boot FDT must override it.
            content=dict(modules,**{'init.conf':config.encode(),'data.ext4':(work/'data.ext4').read_bytes(),'boot-epoch':b'1'})
            if mismatch is None:
                content={'init':modules['init'],'unixd':modules['unixd'],'rootfs.tar':(ROOT/'dross/target/independent-inputs/rootfs.tar').read_bytes(),'boot-epoch':b'1','init.conf':b'check-timeout 30000\ncheck /bin/busybox 0 uname -m\ncheck /bin/busybox 0 echo independent-root-assets-PASS\nreboot\n'}
            if mismatch=='bootstrap':
                views=''.join(f'channel view{i}\n' for i in range(5))
                broker='broker @fsadmin=admin/files '+' '.join(f'@view{i}=view/v{i} %rules/v{i}=files:files' for i in range(5))
                config='check-timeout 30000\nchannel block\nchannel ramready\nchannel fsready\nchannel fsadmin\n'+views+broker+'\n'
                config+='native independent-cpu @module/data.ext4=image @block=block @ramready=ready %mode=ram-block %fixture=foundations-cpu\nrequire ramready 5000 7265616479\n'
                config+=f'native fsd @block=block @fsadmin=services @fsready=ready %writable=1 %files-root=/home %uuid={UUID} %epoch=$boot-epoch\nrequire fsready 5000 7265616479\n'
                config+='native-check apple-boot-state 0 @view0=services\nnative-check independent-cpu 0 @view1=services %mode=bootstrap-observe %phase=before %fixture=foundations-cpu\nnative-check apple-boot-state 0 @view2=services\nnative-check independent-cpu 0 @view3=services %mode=bootstrap-observe %phase=after %fixture=foundations-cpu\nnative-check apple-boot-state 1 @view4=services\nreboot\n'
                content=dict(modules,**{'init.conf':config.encode(),'data.ext4':(work/'data.ext4').read_bytes(),'boot-epoch':b'1'})
            bundle=work/(label+'.bundle');bundle.write_bytes(encode(content.items()))
            dtb=work/(label+'.dtb')
            common=['qemu-system-aarch64','-accel','hvf' if platform.system()=='Darwin' else 'kvm','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(work/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
            run(label+'-dtb',common+['-machine','virt,gic-version=3,dumpdtb='+str(dtb)],cwd=ROOT)
            run(label+'-epoch',['fdtput','-t','x',dtb,'/chosen','dross,boot-epoch','0','6553f100'])
            entropy=os.urandom(64)
            # Seed bytes stay only in this process and disposable DTB, never in command receipts.
            subprocess.run(['fdtput','-t','bx',dtb,'/chosen','rng-seed',*[f'{b:02x}' for b in entropy]],check=True)
            cmd=common+['-machine','virt,gic-version=3','-dtb',str(dtb)]
            started=time.monotonic();output=bytearray()
            with (evidence/(label+'.log')).open('wb') as log,subprocess.Popen(cmd,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child:
                sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ)
                try:
                    while True:
                        if time.monotonic()-started>90:raise RuntimeError('guest timeout '+label)
                        if not sel.select(.1):continue
                        chunk=os.read(child.stdout.fileno(),65536)
                        if not chunk:break
                        output.extend(chunk);log.write(chunk);log.flush()
                    status=child.wait(timeout=2)
                finally:
                    if child.poll() is None:child.kill();child.wait()
                    sel.close()
            text=output.decode(errors='replace')
            required=['boot state: actual broker/bootstrap before PASS','boot state: actual broker/bootstrap after PASS','shutdown (success)'] if mismatch=='bootstrap' else ['aarch64','independent-root-assets-PASS','shutdown (success)'] if mismatch is None else ['filesystem UUID mismatch'] if mismatch else ['boot state: production Files reopen identity/settings, permissions, stale pending, readonly and corruption PASS','boot: UTC epoch 1700000000 from loader']
            if status or any(s not in text for s in required) or 'shutdown (failure)' in text or 'panic on cpu' in text:raise RuntimeError('guest failed '+label)
            records.append(dict(name=label,cpus=cpus,status=status,entropy_sha256=hashlib.sha256(entropy).hexdigest(),bundle_sha256=hashlib.sha256(bundle.read_bytes()).hexdigest()))
            print(label+' PASS',flush=True)
    (evidence/'manifest.json').write_text(json.dumps(dict(source=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),dirty=bool(subprocess.check_output(['git','status','--porcelain'],text=True)),results=records,scope='Production init/fsd/Files on private RAM ext4 with synthetic per-boot FDT UTC and fresh seed. No physical persistence or SMC execution.'),indent=2)+'\n')

if __name__=='__main__':main()
