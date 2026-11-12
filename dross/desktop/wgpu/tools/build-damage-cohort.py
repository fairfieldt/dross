#!/usr/bin/env python3
"""Build and assemble private source-matched graphics cohorts. Never physical/remote control.

All regenerable inputs must already be copied into this tree. The routing receipt
is evidence, not a path from which this tool reads old binaries or build output.
Actions are separate so failures preserve their evidence and can be resumed.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import struct
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path[:0] = [str(ROOT/'dross/rv64'), str(ROOT/'dross/aarch64/apple')]
from module import compact
from pack import encode, unpack
from native_elf import inspect
ROOT_PIN = '0f9fe76d67f36750319cd80505bd3c6f38cab7c9'
ROUTING_SHA = '8cee3397f801ac7999fe3692174e53ec7bcaec486787a9c3e9d50ba86f5cf83e'
ASSETS = {'rootfs.tar':'90cc61ad915d75763d34d68ef6f7fcbc160c4117e833e715f19a009e74c0a318',
          'tpmtfw-j413.bin':'f06776c81796d4da6cd80efbbb4f773f545c97a6c9ac58a3ea69938e830f6c5d'}
ACTORS = ('init','unixd','fsd','serviced','apple-usbd','apple-smc','apple-mtp',
          'apple-watchdog','apple-agxd','apple-agx-run','unix-netd')
# Each packet has an independent owner/process epoch. No selector enters a product backend.
CASES = {
    'pixels-full': ('gpu', 'oscar-compositioncheck', None),
    'pixels-damage': ('gpu', 'oscar-damagecheck', None),
    'verify-damage': ('verify','oscar-windowd-damage-verify','oscar-compositionverifyload'),
    'cpu': ('cpu','oscar-windowd-compose-cpu','oscar-compositionload'),
    'damage': ('gpu','oscar-windowd-damage','oscar-compositionload'),
    'diagnostic-full': ('gpu','oscar-windowd-compute','oscar-compositionload'),
}

def digest(data): return hashlib.sha256(data).hexdigest()
def sha(path): return digest(path.read_bytes())
def write(path, data): path.write_text(json.dumps(data,indent=2)+'\n')

def configuration(routing, mode, variant, client):
    """Change only the experiment command from the corrected accepted graph."""
    original = routing['cohorts']['cpu' if mode=='cpu' else 'gpu']['configuration']
    lines = original.splitlines()
    old = [line for line in lines if line.startswith('native-check oscar-compositionsession ')]
    assert len(old)==1 and '%boot-epoch=' not in original
    if client is None:
        command = f'native-check apple-agx-run 0 @+agx=factory @module/{variant}=image %child={variant} %timeout-ms=120000'
    else:
        # Preserve all inherited geometry, including nonzero scanout offset.
        geometry = ' '.join(word for word in old[0].split() if word.startswith(('%width=','%height=','%stride=','%format=','%offset=')))
        assert len(geometry.split())==5
        command = (f'native-check oscar-compositionsession 0 %mode={mode} '+
                   ('@+agx=factory ' if mode!='cpu' else '')+
                   f'@display=display @seat=input @module/{variant}=module/windowd @module/{client}=module/client '+geometry)
    assert '5427c868-97ce-40d8-8ada-0cab94b35735' in original and '%writable=1' not in original
    result = '\n'.join(command if line==old[0] else line for line in lines)+'\n'
    assert result.count('native apple-agxd ')==(mode!='cpu')
    return result, command


def identity(path):
    data=path.read_bytes();off=struct.unpack_from('<Q',data,32)[0];size,count=struct.unpack_from('<HH',data,54);loads=[]
    for i in range(count):
        kind,flags,o,v,p,f,m,a=struct.unpack_from('<IIQQQQQQ',data,off+i*size)
        if kind==1: loads.append(dict(offset=o,vaddr=hex(v),paddr=hex(p),filesz=f,memsz=m,flags=flags,alignment=a,sha256=digest(data[o:o+f])))
    return dict(path=str(path),bytes=len(data),sha256=digest(data),loads=loads)


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('action',choices=['actors','kernel','audit','assemble','entry'])
    for key in ['work','evidence','routing','composition']:
        p.add_argument('--'+key,type=Path,required=True)
    p.add_argument('--branch',required=True)
    a=p.parse_args()
    def guard():
        assert Path.cwd().resolve()==ROOT
        assert subprocess.check_output(['git','-C',str(ROOT),'branch','--show-current'],text=True).strip()==a.branch
        assert not subprocess.check_output(['git','-C',str(ROOT),'status','--porcelain'],text=True).strip(),'immutable clean source required'
    guard()
    head=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()
    subprocess.run(['git','merge-base','--is-ancestor',ROOT_PIN,head],check=True)
    w,e=a.work.resolve(),a.evidence.resolve()
    assert w.is_relative_to(ROOT/'target') and a.composition.resolve().is_relative_to(ROOT/'target')
    assert 'results' in e.parts and 'target' not in e.parts
    assert sha(a.routing)==ROUTING_SHA,'corrected durable routing receipt required'
    routing=json.loads(a.routing.read_text())
    w.mkdir(parents=True,exist_ok=True);e.mkdir(parents=True,exist_ok=True)
    source=e/'source.json'
    if source.exists(): assert json.loads(source.read_text())['head']==head
    else:
        files=subprocess.check_output(['git','ls-files','-z']).split(b'\0')
        write(source,{'head':head,'root_union':ROOT_PIN,'files':{os.fsdecode(n):sha(ROOT/os.fsdecode(n)) for n in files if n and (ROOT/os.fsdecode(n)).is_file()}})
    commands=[]
    def run(label,cmd,cwd=ROOT/'dross',extra=None):
        guard();env=dict(os.environ,PYTHONDONTWRITEBYTECODE='1');env.update(extra or {})
        row={'label':label,'argv':list(map(str,cmd)),'cwd':str(cwd),'environment':extra or {}}
        start=time.monotonic()
        with (e/(label+'.log')).open('wb') as log:
            r=subprocess.run(row['argv'],cwd=cwd,env=env,stdout=log,stderr=subprocess.STDOUT)
        row.update(status=r.returncode,seconds=time.monotonic()-start);commands.append(row)
        write(e/(a.action+'-commands.json'),commands)
        if r.returncode: raise RuntimeError('failed '+label+'; see preserved log')
    cargo=w/'actors';normal=w/'normal';meta=w/'metadata'
    release=cargo/'aarch64-unknown-none/release'
    if a.action=='actors':
        run('network-prepare',[sys.executable,'-B','prepare.py','--offline'],ROOT/'dross/netstack3')
        cmd=['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none','--target-dir',cargo]
        for name in ['init','dross-unixd','fsd','dross-serviced','apple-usbd','apple-smc','apple-mtp','apple-watchdog','apple-agxd']:cmd+=['-p',name]
        run('actors-build',cmd)
        run('network-build',['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none','-p','oscar-netd','--bin','unix-netd','--target-dir',w/'network'],ROOT/'dross/netstack3')
    if a.action=='kernel':
        (w/'production-init.elf').write_bytes(compact((release/'init').read_bytes()))
        run('normal-kernel',['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none-softfloat','-p','dross','--no-default-features','--target-dir',normal],extra={'DROSS_A64_INIT':str(w/'production-init.elf'),'RUSTFLAGS':'-C link-arg=-zmax-page-size=4096'})
        run('normal-image',[sys.executable,'-B','aarch64/image.py',normal/'aarch64-unknown-none-softfloat/release/dross',w/'kernel.Image'])
    if a.action=='audit':
        low=e/'low';low.mkdir(exist_ok=True)
        run('metadata-kernel',['cargo','build','--offline','--locked','--release','--target','aarch64-unknown-none-softfloat','-p','dross','--no-default-features','--target-dir',meta],extra={'DROSS_A64_INIT':str(w/'production-init.elf'),'RUSTC_BOOTSTRAP':'1','RUSTFLAGS':'-C link-arg=-zmax-page-size=4096 -Z emit-stack-sizes'})
        n,m=identity(normal/'aarch64-unknown-none-softfloat/release/dross'),identity(meta/'aarch64-unknown-none-softfloat/release/dross')
        equal=n['loads']==m['loads'];write(low/'final-pt-load-comparison.json',dict(normal=n,metadata=m,all_PT_LOAD_equal=equal));assert equal
        for name,cmd in [('final-disassembly.txt',['llvm-objdump','-d','--demangle','--no-show-raw-insn',n['path']]),('stack-sizes.txt',['llvm-readobj','--stack-sizes','--demangle',m['path']])]:
            cmd[0]='/opt/homebrew/opt/llvm/bin/'+cmd[0]
            with (low/name).open('wb') as f:subprocess.run(cmd,stdout=f,check=True)
        run('low-audit',[sys.executable,'-B',ROOT/'dross/kernel/tools/cutoff-latency-check/codegen_audit_integrated.py',low,n['sha256']],ROOT)
        assert json.loads((low/'audit.json').read_text())['stack']['scope_guard_sufficient_for_admitted_graph']
    if a.action=='assemble':
        link=json.loads((e/'composition/link-manifest.json').read_text());assert link['source']==head
        low=e/'low';binding=json.loads((low/'final-pt-load-comparison.json').read_text());audit=json.loads((low/'audit.json').read_text())
        assert audit['stack']['scope_guard_sufficient_for_admitted_graph'] and binding['normal']['sha256']==sha(normal/'aarch64-unknown-none-softfloat/release/dross')
        raw={name:release/name for name in ACTORS};raw['unix-netd']=w/'network/aarch64-unknown-none/release/unix-netd'
        for name,row in link['artifacts'].items():
            path=Path(row['path']).resolve();assert path.is_relative_to(a.composition.resolve()) and sha(path)==row['sha256'];raw[name]=path
        payload={};native={}
        for name,path in raw.items():
            data=path.read_bytes();before=inspect(data);packed=compact(data);after=inspect(packed)
            fixed=bytearray(data);fixed[40:48]=bytes(8);fixed[58:64]=bytes(6)
            assert inspect(fixed)['loads']==after['loads']
            payload[name]=packed;native[name]={'path':str(path),'original':before,'packed':after,'normalization_spans':[[40,48],[58,64]]}
        for name,h in ASSETS.items():
            path=w/'assets'/name;assert sha(path)==h;payload[name]=path.read_bytes()
        out=w/'packets';out.mkdir(exist_ok=False)
        shutil.copy2(w/'kernel.Image',out/'kernel.Image')
        assert (out/'kernel.Image').read_bytes().count(payload['init'])==1
        cohorts={}
        for name,(mode,variant,client) in CASES.items():
            conf,command=configuration(routing,mode,variant,client)
            names=['init','unixd','serviced','fsd','apple-watchdog','apple-usbd','apple-smc','apple-mtp','unix-netd','rootfs.tar','tpmtfw-j413.bin']
            if mode!='cpu':names+=['apple-agxd']
            names+=['apple-agx-run',variant] if client is None else ['oscar-compositionsession',variant,client]
            modules={n:payload[n] for n in names};modules['init.conf']=conf.encode()
            assert 'boot-epoch' not in modules and 'entropy.seed' not in modules
            path=out/(name+'.bundle');path.write_bytes(encode(modules.items()));assert unpack(path.read_bytes())==modules
            cohorts[name]={'path':str(path),'sha256':sha(path),'bytes':path.stat().st_size,'configuration':conf,'experiment_command':command,'full_bundle_readback':True,'modules':{n:{'sha256':digest(v),'bytes':len(v)} for n,v in modules.items()}}
        # Preserve concrete dependency evidence, not build/source snapshots.
        deps=e/'native-depinfo';deps.mkdir(exist_ok=True);inputs={}
        for tree in (cargo,w/'network',normal,meta):
            for path in tree.rglob('*.d'):
                dst=deps/path.relative_to(w);dst.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(path,dst)
                first=path.read_text().replace('\\\n',' ').splitlines()[0]
                if ': ' not in first:continue
                for name in shlex.split(first.split(': ',1)[1]):
                    src=Path(name);src=src if src.is_absolute() else ROOT/'dross'/src
                    src=src.resolve()
                    if '/target/' in str(src):assert src.is_relative_to(ROOT),src
                    if src.is_file():inputs[str(src)]={'sha256':sha(src),'bytes':src.stat().st_size}
        write(e/'native-dependency-inputs.json',inputs)
        record={'source':head,'branch':a.branch,'root_union':ROOT_PIN,'hardware_actions':0,'normal_kernel_features':[],
                'kernel':{'path':str(out/'kernel.Image'),'sha256':sha(out/'kernel.Image'),'elf_sha256':binding['normal']['sha256'],'true_init_sha256':digest(payload['init']),'true_init_occurrences':1},
                'routing':{'path':str(a.routing),'sha256':sha(a.routing),'changes':'only private experiment command, selected CPU graph excludes owner/factory'},
                'cohorts':cohorts,'native_elf':native,'low_audit':{'path':str(low/'audit.json'),'sha256':sha(low/'audit.json'),'binding_sha256':sha(low/'final-pt-load-comparison.json'),'stack':audit['stack']},
                'composition_link':{'path':str(e/'composition/link-manifest.json'),'sha256':sha(e/'composition/link-manifest.json')},
                'source_receipt_sha256':sha(source),'native_dependency_inputs_sha256':sha(e/'native-dependency-inputs.json'),
                'grants':{'gpu_supervisor':['factory','inherited display Memory','input Channel','two child images'],'gpu_compositor':['one fresh restricted renderer','inherited display','input','window server'], 'app':['window only'],'cpu':'no GPU owner/factory/renderer','headless_probe':'one restricted renderer only; no display/input/factory'},
                'ABI':'existing CONNECT, native Memory/rights/custody and inherited scanout; Honeykrisp13.5; no public GPU ABI, default backend or display ownership change',
                'epoch_entropy':'Loader supplies fresh seed/epoch; no frozen modules; native init injects epoch once',
                'retained_consumer':'Root immediate complete-packet review/correctness then ABBAABBA1440 comparison; task owns cleanup after last consumer',
                'limits':['Private active evaluation only; no adoption or measured gain','No native execution by builder','Host stage times are not shader time or panel fences','No DCP, zero-copy or physical Low claim']}
        write(e/'handoff.json',record);write(out/'manifest.json',record)
    if a.action=='entry':
        # Actual normal Image and true init, with a tiny device-free native child.
        fixture=w/'entry-fixture';(fixture/'src').mkdir(parents=True,exist_ok=True)
        (fixture/'src/main.rs').write_text('''#![no_std]\n#![no_main]\nextern crate alloc;\nuse dross_rt::{Handle, bootstrap::Bootstrap, sys, println};\ndross_rt::main!(main);\nfn main(boot:Handle)->i32 {let b=Bootstrap::read(boot).unwrap();sys::close(boot).unwrap();assert!(b.handles.is_empty());assert_eq!(b.values.iter().filter(|(k,_)|k=="boot-epoch").count(),1);println!("composition entry: actual init one epoch no child authority PASS");0}\n''')
        (fixture/'Cargo.toml').write_text('[workspace]\n[package]\nname="composition-entry"\nversion="0.1.0"\nedition="2024"\n[dependencies]\ndross-rt={path="'+str(ROOT/'dross/user/rt')+'"}\n[profile.release]\npanic="abort"\n')
        (fixture/'build.rs').write_text('fn main(){println!("cargo:rustc-link-arg=-T'+str(ROOT/'dross/user/user.ld')+'");}\n')
        run('entry-build',['cargo','build','--offline','--release','--target','aarch64-unknown-none','--manifest-path',fixture/'Cargo.toml','--target-dir',w/'entry-cargo'])
        modules={'init':(w/'production-init.elf').read_bytes(),'composition-entry':compact((w/'entry-cargo/aarch64-unknown-none/release/composition-entry').read_bytes()),'init.conf':b'native-check composition-entry 0\nreboot\n','entropy.seed':os.urandom(32),'boot-epoch':str(int(time.time())).encode()}
        bundle=w/'entry.bundle';bundle.write_bytes(encode(modules.items()))
        rows=[]
        for cpus in (1,4):
            guard();cmd=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp',str(cpus),'-m','2G','-kernel',str(w/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
            start=time.monotonic()
            with (e/f'entry-{cpus}.log').open('wb') as log:r=subprocess.run(cmd,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,timeout=30)
            text=(e/f'entry-{cpus}.log').read_text();assert r.returncode==0 and 'composition entry: actual init one epoch no child authority PASS' in text and 'aarch64: shutdown (success)' in text
            rows.append({'argv':cmd,'cpus':cpus,'status':r.returncode,'seconds':time.monotonic()-start,'log_sha256':sha(e/f'entry-{cpus}.log')})
        write(e/'entry.json',{'source':head,'kernel_sha256':sha(w/'kernel.Image'),'production_init_sha256':sha(w/'production-init.elf'),'guest_cases':rows,'hardware_actions':0,'scope':'CPU guest actual normal Image/init, single native epoch injection, no physical services/devices; not native graphics proof'})
    guard();print(a.action+' completed; '+str(e),flush=True)

if __name__=='__main__': main()
