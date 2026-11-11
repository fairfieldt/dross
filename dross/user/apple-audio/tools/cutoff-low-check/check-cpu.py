#!/usr/bin/env python3
"""Qualify only the already-low client over the reviewed kernel's QEMU RAM mode."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

HERE=Path(__file__).resolve().parent

def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def main():
    ap=argparse.ArgumentParser(description=__doc__)
    for key in ['repo','work','evidence','integration-handoff']:
        ap.add_argument('--'+key,type=Path,required=True)
    a=ap.parse_args();repo,work,out=a.repo.resolve(),a.work.resolve(),a.evidence.resolve()
    if not HERE.is_relative_to(repo):ap.error('checker source must be in this checkout')
    if work.exists()or not work.is_relative_to(repo/'target'):ap.error('--work must be NEW below this checkout target/')
    if out.exists()or'results'not in out.parts or'target'in out.parts:ap.error('--evidence must be NEW persistent results/')
    handoff=json.loads(a.integration_handoff.read_text())
    for item in handoff['qualified_sources']:
        if sha(repo/item['path'])!=item['after_sha256']:ap.error('reviewed integration changed: '+item['path'])
    # Capture actual production build inputs. Kernel/ABI/runtime are read only;
    # all generated artifacts use this task's separate target directory.
    inputs={}
    for group in ['kernel','abi','bootinfo','acpi','acpi-runtime','pmm','user/rt','user/init','user/deck-power']:
        for p in(repo/'dross'/group).rglob('*'):
            if p.is_file()and not any(s in {'target','__pycache__','.git'}for s in p.relative_to(repo).parts):inputs[str(p)]=sha(p)
    for rel in ['dross/Cargo.toml','dross/Cargo.lock','dross/.cargo/config.toml','dross/user/user.ld','dross/rv64/module.py','dross/rv64/pack.py','dross/aarch64/image.py']:
        inputs[str(repo/rel)]=sha(repo/rel)
    own=[HERE/'native/Cargo.toml',HERE/'native/build.rs',HERE/'native/src/main.rs',Path(__file__)]
    for p in own:inputs[str(p)]=sha(p)
    work.mkdir(parents=True);out.mkdir(parents=True)
    project=work/'client/dross/user/apple-audio/tools/cutoff-low-check/native'
    shutil.copytree(HERE/'native',project)
    # Same relative paths as the proposed Git source; borrowed dependencies are
    # exact reviewed files in this checkout, never another checkout's target.
    (work/'client/dross/user/rt').symlink_to(repo/'dross/user/rt',target_is_directory=True)
    (work/'client/dross/abi').symlink_to(repo/'dross/abi',target_is_directory=True)
    (work/'client/dross/user/user.ld').symlink_to(repo/'dross/user/user.ld')
    env=dict(os.environ,RUSTFLAGS='-C link-arg=-zmax-page-size=4096')
    commands=[];passed=False;checks={};started=time.monotonic()
    def run(name,cmd,extra=None,timeout=60):
        command=list(map(str,cmd));start=time.monotonic();build_env=dict(env,**(extra or{}))
        with(out/(name+'.log')).open('w')as log:
            result=subprocess.run(command,cwd=repo/'dross',env=build_env,stdout=log,stderr=subprocess.STDOUT,timeout=timeout)
        commands.append({'name':name,'argv':command,'cwd':str(repo/'dross'),'RUSTFLAGS':build_env['RUSTFLAGS'],'DROSS_A64_INIT':build_env.get('DROSS_A64_INIT'),'status':result.returncode,'elapsed_seconds':time.monotonic()-start})
        if result.returncode:raise RuntimeError(name+' failed; see log')
    try:
        run('client-lock',['cargo','generate-lockfile','--offline','--manifest-path',project/'Cargo.toml'])
        run('build-init',['cargo','build','--offline','--locked','--release','-p','init','--target','aarch64-unknown-none','--target-dir',work/'cargo'])
        run('build-client',['cargo','build','--offline','--locked','--release','--manifest-path',project/'Cargo.toml','--target','aarch64-unknown-none','--target-dir',work/'cargo'])
        init=work/'init';client=work/'apple-audio-cutoff-low-check'
        run('compact-init',[sys.executable,repo/'dross/rv64/module.py',work/'cargo/aarch64-unknown-none/release/init',init])
        run('compact-client',[sys.executable,repo/'dross/rv64/module.py',work/'cargo/aarch64-unknown-none/release/apple-audio-cutoff-low-check',client])
        run('build-ram-kernel',['cargo','build','--offline','--locked','--release','-p','dross','--features','audio-cutoff-fixture','--target','aarch64-unknown-none-softfloat','--target-dir',work/'cargo'],{'DROSS_A64_INIT':str(init)})
        image=work/'kernel.Image'
        run('kernel-image',[sys.executable,repo/'dross/aarch64/image.py',work/'cargo/aarch64-unknown-none-softfloat/release/dross',image])
        conf=work/'init.conf';conf.write_text('native-check apple-audio-cutoff-low-check 0 @hardware/audio-cutoff-fixture=descriptor %cpu=0\nreboot\n')
        bundle=work/'modules.bundle'
        run('pack',[sys.executable,repo/'dross/rv64/pack.py',bundle,'init='+str(init),'apple-audio-cutoff-low-check='+str(client),'init.conf='+str(conf)])
        run('serial',['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','4','-m','512M','-kernel',image,'-initrd',bundle,'-nographic','-monitor','none','-no-reboot','-nic','none'],timeout=45)
        text=(out/'serial.log').read_text()
        checks={'low_sequence_pass':'AP88 LOW CHECK PASS: latch readback only; no speaker-mute or250ms proof'in text,
                'normal_exit':'apple-audio-cutoff-low-check exited with Ok(0)'in text,
                'clean_shutdown':'aarch64: shutdown (success)'in text,
                'no_high_fixture_called':not any(x in text for x in ['actual capability/close/death wrappers','remote actual HANDLE_CLOSE during RAM high']),
                'no_panic':not any(x in text for x in ['panicked at','panic on cpu','shutdown (failure)'])}
        passed=all(checks.values())
        if not passed:raise RuntimeError('low-only CPU acceptance failed; see serial.log')
    finally:
        changed=[p for p,s in inputs.items()if sha(Path(p))!=s]
        artifacts={str(p.relative_to(work)):{'sha256':sha(p),'bytes':p.stat().st_size}for p in work.glob('*')if p.is_file()}
        record={'passed':passed and not changed,'scope':'Actual4CPU A64 QEMU: standalone client only typed claim/epoch/query/fixed100ms already-low arm/expiry/close and readback receipts. RAM mode only; no high operation, codec/PCM/DMA/MMIO, native latency, physical speaker mute or250ms admission.','integration_handoff_sha256':sha(a.integration_handoff),'source_hashes':inputs,'source_changes':changed,'commands':commands,'checks':checks,'artifacts':artifacts,'client_lock':{'path':str(project/'Cargo.lock'),'sha256':sha(project/'Cargo.lock')}if(project/'Cargo.lock').exists()else None,'elapsed_seconds':time.monotonic()-started,'cleanup':'Task owns generated work; remove it after the last build/review consumer, preserve all primary logs.'}
        (out/'acceptance.json').write_text(json.dumps(record,indent=2)+'\n')
    assert passed and not changed
    print('PASS standalone low-only typed client; RAM only')
if __name__=='__main__':main()
