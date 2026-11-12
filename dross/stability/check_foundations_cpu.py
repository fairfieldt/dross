#!/usr/bin/env python3
"""Actual A64 init/root-loader and Notepad/fsd CPU checks, with private RAM storage.

No host device, physical disk, USB, network or hardware service is attached.
The identity services deliberately substitute a fixture ELF for hardware owners.
"""
import argparse
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import platform
import selectors
import subprocess
import sys
import tarfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT/'dross/rv64'), str(ROOT/'dross/aarch64/apple')]
from module import compact
from pack import encode
from root_modules import relocate, APPLE_SERVICES
from notepad_cohort import summarize


def sha(data):
    return hashlib.sha256(data).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--work', type=Path, required=True)
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--expected-branch', required=True)
    args = p.parse_args()
    def guard():
        if Path.cwd().resolve() != ROOT or subprocess.check_output(['git','branch','--show-current'], text=True).strip() != args.expected_branch:
            raise ValueError('cwd/branch assertion failed')
    guard()
    work = args.work.resolve()
    if not work.is_relative_to(ROOT/'target') or work.exists():
        raise ValueError('work must be new and inside this checkout target')
    evidence = args.evidence.resolve()
    if evidence.exists():
        raise ValueError('new evidence directory required')
    work.mkdir(parents=True)
    evidence.mkdir(parents=True)
    commands = []
    def run(label, cmd, cwd=ROOT/'dross', extra=None):
        guard()
        env = dict(os.environ, CARGO_TARGET_DIR=str(ROOT/'target/main-foundations/cargo'))
        env.update(extra or {})
        commands.append({'label':label,'argv':list(map(str,cmd)),'cwd':str(cwd),'extra_env':extra or {}})
        (evidence/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
        with (evidence/(label+'.log')).open('wb') as log:
            subprocess.run(list(map(str,cmd)),cwd=cwd,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
    crate = work/'fixture'
    (crate/'src').mkdir(parents=True)
    (crate/'src/main.rs').write_bytes((ROOT/'dross/stability/fixtures/foundations_cpu.rs').read_bytes())
    (crate/'Cargo.toml').write_text(f'''[workspace]
[package]
name = "foundations-cpu"
version = "0.1.0"
edition = "2024"
[dependencies]
dross-rt = {{path = "{ROOT}/dross/user/rt"}}
dross-abi = {{path = "{ROOT}/dross/abi"}}
sha2 = {{version = "0.10", default-features = false}}
[profile.release]
panic = "abort"
''')
    (crate/'build.rs').write_text('fn main() { println!("cargo:rustc-link-arg=-T'+str(ROOT/'dross/user/user.ld')+'"); }\n')
    run('fixture-build',['cargo','build','--manifest-path',crate/'Cargo.toml','--release','--target','aarch64-unknown-none'])
    cargo = ROOT/'target/main-foundations/cargo/aarch64-unknown-none/release'
    desktop = ROOT/'target/main-foundations/desktop/aarch64-unknown-none/release'
    modules = {name:compact((cargo/name).read_bytes()) for name in ('init','unixd','fsd','foundations-cpu')}
    modules['oscar-notepadcheck'] = compact((desktop/'oscar-notepadcheck').read_bytes())
    (work/'init.elf').write_bytes(modules['init'])
    run('kernel-build',['cargo','build','--release','--target','aarch64-unknown-none-softfloat','-p','dross'],extra={'DROSS_A64_INIT':str(work/'init.elf'),'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'})
    run('kernel-image',[sys.executable,'-B','aarch64/image.py',ROOT/'target/main-foundations/cargo/aarch64-unknown-none-softfloat/release/dross',work/'kernel.Image'])
    seed = work/'seed';(seed/'home').mkdir(parents=True)
    with (work/'data.ext4').open('wb') as file:
        file.truncate(32*1024*1024)
    run('ext4-create',['mke2fs','-q','-F','-t','ext4','-b','4096','-O','^metadata_csum,^64bit','-d',seed,work/'data.ext4'])
    manifest = {'source':subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),
                'dirty':bool(subprocess.check_output(['git','status','--porcelain'],text=True).strip()),
                'modules':{name:{'sha256':sha(data),'bytes':len(data)} for name,data in modules.items()},
                'kernel_image_sha256':sha((work/'kernel.Image').read_bytes()), 'results':[],
                'scope':'Actual init, unixd root loader, fsd and Notepad UI on synthetic-input A64 CPU guests. Generated ext4 copied into private RAM. No physical persistence, input, window, Apple firmware or device executor qualification.'}
    def guest(label, cpus, content, required, app=False):
        guard()
        content = dict(content, **{'entropy.seed':os.urandom(32),'boot-epoch':str(int(time.time())).encode()})
        bundle = work/(label+'.bundle');bundle.write_bytes(encode(content.items()))
        accel = 'hvf' if platform.system() == 'Darwin' else 'kvm'
        command = ['qemu-system-aarch64','-machine','virt,gic-version=3','-accel',accel,'-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(work/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
        commands.append({'label':label,'argv':command,'cwd':str(ROOT)})
        (evidence/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
        started = time.monotonic()
        output = bytearray()
        with (evidence/(label+'.log')).open('wb') as log, subprocess.Popen(command,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child:
            sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ)
            try:
                while True:
                    if time.monotonic()-started > 180:
                        raise RuntimeError('CPU guest timed out: '+label)
                    if not sel.select(.1):
                        continue
                    chunk=os.read(child.stdout.fileno(),65536)
                    if not chunk:break
                    output.extend(chunk);log.write(chunk);log.flush()
                status=child.wait(timeout=2)
            finally:
                if child.poll() is None:child.kill();child.wait()
                sel.close()
        text=output.decode(errors='replace').replace('\r','')
        missing=[word for word in required if word not in text]
        if status or missing or any(word in text for word in ('panic on cpu','panicked at','shutdown (failure)')):
            raise RuntimeError(f'{label}: status={status}, missing={missing}; see saved log')
        row={'name':label,'cpus':cpus,'elapsed_host_seconds':time.monotonic()-started,'bundle_sha256':sha(bundle.read_bytes()),'configuration_sha256':sha(content['init.conf']),'status':status}
        if app:row['notepad']=summarize(text)
        manifest['results'].append(row)
        (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
        print(label+' PASS',flush=True)
    for cpus in (1,4):
        nonce=uuid.uuid4().hex
        config=f'''check-timeout 120000
channel block
channel ramready
channel fsready
channel files
native foundations-cpu @module/data.ext4=image @block=block @ramready=ready %mode=ram-block %fixture=foundations-cpu
require ramready 5000 7265616479
native fsd @block=block @files=files @fsready=ready %writable=1 %files-root=/home %epoch=$boot-epoch
require fsready 5000 7265616479
native-check oscar-notepadcheck 0 @files=files @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf %fixture=generated-vm %run-id={nonce}
reboot
'''
        content={name:modules[name] for name in ('init','fsd','foundations-cpu','oscar-notepadcheck')}
        content.update({'init.conf':config.encode(),'data.ext4':(work/'data.ext4').read_bytes(),'NotoSans-Regular.ttf':(ROOT/'dross/desktop/fonts/NotoSans-Regular.ttf').read_bytes()})
        guest('notepad-'+str(cpus),cpus,content,['model app save/open/readback PASS','aarch64: shutdown (success)'],app=True)
        root=io.BytesIO()
        with tarfile.open(fileobj=root,mode='w',format=tarfile.USTAR_FORMAT):pass
        content={'init':modules['init'],'unixd':modules['unixd'],'rootfs.tar':root.getvalue()}
        content.update({name:modules['foundations-cpu'] for name in APPLE_SERVICES})
        config='check-timeout 120000\n'+'\n'.join(f'native-check {name} 0 @module/{name}=copy %mode=identity %fixture=foundations-cpu %expected={name} %copy-bytes={len(modules["foundations-cpu"])} %copy-sha256={sha(modules["foundations-cpu"])}' for name in APPLE_SERVICES)+'\nreboot\n'
        content,config=relocate(content,config);content['init.conf']=config.encode()
        guest('root-identity-'+str(cpus),cpus,content,[f'foundation identity: {name} root image and grant SHA256 PASS' for name in APPLE_SERVICES]+['aarch64: shutdown (success)'])
    print(evidence/'manifest.json')


if __name__ == '__main__':
    main()
