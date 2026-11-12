#!/usr/bin/env python3
"""Immutable-source actual init/powerd/AGX-boundary CPU tests; never physical."""
import argparse,hashlib,importlib.util,json,os,selectors,subprocess,tarfile,time
from pathlib import Path
CASES=['owner-private-faults','sealed','readiness-timeout','owner-death-before','unsupported-usb','unsupported-fs','owner-timeout','late-proof','peer-loss-after','wrong-epoch','wrong-route']
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod);return mod

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source-commit',required=True);p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);p.add_argument('--cases',nargs='+',choices=CASES,default=CASES);p.add_argument('--cpus',nargs='+',type=int,choices=[1,4],default=[1,4]);a=p.parse_args()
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
    manifest={'source_commit':commit,'sources':identities,'physical_eligible':False,'hardware_actions':0,'reset_publication_enabled':False,'commands':[],'guests':[],'synthetic_scope':'Actual init, powerd, fixed client and owner Endpoint/Broker. CPU backend with unknown VM create; Channels and Notify replace every Apple grant. No raw SMC service/reset route. Wrong epoch/route and peer loss use explicitly substituted private owner proof after actual Broker seal; all other owner requests use actual Endpoint.'}
    def save():(evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    def run(name,cmd,env=None):
        log=evidence/(name+'.log');start=time.monotonic()
        with log.open('w')as out:r=subprocess.run(cmd,cwd=source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT)
        manifest['commands'].append({'name':name,'command':cmd,'environment':env or {},'status':r.returncode,'seconds':time.monotonic()-start,'log_sha256':sha(log)});save();print(name,r.returncode,flush=True)
        if r.returncode:print(log.read_text()[-15000:]);raise SystemExit(r.returncode)
    common=['--offline','--locked','--target-dir',str(work/'cargo')]
    run('host',['cargo','test',*common,'-p','powerd','--lib','--no-default-features'])
    run('native',['cargo','build',*common,'--release','--target','aarch64-unknown-none','-p','init','-p','powerd','-p','apple-agxd'])
    for target in ['riscv64gc-unknown-none-elf','x86_64-unknown-none']:
        run(target,['cargo','check',*common,'--target',target,'-p','init','-p','powerd'])
    crate=work/'fixture';crate.mkdir();fixture=source/'dross/user/powerd/fixtures/terminal_retained_native.rs'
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
    run('kernel',['cargo','build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none-softfloat','-p','dross'],{'DROSS_A64_INIT':str(binaries['terminal-retained-cpu'])})
    image=inputs/'kernel.Image';run('image',['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
    pack=load('pack',source/'dross/rv64/pack.py').pack
    for case in a.cases:
        casefile=inputs/'case';casefile.write_text(case);bundle=inputs/(case+'.bundle')
        pack(bundle,[('init',binaries['terminal-retained-cpu']),('model',binaries['terminal-retained-cpu']),('production-init',binaries['init']),('powerd',binaries['powerd']),('requester',binaries['power-terminalcheck']),('case',casefile)],include_entropy=False)
        for cpus in a.cpus:
            cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none'];log=evidence/f'{case}-{cpus}.log';start=time.monotonic();output=bytearray()
            with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)as child,log.open('wb')as out:
                selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ)
                try:
                    while time.monotonic()-start<12:
                        if selector.select(.1):
                            data=os.read(child.stdout.fileno(),65536)
                            if data:output.extend(data);out.write(data);out.flush()
                            elif child.poll() is not None:break
                        if child.poll() is not None:break
                finally:
                    exited=child.poll()is not None
                    if not exited:child.terminate()
                    try:status=child.wait(timeout=3)
                    except subprocess.TimeoutExpired:child.kill();status=child.wait()
                    selector.close()
            text=output.decode(errors='replace');precommit=case in ['owner-private-faults','readiness-timeout','owner-death-before','unsupported-usb','unsupported-fs']
            expected={'sealed':'ResetHeld','readiness-timeout':'Unsupported','owner-death-before':'Busy','unsupported-usb':'Unsupported','unsupported-fs':'Unsupported'}.get(case)
            checks={'verdict':f'terminal CPU: {case} PASS;'in text,'exit0':exited and status==0,'no_panic':'panic:'not in text and 'panic on cpu'not in text,'no_child_system_exit':'system: exit requested by production-init'not in text,'commit_scope':('init: irreversible terminal epoch committed'in text)==(not precommit)}
            if expected:checks['private_status']=f'status: {expected}'in text
            if case!='sealed':checks['no_successful_custody_claim']='status: ResetHeld'not in text
            manifest['guests'].append({'case':case,'cpus':cpus,'command':cmd,'checks':checks,'status':status,'seconds':time.monotonic()-start,'log_sha256':sha(log),'bundle_sha256':sha(bundle)});save();print(case,cpus,checks,flush=True)
            if not all(checks.values()):print(text[-18000:]);raise SystemExit(1)
    manifest['source_changes']=[name for name,digest in identities.items()if sha(source/name)!=digest];assert not manifest['source_changes'];manifest['passed']=True;save()
if __name__=='__main__':main()
