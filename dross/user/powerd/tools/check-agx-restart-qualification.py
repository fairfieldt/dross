#!/usr/bin/env python3
"""Five-ELF AGX qualification CPU substitutions; never a physical packet."""
import argparse,hashlib,importlib.util,json,os,selectors,subprocess,tarfile,time
from pathlib import Path
CASES=['requester-spy-control','requester-spy-positive','held','held-control','reset','reset-control','readiness-timeout','owner-death','owner-timeout','late-proof','wrong-epoch','wrong-route','extra-resource','extra-owner','missing-profile','smc-failure','smc-late']
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod);return mod

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source-commit',required=True);p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);p.add_argument('--kernel-mode',choices=['normal','restart-qualification'],default='normal');p.add_argument('--candidate-build',type=Path);p.add_argument('--cases',nargs='+',choices=CASES,default=CASES);p.add_argument('--cpus',nargs='+',type=int,choices=[1,4],default=[1,4]);a=p.parse_args()
    repo=Path(__file__).resolve().parents[4];work=a.work.resolve();evidence=a.evidence.resolve()
    assert work.is_relative_to(repo/'target') and not work.exists();work.mkdir(parents=True);evidence.mkdir(parents=True,exist_ok=False)
    commit=subprocess.check_output(['git','rev-parse',a.source_commit+'^{commit}'],cwd=repo,text=True).strip();source=work/'projection';source.mkdir()
    child=subprocess.Popen(['git','archive',commit,'dross','driver'],cwd=repo,stdout=subprocess.PIPE)
    with tarfile.open(fileobj=child.stdout,mode='r|') as arc:arc.extractall(source,filter='data')
    assert child.wait()==0
    identities={}
    for entry in subprocess.check_output(['git','ls-tree','-rz',commit,'dross','driver'],cwd=repo).split(b'\0'):
        if not entry:continue
        meta,name=entry.split(b'\t');mode,kind,blob=meta.split()
        if kind!=b'blob':continue
        path=source/os.fsdecode(name);data=path.read_bytes();assert hashlib.sha1(b'blob '+str(len(data)).encode()+b'\0'+data).hexdigest()==blob.decode();identities[os.fsdecode(name)]=sha(path)
    manifest={'source_commit':commit,'sources':identities,'physical_eligible':False,'hardware_actions':0,'kernel_mode':a.kernel_mode,'MODEL_reset_ipc_only':True,'commands':[],'guests':[],'synthetic_scope':'Actual init/powerd/client, actual AGX Endpoint/Broker with idle Cpu backend (no renderer/child/job/VM), actual SMC Service/Engine over labelled fixed Source model, never raw MMIO. CPU configuration replaces hardware grants and uses80ms readiness waits; fixed requester profile still waits5s then uses original2s deadline. Wrong epoch/route substitute private proof after actual Broker seal. Actual production AGX and raw SMC ELFs are compiled/audited only.'}
    def save():(evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    def run(name,cmd,env=None):
        log=evidence/(name+'.log');start=time.monotonic()
        with log.open('w')as out:r=subprocess.run(cmd,cwd=source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT)
        manifest['commands'].append({'name':name,'command':cmd,'environment':env or {},'status':r.returncode,'seconds':time.monotonic()-start,'log_sha256':sha(log)});save();print(name,r.returncode,flush=True)
        if r.returncode:print(log.read_text()[-15000:]);raise SystemExit(r.returncode)
    common=['--offline','--locked','--target-dir',str(work/'cargo')]
    run('host',['cargo','test',*common,'-p','powerd','-p','apple-smc','--lib','--no-default-features'])
    run('native',['cargo','build',*common,'--release','--target','aarch64-unknown-none','-p','init','-p','powerd','-p','apple-agxd'])
    for target in ['riscv64gc-unknown-none-elf','x86_64-unknown-none']:
        run(target,['cargo','check',*common,'--target',target,'-p','init','-p','powerd'])
    crate=work/'fixture';crate.mkdir();fixture=source/'dross/user/powerd/fixtures/agx_restart_qualification_native.rs'
    (crate/'Cargo.toml').write_text(f'''[package]
name="terminal-retained-cpu"
version="0.1.0"
edition="2024"
[workspace]
[dependencies]
dross-rt={{path="{source/'dross/user/rt'}"}}
dross-abi={{path="{source/'dross/abi'}"}}
powerd={{path="{source/'dross/user/powerd'}",default-features=false}}
apple-agx-service={{path="{source/'dross/user/apple-agx-service'}"}}
apple-smc={{path="{source/'dross/user/apple-smc'}",default-features=false}}
[[bin]]
name="terminal-retained-cpu"
path="{fixture}"
[profile.release]
panic="abort"
debug=0
''')
    (crate/'build.rs').write_text(f'''fn main(){{println!("cargo:rustc-link-arg=-T{source/'dross/user/user.ld'}");}}''')
    run('fixture-lock',['cargo','generate-lockfile','--offline','--manifest-path',str(crate/'Cargo.toml')])
    run('fixture',['cargo','build',*common,'--manifest-path',str(crate/'Cargo.toml'),'--release','--target','aarch64-unknown-none'])
    run('client',['cargo','build',*common,'--manifest-path',str(source/'dross/user/powerd/tools/restartcheck/Cargo.toml'),'--release','--target','aarch64-unknown-none','--features','native','--bin','power-terminalcheck'])
    compact=load('compact',source/'dross/rv64/module.py').compact;elf=load('elf',source/'dross/user/powerd/tools/check-restart.py').elf
    inputs=work/'inputs';inputs.mkdir();binaries={};manifest['executables']={}
    for name in ['init','powerd','apple-agxd','power-terminalcheck','terminal-retained-cpu']:
        raw=work/'cargo/aarch64-unknown-none/release'/name;path=inputs/name;path.write_bytes(compact(raw.read_bytes()));binaries[name]=path
        dep=raw.with_suffix('.d');assert dep.exists();deps=dep.read_text();assert str(source/'dross/user/rt/src/lib.rs') in deps
        assert str(source/'dross/user/powerd/src/retained.rs') in deps
        manifest['executables'][name]={'raw_sha256':sha(raw),'compact_sha256':sha(path),'elf':elf(path.read_bytes()),'depinfo_sha256':sha(dep),'depinfo':deps}
    if a.candidate_build:
        candidate=a.candidate_build.resolve();assert candidate.is_relative_to(repo/'target')
        identity=load('candidate_identity',source/'dross/aarch64/apple/restart_qualification.py')
        for cohort in identity.AGX_COHORTS:
            receipt=candidate/(cohort+'.json');value=json.loads(receipt.read_text());assert value['passed'] and value['source_commit']==commit and value['sources']==identities
            identity.admit(candidate/'restart-qualification.Image',candidate/(cohort+'.bundle'),receipt,0)
        for name in ['init','powerd','power-terminalcheck']:
            path=candidate/'inputs'/name;assert sha(path)==value['modules'][name] and compact(path.read_bytes())==path.read_bytes();binaries[name]=path
        manifest['actual_candidate_executables']={n:sha(binaries[n])for n in ['init','powerd','power-terminalcheck']}
    run('kernel',['cargo' ,'build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none-softfloat','-p','dross']+(['--features','apple-restart-qualification'] if a.kernel_mode=='restart-qualification' else []),{'DROSS_A64_INIT':str(binaries['terminal-retained-cpu'])})
    image=inputs/'kernel.Image';run('image',['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
    pack=load('pack',source/'dross/rv64/pack.py').pack
    for case in a.cases:
        casefile=inputs/'case';casefile.write_text(case);bundle=inputs/(case+'.bundle')
        pack(bundle,[('init',binaries['terminal-retained-cpu']),('model',binaries['terminal-retained-cpu']),('production-init',binaries['init']),('powerd',binaries['powerd']),('requester',binaries['power-terminalcheck']),('case',casefile)],include_entropy=False)
        for cpus in a.cpus:
            cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none'];log=evidence/f'{case}-{cpus}.log';start=time.monotonic();output=bytearray();inhibited_at=None;retained=False
            with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)as child,log.open('wb')as out:
                selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ)
                try:
                    while time.monotonic()-start<16:
                        if selector.select(.1):
                            data=os.read(child.stdout.fileno(),65536)
                            if data:
                                output.extend(data);out.write(data);out.flush()
                                if a.kernel_mode=='restart-qualification' and b'restart qualification: power.off inhibited; retained' in output and inhibited_at is None:inhibited_at=time.monotonic()
                            elif child.poll() is not None:break
                        if child.poll() is not None:break
                        if inhibited_at is not None and time.monotonic()-inhibited_at>=.5:retained=True;break
                finally:
                    exited=child.poll()is not None
                    if not exited:child.terminate()
                    try:status=child.wait(timeout=3)
                    except subprocess.TimeoutExpired:child.kill();status=child.wait()
                    selector.close()
            text=output.decode(errors='replace');precommit=case.startswith('requester-spy-') or case in ['held-control','reset-control','readiness-timeout','owner-death','extra-resource','extra-owner','missing-profile']
            expected={'held':'ResetHeld','reset':'CommandAcknowledged','readiness-timeout':'Unsupported','owner-death':'Busy','extra-resource':'Unsupported','extra-owner':'Unsupported','missing-profile':'Unsupported'}.get(case)
            checks={'verdict':f'AGX qualification CPU: {case} PASS;'in text,'exit0':(exited and status==0) if a.kernel_mode=='normal' else (retained and not exited and status in [-15,0]),'no_panic':'panic:'not in text and 'panic on cpu'not in text,'no_child_system_exit':'system: exit requested by production-init'not in text,'commit_scope':('init: irreversible terminal epoch committed'in text)==(not precommit),'actuator_eligibility':('fixed SMC request eligible'in text)==(case in ['reset','smc-failure','smc-late'])}
            if expected:checks['private_status']=f'status: {expected}'in text
            if case not in ['reset']:checks['no_successful_command_claim']='status: CommandAcknowledged'not in text
            if case not in ['held']:checks['no_held_claim']='status: ResetHeld'not in text
            if case.endswith('control'):checks['actual_client_no_ipc']='terminal client: no-request control; sole channel retained; zero terminal IPC'in text
            if case.startswith('requester-spy-'):checks['direct_control_ipc_count']=f'control IPC={int(case=="requester-spy-positive")}; peer open; no reply synthesized'in text
            checks['kernel_identity']=(('DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1'in text)==(a.kernel_mode=='normal')) and (('DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'in text)==(a.kernel_mode=='restart-qualification'))
            manifest['guests'].append({'case':case,'cpus':cpus,'command':cmd,'checks':checks,'status':status,'seconds':time.monotonic()-start,'log_sha256':sha(log),'bundle_sha256':sha(bundle)});save();print(case,cpus,checks,flush=True)
            if not all(checks.values()):print(text[-18000:]);raise SystemExit(1)
    manifest['source_changes']=[name for name,digest in identities.items()if sha(source/name)!=digest];assert not manifest['source_changes'];manifest['passed']=True;save()
if __name__=='__main__':main()
