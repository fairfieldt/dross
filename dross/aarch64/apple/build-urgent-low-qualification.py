#!/usr/bin/env python3
"""Fresh exact-source NoHigh wired LOW pair. Build/verify only; no hardware."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import time
sys.dont_write_bytecode=True
HERE=Path(__file__).resolve().parent
REPO=HERE.parents[2]
sys.path.insert(0,str(HERE))
import urgent_low_qualification as q

def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m

def main():
    p=argparse.ArgumentParser(description=__doc__)
    for n in ['work','inputs','evidence']:p.add_argument('--'+n,type=Path,required=True)
    p.add_argument('--usb-observer', action='store_true',
                   help='fixed RAM-only graph for a tethered m1n1 observer')
    p.add_argument('--source-commit',required=True);a=p.parse_args()
    purpose = q.USB_OBSERVER_PURPOSE if a.usb_observer else q.PURPOSE
    config, config_sha = q.graph(purpose)
    work=a.work.resolve();inputs=a.inputs.resolve();ev=a.evidence.resolve()
    assert work.is_relative_to(REPO/'target')and not work.exists()
    assert inputs.is_relative_to(REPO/'target')and inputs.is_dir()
    assert'results'in ev.parts and'target'not in ev.parts and not ev.exists()
    head=subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip();assert head==a.source_commit
    assert not subprocess.check_output(['git','status','--porcelain'],cwd=REPO)
    work.mkdir(parents=True);ev.mkdir(parents=True)
    sources={}
    for item in subprocess.check_output(['git','ls-tree','-rz',head],cwd=REPO).split(b'\0'):
        if not item:continue
        meta,name=item.split(b'\t');mode,kind,blob=meta.split();assert kind==b'blob'and mode!=b'120000'
        path=REPO/os.fsdecode(name);data=path.read_bytes()
        assert hashlib.sha1(b'blob '+str(len(data)).encode()+b'\0'+data).hexdigest()==blob.decode()
        sources[os.fsdecode(name)]=q.digest(data)
    for name,wanted in [('rootfs.tar',q.ROOTFS_SHA),('tpmtfw-j413.bin',q.FIRMWARE_SHA)]:assert q.sha(inputs/name)==wanted
    record=dict(source_commit=head,source_projection_verified=True,sources=sources,source_hashes=q.source_hashes(head,purpose),hardware_actions=0,commands=[],toolchain={n:subprocess.check_output([n,'--version'],text=True).strip()for n in ['rustc','cargo']})
    def save():(ev/'build.json').write_text(json.dumps(record,indent=2)+'\n')
    def run(name,command,cwd=REPO/'dross',env=None):
        actual=dict(os.environ)
        for key in ['RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','RUSTC_BOOTSTRAP','DROSS_A64_INIT','DROSS_A64_BUNDLE']:actual.pop(key,None)
        actual.update(env or {});start=time.monotonic()
        with(ev/(name+'.log')).open('w')as f:status=subprocess.run(list(map(str,command)),cwd=cwd,env=actual,stdout=f,stderr=subprocess.STDOUT).returncode
        record['commands'].append(dict(name=name,argv=list(map(str,command)),cwd=str(cwd),env=env or {},status=status,seconds=time.monotonic()-start));save();assert status==0,name
    flags='-C link-arg=-zmax-page-size=4096'
    common=['cargo','build','--offline','--locked','--release','--config','profile.release.debug=0','--target','aarch64-unknown-none','--target-dir',work/'actors-cargo']
    command=common+['--manifest-path',REPO/'dross/Cargo.toml']
    for package,name in [('init','init'),('dross-unixd','unixd'),('fsd','fsd'),('dross-serviced','serviced'),('apple-watchdog','apple-watchdog'),('apple-usbd','apple-usbd'),('apple-mtp','apple-mtp'),('apple-pmgr','apple-pmgr'),('apple-smc','apple-smc'),('powerd','powerd')]:command+=['-p',package,'--bin',name]
    run('actors',command,env={'RUSTFLAGS':flags})
    for name,manifest,features in [('apple-pinctrl','user/apple-pinctrl/Cargo.toml',['native']),('apple-audio-cutoff-low-check','user/apple-audio/tools/cutoff-low-check/native/Cargo.toml',[]),('apple-sio-admac-deny-probe','user/apple-audio/tools/sio-deny-probe/Cargo.toml',['native'])]:
        command=common+['--manifest-path',REPO/'dross'/manifest,'--bin',name]+(['--features',','.join(features)]if features else[])
        run(name,command,env={'RUSTFLAGS':flags})
    run('netd',common+['-p','oscar-netd','--bin','unix-netd'],cwd=REPO/'dross/netstack3')
    compact=load('compact',REPO/'dross/rv64/module.py').compact
    encode=load('pack',REPO/'dross/rv64/pack.py').encode
    modules=work/'modules';modules.mkdir();parts={};actors={};depinfo={}
    common_git=Path(subprocess.check_output(['git','rev-parse','--git-common-dir'],cwd=REPO,text=True).strip()).resolve()
    for name in sorted(q.ACTORS):
        raw=work/'actors-cargo/aarch64-unknown-none/release'/name;data=compact(raw.read_bytes());q.inspect(data)
        path=modules/name;path.write_bytes(data);parts[name]=data
        actors[name]=dict(raw_sha256=q.sha(raw),compact_sha256=q.digest(data),bytes=len(data))
        dep=raw.with_suffix('.d');text=dep.read_text().split('\n\n',1)[0].replace('\\\n',' ');deps={}
        cwd=REPO/('dross/netstack3'if name=='unix-netd'else'dross')
        for token in shlex.split(text.split(': ',1)[1]):
            f=Path(token);f=(cwd/f if not f.is_absolute()else f).resolve()
            if not f.is_file():continue
            if '/worktrees/'in str(f):assert f.is_relative_to(REPO)or f.is_relative_to(common_git),str(f)
            h=q.sha(f)
            if f.is_relative_to(REPO)and str(f.relative_to(REPO))in sources:assert sources[str(f.relative_to(REPO))]==h
            deps[str(f)]=h
        depinfo[name]=deps
    record.update(actors=actors,depinfo=depinfo)
    parts.update({'rootfs.tar':(inputs/'rootfs.tar').read_bytes(),'tpmtfw-j413.bin':(inputs/'tpmtfw-j413.bin').read_bytes(),'init.conf':(REPO/config).read_bytes(),'boot-epoch':str(int(time.time())).encode()})
    parts[q.boot_profiles.MEMBER] = q.profiles(parts['init.conf'])
    packet=work/'packet';packet.mkdir();(packet/'desktop.bundle').write_bytes(encode(parts.items()));(packet/'init.conf').write_bytes(parts['init.conf'])
    q.modules((packet/'desktop.bundle').read_bytes(),purpose);record['kernels']={}
    for cohort,features in [('normal-control',[]),('urgent-window',['apple-urgent-low-qualification'])]:
        target=work/(cohort+'-cargo');meta=work/(cohort+'-meta');prefix=packet/cohort;prefix.mkdir()
        args=['cargo','build','--offline','--locked','--release','--manifest-path',REPO/'dross/Cargo.toml','-p','dross','--target','aarch64-unknown-none-softfloat']+(['--features',','.join(features)]if features else[])
        env={'RUSTFLAGS':flags,'DROSS_A64_INIT':str(modules/'init')}
        run(cohort,args+['--target-dir',target],env=env)
        elf=target/'aarch64-unknown-none-softfloat/release/dross';(prefix/'kernel.elf').write_bytes(elf.read_bytes());(prefix/'kernel.Image').write_bytes(q.flatten(elf.read_bytes()))
        kernel_deps={}
        dep=elf.with_suffix('.d');tokens=shlex.split(dep.read_text().split('\n\n',1)[0].replace('\\\n',' ').split(': ',1)[1])
        for token in tokens:
            f=Path(token);f=(REPO/'dross'/f if not f.is_absolute()else f).resolve()
            if not f.is_file():continue
            if '/worktrees/'in str(f):assert f.is_relative_to(REPO)or f.is_relative_to(common_git),str(f)
            h=q.sha(f)
            if f.is_relative_to(REPO)and str(f.relative_to(REPO))in sources:assert sources[str(f.relative_to(REPO))]==h
            kernel_deps[str(f)]=h
        assert kernel_deps.get(str(modules/'init'))==q.digest(parts['init'])
        record.setdefault('kernel_depinfo',{})[cohort]=kernel_deps
        fingerprints=list((target/'aarch64-unknown-none-softfloat/release/.fingerprint').glob('dross-*/bin-dross.json'));assert len(fingerprints)==1
        fingerprint=json.loads(fingerprints[0].read_text());assert json.loads(fingerprint['features'])==features
        image=(prefix/'kernel.Image').read_bytes();assert(q.MARKER in image)==bool(features)and q.NORMAL in image and q.RESTART not in image and image.count(parts['init'])==1
        receipt=dict(purpose=purpose,cohort=cohort,features=features,cpu_fixture=False,runtime_seconds=0,external_watchdog_seconds=60,native_high=False,source_commit=head,source_projection_verified=True,source_hashes=record['source_hashes'],kernel_fingerprint=fingerprint,elf_sha256=q.sha(elf),image_sha256=q.sha(prefix/'kernel.Image'),bundle_sha256=q.sha(packet/'desktop.bundle'),configuration_sha256=config_sha,embedded_init_sha256=q.digest(parts['init']),modules={n:q.digest(b)for n,b in parts.items()})
        os.link(packet/'desktop.bundle',prefix/'desktop.bundle');os.link(packet/'init.conf',prefix/'init.conf')
        (prefix/'qualification.json').write_text(json.dumps(receipt,indent=2)+'\n');record['kernels'][cohort]=receipt;save()
        run(cohort+'-metadata',args+['--target-dir',meta],env={**env,'RUSTC_BOOTSTRAP':'1','RUSTFLAGS':flags+' -Z emit-stack-sizes'})
        record['kernels'][cohort]['metadata_elf_sha256']=q.sha(meta/'aarch64-unknown-none-softfloat/release/dross');save()
        q.admit(prefix/'kernel.Image',packet/'desktop.bundle',prefix/'qualification.json',prefix/'kernel.elf',0)
    for name,h in sources.items():assert q.sha(REPO/name)==h,name
    assert not subprocess.check_output(['git','status','--porcelain'],cwd=REPO)
    record.update(passed=True,packet=str(packet),root_consumer='Root task1977 after independent1996 source review and fresh final audit');save();print(packet)
if __name__=='__main__':main()
