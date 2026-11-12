#!/usr/bin/env python3
"""CPU-only normal/qualification kernel reset tests from a verified build projection."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import selectors
import subprocess
import time

def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def module(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--build',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);a=p.parse_args()
    repo=Path(__file__).resolve().parents[4];build=a.build.resolve();e=a.evidence.resolve()
    assert build.is_relative_to(repo/'target') and not e.exists() and 'results' in e.parts and 'target' not in e.parts
    receipt=json.loads((build/'qualification.json').read_text());assert receipt['passed'] and not receipt['cpu_fixture']
    source=build/'source'
    for n,h in receipt['sources'].items():assert sha(source/n)==h,n
    e.mkdir(parents=True);work=build/'cpu-only';work.mkdir();crate=work/'caller';(crate/'src').mkdir(parents=True)
    (crate/'src/main.rs').write_bytes((source/'dross/user/powerd/fixtures/kernel_reset_native.rs').read_bytes())
    (crate/'Cargo.toml').write_text(f'''[package]\nname="kernel-reset-cpu-only"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\ndross-rt={{path="{source/'dross/user/rt'}"}}\n[profile.release]\npanic="abort"\ndebug=0\n''')
    (crate/'build.rs').write_text(f'''fn main() {{ println!("cargo:rustc-link-arg=-T{source/'dross/user/user.ld'}"); }}''')
    report={'runner_sha256':sha(Path(__file__)), 'source_commit':receipt['source_commit'],'cpu_only':True,'physical_eligible':False,'hardware_actions':0,'commands':[],'guests':[]}
    def save():(e/'manifest.json').write_text(json.dumps(report,indent=2)+'\n')
    def run(name,cmd,env=None):
        with (e/(name+'.log')).open('w') as out:status=subprocess.run(cmd,cwd=source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT).returncode
        report['commands'].append({'name':name,'command':cmd,'env':env or {},'status':status});save()
        if status:raise RuntimeError(name)
    common=['--offline','--target-dir',str(build/'cargo')]
    run('caller-lock',['cargo','generate-lockfile','--offline','--manifest-path',str(crate/'Cargo.toml')])
    run('caller',['cargo','build',*common,'--locked','--release','--target','aarch64-unknown-none','--manifest-path',str(crate/'Cargo.toml')])
    compact=module('kernel_reset_compact',source/'dross/rv64/module.py').compact;pack=module('kernel_reset_pack',source/'dross/rv64/pack.py').pack
    caller=work/'caller.elf';caller.write_bytes(compact((build/'cargo/aarch64-unknown-none/release/kernel-reset-cpu-only').read_bytes()))
    images={}
    for mode in ['normal','qualification']:
        features=['audit-test']+(['apple-restart-qualification'] if mode=='qualification' else [])
        run('kernel-'+mode,['cargo','build',*common,'--locked','--release','--config','profile.release.debug=0','--target','aarch64-unknown-none-softfloat','-p','dross','--features',','.join(features)],{'DROSS_A64_INIT':str(caller)})
        image=work/(mode+'.Image');run('image-'+mode,['python3',str(source/'dross/aarch64/image.py'),str(build/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)]);images[mode]=image
    # A synthetic J413 root forces the real early loader-identity failure before
    # device resource collection. It grants no Apple MMIO and is never physical.
    dtb=work/'virt.dtb';subprocess.run(['qemu-system-aarch64','-machine','virt,gic-version=3,dumpdtb='+str(dtb),'-cpu','cortex-a72','-smp','4','-m','1G','-display','none'],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    subprocess.run(['fdtput','-ts',str(dtb),'/','compatible','apple,j413','apple,t8112'],check=True)
    for cpus in [1,4]:
        for mode in ['normal','qualification']:
            for case,code in [('reset',b'R'),('exit0',b'0'),('exit1',b'1'),('panic',b'0'),*([('early-identity-failure',b'0')] if mode=='qualification' else [])]:
                casefile=work/'case';casefile.write_bytes(code);bundle=work/(case+'.bundle');pack(bundle,[('init',caller),('case',casefile)],include_entropy=False)
                cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(images[mode]),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
                if case=='panic':cmd+=['-append','dross.overflow-test=qualification-panic']
                if case=='early-identity-failure':cmd+=['-dtb',str(dtb)]
                output=bytearray();started=time.monotonic();log=e/f'{mode}-{case}-{cpus}.log';held=False
                with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child,log.open('wb') as out:
                    selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ);seen=None
                    try:
                        while time.monotonic()-started<8:
                            if selector.select(.05):
                                data=os.read(child.stdout.fileno(),65536)
                                if data:output.extend(data);out.write(data);out.flush()
                            if child.poll() is not None:break
                            if b'inhibited; retained' in output:
                                if seen is None:seen=time.monotonic()
                                if time.monotonic()-seen>=.5:held=True;break
                    finally:
                        exited_without_host=child.poll() is not None
                        if child.poll() is None:child.terminate()
                        try:status=child.wait(timeout=3)
                        except subprocess.TimeoutExpired:child.kill();status=child.wait()
                        selector.close()
                text=output.decode(errors='replace');checks={'expected_lifetime':exited_without_host and status==0 if mode=='normal' else held and not exited_without_host and status in [0,-15],'panic_path':('panic on cpu' in text)==(case in ['panic','early-identity-failure'])}
                checks['normal_identity']=('DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1' in text)==(mode=='normal')
                if mode=='qualification':checks.update(identity='DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED' in text,no_watchdog_fallback='platform watchdog reset fallback' not in text)
                if case=='early-identity-failure':checks['early_before_init']='kernel reset CPU fixture: caller ready' not in text and 'loader/platform identity' in text
                if case in ['reset','exit0','exit1']:checks['real_native_caller']='kernel reset CPU fixture: caller ready' in text and f'aarch64: {cpus} CPUs' in text
                report['guests'].append({'mode':mode,'case':case,'cpus':cpus,'host_terminated_retained_guest':held,'exited_without_host_termination':exited_without_host,'command':cmd,'status':status,'checks':checks,'log_sha256':sha(log)});save();print(mode,case,cpus,checks,flush=True)
                if not all(checks.values()):raise RuntimeError(text[-10000:])
    report['passed']=True;save()
if __name__=='__main__':main()
