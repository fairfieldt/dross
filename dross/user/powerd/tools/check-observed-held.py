#!/usr/bin/env python3
"""Exact observed-held init/Unix/AGX integration; CPU hardware and Linux setup substitutions only."""
import argparse,hashlib,importlib.util,json,os,selectors,subprocess,tarfile,time
from pathlib import Path
CASES=['reset','reset-control','reset-owner-death','reset-owner-timeout','reset-late-proof','reset-wrong-epoch','reset-wrong-route','reset-readiness-bad','reset-checked-exit-failure','reset-smc-failure','reset-smc-late','reset-config-extra','reset-actuator','native-root-custody','held','owner-death','owner-timeout','late-proof','wrong-epoch','wrong-route','config-extra','actuator','extra-module','readiness-failure','readiness-bad','checked-exit-failure','malformed-supervisor','supervisor-peer-loss']
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod);return mod

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source-commit',required=True);p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);p.add_argument('--rootfs',type=Path,required=True);p.add_argument('--kernel-mode',choices=['normal','inhibited'],default='normal');p.add_argument('--cases',nargs='+',choices=CASES,default=CASES);p.add_argument('--cpus',nargs='+',type=int,choices=[1,4],default=[1,4]);a=p.parse_args()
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
    manifest={'source_commit':commit,'sources':identities,'physical_eligible':False,'hardware_actions':0,'kernel_mode':a.kernel_mode,'reset_actuator_present':'CPU SMC Source model only, for explicit reset cases','commands':[],'guests':[],'synthetic_scope':'Exact production configuration and unchanged readiness budgets; actual init/Unixd/serviced/kmsg/powerd/requester and AGX Endpoint/Broker with idle Cpu backend. Native hardware actors and every Apple hardware grant are explicitly Channel/Notify stand-ins. Linux setup exits0 (or injected exit7); SSH is inert. SMC stand-in accepts state polling only and has no restart route. Wrong/late proofs substitute private responses after actual Broker seal. Two malformed/lost supervisor cases substitute powerd only to exercise the actual init private boundary. Fixed startup5s and original2s request remain unchanged. No physical eligibility or firmware/DMA stop proof.'}
    def save():(evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
    def run(name,cmd,env=None):
        log=evidence/(name+'.log');start=time.monotonic()
        with log.open('w')as out:r=subprocess.run(cmd,cwd=source/'dross',env={**os.environ,**(env or {})},stdout=out,stderr=subprocess.STDOUT)
        manifest['commands'].append({'name':name,'command':cmd,'environment':env or {},'status':r.returncode,'seconds':time.monotonic()-start,'log_sha256':sha(log)});save();print(name,r.returncode,flush=True)
        if r.returncode:print(log.read_text()[-15000:]);raise SystemExit(r.returncode)
    common=['--offline','--locked','--target-dir',str(work/'cargo')]
    run('host',['cargo','test',*common,'-p','powerd','-p','apple-smc','--lib','--no-default-features'])
    run('native',['cargo','build',*common,'--release','--target','aarch64-unknown-none','-p','init','-p','powerd','-p','apple-agxd','-p','dross-unixd','-p','dross-serviced'])
    crate=work/'fixture';crate.mkdir();fixture=source/'dross/user/powerd/fixtures/observed_held_native.rs'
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
    for name in ['init','unixd','serviced','powerd','apple-agxd','power-terminalcheck','terminal-retained-cpu']:
        raw=work/'cargo/aarch64-unknown-none/release'/name;path=inputs/name;path.write_bytes(compact(raw.read_bytes()));binaries[name]=path
        dep=raw.with_suffix('.d');assert dep.exists();deps=dep.read_text();assert str(source/'dross/user/rt/src/lib.rs') in deps
        if name not in ['unixd','serviced']:assert str(source/'dross/user/powerd/src/retained.rs') in deps
        manifest['executables'][name]={'raw_sha256':sha(raw),'compact_sha256':sha(path),'elf':elf(path.read_bytes()),'depinfo_sha256':sha(dep),'depinfo':deps}
    run('kernel',['cargo' ,'build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none-softfloat','-p','dross']+(['--features','apple-restart-qualification']if a.kernel_mode=='inhibited'else[]),{'DROSS_A64_INIT':str(binaries['terminal-retained-cpu'])})
    image=inputs/'kernel.Image';run('image',['python3',str(source/'dross/aarch64/image.py'),str(work/'cargo/aarch64-unknown-none-softfloat/release/dross'),str(image)])
    # CPU-only archive: actual kmsg from the admitted archive; setup exits0 and
    # SSH is an inert Linux process. This cannot pass physical data-hash gates.
    import io
    rootfs=inputs/'rootfs.tar'
    assert sha(a.rootfs)=='90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318'
    with tarfile.open(a.rootfs)as arc:
        kmsg=arc.extractfile('usr/bin/kmsg').read()
    # Explicit tiny static A64 Linux stubs: exit0 or sched_yield forever.
    # No hardware response or owner receipt is synthesized by these programs.
    import struct
    def stub(words):
        code=struct.pack('<'+'I'*len(words),*words);hdr=bytearray(120)
        hdr[:16]=b'\x7fELF\x02\x01\x01'+bytes(9)
        struct.pack_into('<HHIQQQIHHHHHH',hdr,16,2,183,1,0x400078,64,0,0,64,56,1,0,0,0)
        struct.pack_into('<IIQQQQQQ',hdr,64,1,5,0,0x400000,0x400000,120+len(code),120+len(code),4096)
        return bytes(hdr)+code
    (inputs/'exit').write_bytes(stub([0xd2800000,0xd2800bc8,0xd4000001]))
    (inputs/'park').write_bytes(stub([0xd2800f88,0xd4000001,0x17fffffe]))
    with tarfile.open(rootfs,'w',format=tarfile.USTAR_FORMAT)as arc:
        for name in ['usr','usr/bin','usr/sbin','etc','tmp','disk']:
            info=tarfile.TarInfo(name);info.type=tarfile.DIRTYPE;info.mode=0o755;arc.addfile(info)
        for name,data in [('usr/bin/kmsg',kmsg),('usr/sbin/dropbearconvert',(inputs/'exit').read_bytes()),('usr/sbin/dropbear',(inputs/'park').read_bytes())]:
            info=tarfile.TarInfo(name);info.size=len(data);info.mode=0o755;arc.addfile(info,io.BytesIO(data))
    failed_rootfs=inputs/'failed-rootfs.tar'
    with tarfile.open(rootfs)as src,tarfile.open(failed_rootfs,'w',format=tarfile.USTAR_FORMAT)as dst:
        for info in src:
            payload=src.extractfile(info).read()if info.isfile()else None
            if info.name=='usr/sbin/dropbearconvert':payload=stub([0xd28000e0,0xd2800bc8,0xd4000001]);info.size=len(payload)
            dst.addfile(info,io.BytesIO(payload)if payload is not None else None)
    firmware=inputs/'firmware';firmware.write_bytes(b'CPU substituted firmware; never executed')
    pack=load('pack',source/'dross/rv64/pack.py').pack
    for case in a.cases:
        casefile=inputs/'case';casefile.write_text(case);bundle=inputs/(case+'.bundle')
        pack(bundle,[('init',binaries['terminal-retained-cpu']),('model',binaries['terminal-retained-cpu']),('production-init',binaries['init']),('powerd',binaries['powerd']),('power-terminalcheck',binaries['power-terminalcheck']),('unixd',binaries['unixd']),('serviced',binaries['serviced']),('rootfs.tar',failed_rootfs if case in ['checked-exit-failure','reset-checked-exit-failure']else rootfs),('tpmtfw-j413.bin',firmware),('case',casefile)],include_entropy=False)
        for cpus in a.cpus:
            cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','1G','-kernel',str(image),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none'];log=evidence/f'{case}-{cpus}.log';start=time.monotonic();output=bytearray();passed_at=None
            with subprocess.Popen(cmd,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)as child,log.open('wb')as out:
                selector=selectors.DefaultSelector();selector.register(child.stdout,selectors.EVENT_READ)
                try:
                    while time.monotonic()-start<17:
                        if selector.select(.1):
                            data=os.read(child.stdout.fileno(),65536)
                            if data:
                                output.extend(data);out.write(data);out.flush()
                                if f'observed CPU: {case} PASS;'.encode()in output and passed_at is None:passed_at=time.monotonic()
                            elif child.poll() is not None:break
                        if child.poll() is not None:break
                        if passed_at is not None and time.monotonic()-passed_at>.5:break
                finally:
                    exited=child.poll()is not None
                    if not exited:child.terminate()
                    try:status=child.wait(timeout=3)
                    except subprocess.TimeoutExpired:child.kill();status=child.wait()
                    selector.close()
            text=output.decode(errors='replace')
            checks={'verdict':f'observed CPU: {case} PASS;'in text,'retained':not exited and passed_at is not None and status in [-15,0],'no_panic':'panic:'not in text and 'panic on cpu'not in text,'no_child_system_exit':'system: exit requested by production-init'not in text,'actuator_scope':('fixed SMC request eligible'in text)==(case in ['reset','reset-smc-failure','reset-smc-late'])}
            checks['kernel_marker']=('DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED'in text)==(a.kernel_mode=='inhibited')
            manifest['guests'].append({'case':case,'cpus':cpus,'command':cmd,'checks':checks,'status':status,'seconds':time.monotonic()-start,'log_sha256':sha(log),'bundle_sha256':sha(bundle)});save();print(case,cpus,checks,flush=True)
            if not all(checks.values()):print(text[-18000:]);raise SystemExit(1)
    manifest['source_changes']=[name for name,digest in identities.items()if sha(source/name)!=digest];assert not manifest['source_changes'];manifest['passed']=True;save()
if __name__=='__main__':main()
